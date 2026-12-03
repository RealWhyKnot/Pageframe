use crate::{memory, raster};
use anyrender::{Glyph, PaintRef, PaintScene};
use kurbo::Affine;
use num_traits::ToPrimitive as _;
use peniko::{Color, Fill, FontData};
use std::{
    cell::RefCell,
    collections::{HashMap, hash_map::Entry},
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_ISOLATED, DWRITE_FONT_SIMULATIONS_BOLD, DWRITE_FONT_SIMULATIONS_NONE,
    DWRITE_FONT_SIMULATIONS_OBLIQUE, DWRITE_RENDERING_MODE, DWRITE_RENDERING_MODE_GDI_CLASSIC,
    DWRITE_RENDERING_MODE_NATURAL, DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC, DWriteCreateFactory,
    IDWriteFontFace,
};

const MAX_FACES: usize = 128;
const MAX_MASKS: usize = 4096;
const MAX_BYTES: usize = 16 << 20;

const SYNTHETIC_SKEW: Affine = Affine::new([1.0, 0.0, -0.25, 1.0, 0.0, 0.0]);

pub struct GlyphRun<'run> {
    pub font: &'run FontData,
    pub font_size: f32,
    pub transform: Affine,
    pub color: Color,
    pub coords: &'run [i16],
    pub bold: bool,
    pub oblique: bool,
}

pub struct GlyphPaint {
    color: Color,
    face: u64,
    probe: bool,
    painted: AtomicBool,
}

pub type Axes = Box<dyn Fn(&[i16]) -> Vec<([u8; 4], f32)>>;

pub struct FontSource {
    pub gasp_version: Option<u16>,
    pub ranges: Vec<(u16, u16)>,
    pub strikes: Vec<u8>,
    pub hinted: bool,
    pub axes: Axes,
}

impl FontSource {
    fn range(&self, size: u16) -> Option<(u16, u16, u16)> {
        let mut start = 0;
        for &(end, flags) in &self.ranges {
            if size <= end {
                return Some((start, end, flags));
            }
            start = end.saturating_add(1);
        }
        None
    }

    fn rendering(&self, size: f32, aligned: bool) -> (DWRITE_RENDERING_MODE, f32, bool) {
        let rounded = (size * 64.0).round() / 64.0;
        let gdi_size = if rounded == 0.0 { 1.0 } else { rounded };
        let ppem = gdi_size
            .clamp(0.0, f32::from(u16::MAX))
            .to_u16()
            .unwrap_or(0);
        let (min, max) = match self.range(ppem) {
            Some((start, end, 1)) => (start, end),
            _ => (ppem, ppem),
        };
        if self
            .strikes
            .iter()
            .any(|strike| (min..=max).contains(&u16::from(*strike)))
        {
            return (
                if aligned {
                    DWRITE_RENDERING_MODE_GDI_CLASSIC
                } else {
                    DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC
                },
                gdi_size,
                true,
            );
        }
        if self.gasp_version == Some(1)
            && let Some((_, _, flags)) = self.range(
                gdi_size
                    .round()
                    .clamp(0.0, f32::from(u16::MAX))
                    .to_u16()
                    .unwrap_or(0),
            )
        {
            return (
                if flags & 8 != 0 {
                    DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC
                } else {
                    DWRITE_RENDERING_MODE_NATURAL
                },
                size,
                false,
            );
        }
        if size > 20.0 || !self.hinted {
            (DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC, size, false)
        } else {
            (DWRITE_RENDERING_MODE_NATURAL, gdi_size, false)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct MaskKey {
    face: u64,
    pub(crate) ppem: u32,
    pub(crate) matrix: [u32; 4],
    pub(crate) gdi_measure: bool,
    pub(crate) mode: i32,
    pub(crate) glyph: u16,
    pub(crate) quarters: [u8; 2],
}

struct Base {
    profile: FontSource,
    memory: Rc<memory::MemoryFile>,
}

struct CachedFace {
    face: IDWriteFontFace,
    base: Rc<Base>,
    skew: bool,
}

type FaceKey = (u64, u32, Box<[i16]>, i32, bool);

struct Cache {
    loaded: HashMap<u64, CachedFace>,
    bases: HashMap<(u64, u32), Option<Rc<Base>>>,
    faces: HashMap<FaceKey, Option<u64>>,
    serial: u64,
    masks: HashMap<MaskKey, raster::Mask>,
    bytes: usize,
    memory: memory::MemoryFiles,
}

thread_local! {
    static CACHE: RefCell<Option<Cache>> = {
        // SAFETY: The binding supplies the IDWriteFactory interface ID and writable storage for the returned pointer.
        let factory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_ISOLATED) };
        RefCell::new(factory.ok().map(|factory| Cache {
            loaded: HashMap::new(),
            bases: HashMap::new(),
            faces: HashMap::new(),
            serial: 0,
            masks: HashMap::new(),
            bytes: 0,
            memory: memory::MemoryFiles::new(factory),
        }))
    };
}

pub fn supported(scene: &mut impl PaintScene, font: &FontData) -> bool {
    let paint = GlyphPaint {
        color: Color::TRANSPARENT,
        face: 0,
        probe: true,
        painted: AtomicBool::new(false),
    };
    submit(
        scene,
        font,
        0.0,
        Affine::IDENTITY,
        &paint,
        std::iter::empty(),
    );
    paint.painted.into_inner()
}

impl GlyphRun<'_> {
    pub fn draw(
        self,
        scene: &mut impl PaintScene,
        source: impl FnOnce() -> Option<FontSource>,
        glyphs: impl Iterator<Item = Glyph> + Clone,
    ) -> bool {
        let Some(face) = CACHE.with_borrow_mut(|cache| self.face(cache.as_mut()?, source)) else {
            return false;
        };
        let paint = GlyphPaint {
            color: self.color,
            face,
            probe: false,
            painted: AtomicBool::new(false),
        };
        submit(
            scene,
            self.font,
            self.font_size,
            self.transform,
            &paint,
            glyphs,
        );
        paint.painted.into_inner()
    }

