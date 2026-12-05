use crate::{coverage, glyphs::MaskKey};
use peniko::{Blob, Color, ImageAlphaType, ImageBrush, ImageData, ImageFormat, ImageQuality};
use std::{mem::ManuallyDrop, sync::Arc};
use windows::{
    Win32::Graphics::DirectWrite::{
        DWRITE_FONT_AXIS_TAG, DWRITE_FONT_AXIS_VALUE, DWRITE_FONT_FACE_TYPE_UNKNOWN,
        DWRITE_FONT_FILE_TYPE, DWRITE_FONT_SIMULATIONS, DWRITE_FONT_SIMULATIONS_NONE,
        DWRITE_GLYPH_METRICS, DWRITE_GLYPH_OFFSET, DWRITE_GLYPH_RUN, DWRITE_MATRIX,
        DWRITE_MEASURING_MODE_GDI_CLASSIC, DWRITE_MEASURING_MODE_NATURAL, DWRITE_RENDERING_MODE,
        DWRITE_RENDERING_MODE_ALIASED, DWRITE_TEXTURE_ALIASED_1x1, DWRITE_TEXTURE_CLEARTYPE_3x1,
        IDWriteFactory, IDWriteFontFace, IDWriteFontFace5, IDWriteFontFile,
    },
    core::{BOOL, Interface as _},
};

pub(super) fn open(
    factory: &IDWriteFactory,
    file: IDWriteFontFile,
    index: u32,
    simulations: DWRITE_FONT_SIMULATIONS,
    axes: &[([u8; 4], f32)],
) -> Option<IDWriteFontFace> {
    // SAFETY: The outputs and font file remain live during analysis and the face index is checked before use.
    let face = unsafe {
        let mut supported = BOOL::default();
        let mut face_type = DWRITE_FONT_FACE_TYPE_UNKNOWN;
        let mut count = 0;
        file.Analyze(
            &raw mut supported,
            &mut DWRITE_FONT_FILE_TYPE::default(),
            Some(&raw mut face_type),
            &raw mut count,
        )
        .ok()?;
        if !supported.as_bool() || index >= count {
            return None;
        }
        factory
            .CreateFontFace(
                face_type,
                &[Some(file)],
                index,
                if axes.is_empty() {
                    simulations
                } else {
                    DWRITE_FONT_SIMULATIONS_NONE
                },
            )
            .ok()?
    };
    if axes.is_empty() {
        return Some(face);
    }
    let face: IDWriteFontFace5 = face.cast().ok()?;
    // SAFETY: The face is live, the axis buffer is sized from the face's own axis count, and the resource outlives the calls.
    unsafe {
        if !face.HasVariations().as_bool() {
            return None;
        }
        let resource = face.GetFontResource().ok()?;
        let count = usize::try_from(face.GetFontAxisValueCount()).ok()?;
        let mut values = vec![DWRITE_FONT_AXIS_VALUE::default(); count];
        resource.GetDefaultFontAxisValues(&mut values).ok()?;
        for value in &mut values {
            if let Some(&(_, user)) = axes
                .iter()
                .find(|(tag, _)| DWRITE_FONT_AXIS_TAG(u32::from_le_bytes(*tag)) == value.axisTag)
            {
                value.value = user;
            }
        }
        resource
            .CreateFontFace(simulations, &values)
            .ok()?
            .cast()
            .ok()
    }
}

pub(super) struct Mask {
    pub(super) left: i32,
    pub(super) top: i32,
    pub(super) coverage: Box<[u8]>,
    width: u32,
    height: u32,
    tinted: Vec<([u8; 4], ImageBrush)>,
}

const MAX_TINTS: usize = 8;

impl Mask {
    pub(super) fn byte_size(&self) -> usize {
        self.coverage.len() * (1 + self.tinted.len() * 4)
    }

    pub(super) fn image(&mut self, color: Color) -> Option<(ImageBrush, usize)> {
        if self.coverage.is_empty() {
            return None;
        }
        let rgba = color.to_rgba8().to_u8_array();
        if let Some(index) = self.tinted.iter().position(|(key, _)| *key == rgba) {
            self.tinted[..=index].rotate_right(1);
            return Some((self.tinted[0].1.clone(), 0));
        }
        let [red, green, blue, alpha] = rgba;
        let table = coverage::table(red, green, blue);
        let pixels: Vec<_> = self
            .coverage
            .iter()
            .flat_map(|&cov| {
                let out_alpha = (u16::from(table[usize::from(cov)]) * u16::from(alpha) + 127) / 255;
                [red, green, blue, u8::try_from(out_alpha).unwrap_or(u8::MAX)]
            })
            .collect();
        let image = ImageBrush::new(ImageData {
            data: Blob::new(Arc::new(pixels)),
            format: ImageFormat::Rgba8,
            alpha_type: ImageAlphaType::Alpha,
            width: self.width,
            height: self.height,
        })
        .with_quality(ImageQuality::Low);
        let added = if self.tinted.len() < MAX_TINTS {
            self.coverage.len() * 4
        } else {
            self.tinted.pop();
            0
        };
        self.tinted.insert(0, (rgba, image.clone()));
        Some((image, added))
    }
}