    fn face(&self, cache: &mut Cache, source: impl FnOnce() -> Option<FontSource>) -> Option<u64> {
        let base_key = (self.font.data.id(), self.font.index);
        if cache.bases.len() >= MAX_FACES && !cache.bases.contains_key(&base_key) {
            cache.bases.clear();
        }
        let base = cache
            .bases
            .entry(base_key)
            .or_insert_with(|| {
                let profile = source()?;
                let memory = cache.memory.file(&self.font.data)?;
                Some(Rc::new(Base { profile, memory }))
            })
            .clone()?;
        let bitmap = !base.profile.strikes.is_empty();
        if self.bold && !bitmap {
            return None;
        }
        let mut simulations = DWRITE_FONT_SIMULATIONS_NONE;
        if self.bold {
            simulations |= DWRITE_FONT_SIMULATIONS_BOLD;
        }
        if self.oblique && bitmap {
            simulations |= DWRITE_FONT_SIMULATIONS_OBLIQUE;
        }
        let skew = self.oblique && !bitmap;
        let key = (
            base_key.0,
            base_key.1,
            Box::from(self.coords),
            simulations.0,
            skew,
        );
        if cache.faces.len() >= MAX_FACES && !cache.faces.contains_key(&key) {
            cache.faces.clear();
            cache.loaded.clear();
        }
        match cache.faces.entry(key) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                let axes = if self.coords.iter().any(|&coord| coord != 0) {
                    (base.profile.axes)(self.coords)
                } else {
                    Vec::new()
                };
                let face = raster::open(
                    cache.memory.factory(),
                    base.memory.file.clone(),
                    self.font.index,
                    simulations,
                    &axes,
                );
                *entry.insert(face.map(|face| {
                    cache.serial += 1;
                    cache
                        .loaded
                        .insert(cache.serial, CachedFace { face, base, skew });
                    cache.serial
                }))
            }
        }
    }
}