pub(super) fn mask(factory: &IDWriteFactory, face: &IDWriteFontFace, key: MaskKey) -> Option<Mask> {
    let mode = DWRITE_RENDERING_MODE(key.mode);
    let measure = if key.gdi_measure {
        DWRITE_MEASURING_MODE_GDI_CLASSIC
    } else {
        DWRITE_MEASURING_MODE_NATURAL
    };
    let [m11, m12, m21, m22] = key.matrix.map(f32::from_bits);
    let [dx, dy] = key.quarters.map(|quarter| f32::from(quarter) / 4.0);
    let matrix = DWRITE_MATRIX {
        m11,
        m12,
        m21,
        m22,
        dx,
        dy,
    };
    let analyze = |mode| {
        let advance = 0.0;
        let offset = DWRITE_GLYPH_OFFSET::default();
        let mut run = DWRITE_GLYPH_RUN {
            fontFace: ManuallyDrop::new(Some(face.clone())),
            fontEmSize: f32::from_bits(key.ppem),
            glyphCount: 1,
            glyphIndices: &raw const key.glyph,
            glyphAdvances: &raw const advance,
            glyphOffsets: &raw const offset,
            ..Default::default()
        };
        // SAFETY: The glyph, advance and offset outlive the call, and the run's cloned face is released exactly once.
        unsafe {
            let result = factory.CreateGlyphRunAnalysis(
                &raw const run,
                1.0,
                Some(&raw const matrix),
                mode,
                measure,
                0.0,
                0.0,
            );
            ManuallyDrop::drop(&mut run.fontFace);
            result.ok()
        }
    };
    let mut analysis = analyze(mode)?;
    let mut texture = DWRITE_TEXTURE_CLEARTYPE_3x1;
    // SAFETY: The analysis is live and the binding supplies writable storage for the ClearType bounds.
    let mut bounds = unsafe { analysis.GetAlphaTextureBounds(texture) }.ok()?;
    if bounds.left >= bounds.right || bounds.top >= bounds.bottom {
        analysis = analyze(DWRITE_RENDERING_MODE_ALIASED)?;
        texture = DWRITE_TEXTURE_ALIASED_1x1;
        // SAFETY: The aliased analysis is live and the binding supplies writable storage for its bounds.
        bounds = unsafe { analysis.GetAlphaTextureBounds(texture) }.ok()?;
    }
    let width = u32::try_from(bounds.right.checked_sub(bounds.left)?).ok()?;
    let height = u32::try_from(bounds.bottom.checked_sub(bounds.top)?).ok()?;
    let pixels = width.checked_mul(height)?;
    if pixels > 4 << 20 {
        return None;
    }
    if pixels == 0 {
        let mut metrics = DWRITE_GLYPH_METRICS::default();
        // SAFETY: The input and output pointers each cover the one glyph requested from the live face.
        unsafe { face.GetDesignGlyphMetrics(&raw const key.glyph, 1, &raw mut metrics, false) }
            .ok()?;
        let ink_width = i64::from(metrics.advanceWidth)
            - i64::from(metrics.leftSideBearing)
            - i64::from(metrics.rightSideBearing);
        let ink_height = i64::from(metrics.advanceHeight)
            - i64::from(metrics.topSideBearing)
            - i64::from(metrics.bottomSideBearing);
        if ink_width > 0 && ink_height > 0 {
            return None;
        }
    }
    let channels = if texture == DWRITE_TEXTURE_CLEARTYPE_3x1 {
        3
    } else {
        1
    };
    let count = usize::try_from(pixels).ok()?;
    let mut coverage = vec![0; count * channels];
    if pixels > 0 {
        // SAFETY: The writable slice holds exactly the bytes required for the texture type and bounds.
        unsafe { analysis.CreateAlphaTexture(texture, &raw const bounds, &mut coverage) }.ok()?;
        if channels == 3 {
            for index in 0..count {
                let rgb = &coverage[3 * index..3 * index + 3];
                coverage[index] =
                    u8::try_from((u16::from(rgb[0]) + u16::from(rgb[1]) + u16::from(rgb[2])) / 3)
                        .unwrap_or(u8::MAX);
            }
            coverage.truncate(count);
        }
    }
    Some(Mask {
        left: bounds.left,
        top: bounds.top,
        coverage: coverage.into_boxed_slice(),
        width,
        height,
        tinted: Vec::new(),
    })
}