fn submit(
    scene: &mut impl PaintScene,
    font: &FontData,
    font_size: f32,
    transform: Affine,
    paint: &GlyphPaint,
    glyphs: impl Iterator<Item = Glyph> + Clone,
) {
    scene.draw_glyphs(
        font,
        font_size,
        true,
        &[],
        kurbo::Vec2::ZERO,
        Fill::NonZero,
        PaintRef::Custom(paint),
        1.0,
        transform,
        None,
        glyphs,
    );
}

impl GlyphPaint {
    pub fn draw(
        &self,
        scene: &mut impl PaintScene,
        _font: &FontData,
        size: f32,
        transform: Affine,
        glyphs: impl Iterator<Item = Glyph>,
    ) {
        let painted = self.probe || paint(scene, self.face, size, transform, self.color, glyphs);
        self.painted.store(painted, Ordering::Relaxed);
    }
}

fn paint(
    scene: &mut impl PaintScene,
    face: u64,
    font_size: f32,
    transform: Affine,
    color: Color,
    glyphs: impl Iterator<Item = Glyph>,
) -> bool {
    let [sx, syx, sxy, sy, tx, ty] = transform.as_coeffs();
    let images = CACHE.with_borrow_mut(|cache| {
        let cache = cache.as_mut()?;
        let cached = cache.loaded.get(&face)?;
        let outline = if cached.skew {
            transform * SYNTHETIC_SKEW
        } else {
            transform
        };
        let [ox, oyx, oxy, oy, _, _] = outline.as_coeffs();
        let [xx, yx, xy, yy] = [ox, oyx, oxy, oy]
            .map(|coeff| (coeff.to_f32().unwrap_or(f32::NAN) * 1024.0 + 0.5).floor() / 1024.0);
        let baseline = xx.hypot(yx);
        let vertical = if yx == 0.0 {
            yy.abs()
        } else {
            ((xx / baseline) * yy - (yx / baseline) * xy).abs()
        };
        let size = font_size * vertical;
        if !size.is_finite() || size <= 0.0 || !baseline.is_finite() || baseline <= 0.0 {
            return None;
        }
        let matrix = [xx, yx, xy, yy].map(|coeff| (coeff / vertical).to_bits());
        let aligned = (yx == 0.0 && xy == 0.0) || (xx == 0.0 && yy == 0.0);
        let (mode, ppem, gdi_measure) = cached.base.profile.rendering(size, aligned);
        let mut images = Vec::new();
        for glyph in glyphs {
            let gx = f64::from(glyph.x);
            let gy = f64::from(glyph.y);
            let px = sx * gx + sxy * gy + tx;
            let py = syx * gx + sy * gy + ty;
            let snapped_x = if xx == 0.0 {
                (px + 0.5).floor() * 4.0
            } else {
                (px * 4.0 + 0.5).floor()
            };
            let snapped_y = if yx == 0.0 {
                crate::hinted_baseline(py) * 4.0
            } else {
                (py * 4.0 + 0.5).floor()
            };
            if !snapped_x.is_finite() || !snapped_y.is_finite() {
                return None;
            }
            let key = MaskKey {
                face,
                ppem: ppem.to_bits(),
                matrix,
                gdi_measure,
                mode: mode.0,
                glyph: glyph.id.try_into().ok()?,
                quarters: [snapped_x, snapped_y]
                    .map(|coord| coord.rem_euclid(4.0).to_u8().unwrap_or(0)),
            };
            let mask = match cache.masks.entry(key) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let mask = raster::mask(cache.memory.factory(), &cached.face, key)?;
                    cache.bytes += mask.coverage.len();
                    entry.insert(mask)
                }
            };
            if let Some((image, added)) = mask.image(color) {
                cache.bytes += added;
                images.push((
                    image,
                    (
                        snapped_x.div_euclid(4.0) + f64::from(mask.left),
                        snapped_y.div_euclid(4.0) + f64::from(mask.top),
                    ),
                ));
            }
            if cache.masks.len() >= MAX_MASKS || cache.bytes >= MAX_BYTES {
                cache.masks.clear();
                cache.bytes = 0;
            }
        }
        Some(images)
    });
    let Some(images) = images else { return false };
    for (image, origin) in images {
        scene.draw_image(image.as_ref(), Affine::translate(origin));
    }
    true
}
