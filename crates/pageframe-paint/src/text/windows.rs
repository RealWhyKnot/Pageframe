use super::{Color, FONT_EMBOLDEN_ENABLED, RunFace, colr, quarter};
use kurbo::{Affine, Vec2};
use pageframe_render::directwrite::{FontSource, GlyphRun};
use pageframe_render::{Glyph, PaintScene};
use parley::FontData;
use peniko::Fill;
use skrifa::instance::{LocationRef, NormalizedCoord};
use skrifa::raw::{TableProvider, types::Tag};
use skrifa::{FontRef, MetadataProvider};
use std::cell::RefCell;

thread_local! {
    static SCENE_SUPPORT: RefCell<Vec<(&'static str, bool)>> = const { RefCell::new(Vec::new()) };
}

fn scene_supported<Scene: PaintScene>(scene: &mut Scene, font: &FontData) -> bool {
    let name = std::any::type_name::<Scene>();
    if let Some(supported) = SCENE_SUPPORT.with_borrow(|cache| {
        cache
            .iter()
            .find_map(|&(cached_name, supported)| (cached_name == name).then_some(supported))
    }) {
        return supported;
    }
    let supported = pageframe_render::directwrite::supported(scene, font);
    SCENE_SUPPORT.with_borrow_mut(|cache| {
        if !cache.iter().any(|&(cached_name, _)| cached_name == name) {
            cache.push((name, supported));
        }
    });
    supported
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "glyph coordinates are stored as f32 after snapping in f64"
)]
#[inline]
fn f64_to_f32(value: f64) -> f32 {
    value as f32
}

fn oblique(face: &RunFace<'_>) -> Option<bool> {
    let Some(xform) = face.glyph_xform else {
        return Some(false);
    };
    let [scale_x, shear_y, shear_x, scale_y, tx, ty] = xform.as_coeffs();
    ((scale_x - 1.0).abs() < f64::EPSILON
        && shear_y == 0.0
        && (scale_y - 1.0).abs() < f64::EPSILON
        && tx == 0.0
        && ty == 0.0)
        .then_some(shear_x != 0.0)
}

pub(super) fn renderer<Scene: PaintScene>(
    scene: &mut Scene,
    face: &RunFace<'_>,
    transform: Affine,
) -> bool {
    transform.is_finite()
        && transform.determinant() != 0.0
        && face.installed.is_some()
        && oblique(face).is_some()
        && scene_supported(scene, face.font)
}

pub(super) fn draw(
    scene: &mut impl PaintScene,
    face: &RunFace<'_>,
    transform: Affine,
    color: Color,
    glyphs: impl Iterator<Item = Glyph> + Clone,
) -> bool {
    let Ok(font) = FontRef::from_index(face.font.data.as_ref(), face.font.index) else {
        return outlines(scene, face, transform, color, glyphs, false);
    };
    if !colr::colored(&font) || !transform.is_finite() || transform.determinant() == 0.0 {
        return outlines(scene, face, transform, color, glyphs, false);
    }
    let coords: Vec<NormalizedCoord> = face
        .coords
        .iter()
        .map(|&coord| NormalizedCoord::from_bits(coord))
        .collect();
    let upem = font
        .head()
        .map_or(1000.0, |head| f64::from(head.units_per_em()));
    for glyph in glyphs.clone().filter(|glyph| colr::has(&font, glyph.id)) {
        let placed = place(transform, face, glyph, f64::from(face.font_size) / upem);
        colr::paint(
            scene,
            &font,
            LocationRef::new(&coords),
            color,
            placed,
            glyph.id,
        );
    }
    let plain = glyphs.filter(move |glyph| !colr::has(&font, glyph.id));
    if !outlines(scene, face, transform, color, plain.clone(), true) {
        scene.draw_glyphs(
            face.font,
            face.font_size,
            !FONT_EMBOLDEN_ENABLED,
            face.coords,
            face.embolden,
            Fill::NonZero,
            &pageframe_render::Paint::from(color),
            1.0,
            transform,
            face.glyph_xform,
            quarter::snap(transform, plain),
        );
    }
    true
}

fn place(transform: Affine, face: &RunFace<'_>, glyph: Glyph, scale: f64) -> Affine {
    let local = face.glyph_xform.unwrap_or_default() * Affine::scale_non_uniform(scale, -scale);
    let [scale_x, shear_y, shear_x, scale_y, tx, ty] = transform.as_coeffs();
    let (glyph_x, glyph_y) = (f64::from(glyph.x), f64::from(glyph.y));
    if shear_y == 0.0 && shear_x == 0.0 {
        let left = ((scale_x * glyph_x + tx) * 4.0 + 0.5).floor() / 4.0;
        let top = pageframe_render::directwrite::hinted_baseline(scale_y * glyph_y + ty);
        return Affine::new([scale_x, 0.0, 0.0, scale_y, left, top]) * local;
    }
    transform * Affine::translate((glyph_x, glyph_y)) * local
}

fn outlines(
    scene: &mut impl PaintScene,
    face: &RunFace<'_>,
    transform: Affine,
    color: Color,
    glyphs: impl Iterator<Item = Glyph> + Clone,
    colored: bool,
) -> bool {
    let bold = face.embolden != Vec2::ZERO;
    let run = GlyphRun {
        font: face.font,
        font_size: face.font_size,
        transform,
        color,
        coords: face.coords,
        bold,
        oblique: oblique(face).unwrap_or(false),
    };
    if renderer(scene, face, transform) && run.draw(scene, || source(face, colored), glyphs.clone())
    {
        return true;
    }
    if !bold {
        return false;
    }
    let [scale_x, shear_y, shear_x, scale_y, tx, ty] = transform.as_coeffs();
    let snap = shear_y == 0.0 && shear_x == 0.0 && scale_x != 0.0 && scale_y != 0.0;
    let glyphs = glyphs.map(|glyph| {
        if !snap {
            return glyph;
        }
        let snapped_x = ((scale_x * f64::from(glyph.x) + tx) * 4.0 + 0.5).floor() / 4.0;
        let snapped_y =
            pageframe_render::directwrite::hinted_baseline(scale_y * f64::from(glyph.y) + ty);
        Glyph {
            x: f64_to_f32((snapped_x - tx) / scale_x),
            y: f64_to_f32((snapped_y - ty) / scale_y),
            ..glyph
        }
    });
    scene.draw_glyphs(
        face.font,
        face.font_size,
        false,
        face.coords,
        face.embolden,
        Fill::NonZero,
        &pageframe_render::Paint::from(color),
        1.0,
        transform,
        face.glyph_xform,
        glyphs,
    );
    true
}

fn denormalize(font: &FontData, coords: &[i16]) -> Vec<([u8; 4], f32)> {
    let Ok(font) = FontRef::from_index(font.data.as_ref(), font.index) else {
        return Vec::new();
    };
    let axes = font.axes();
    axes.iter()
        .zip(coords)
        .map(|(axis, &coord)| {
            let tag = axis.tag();
            let normalized = |value: f32| {
                axes.location([(tag, value)])
                    .coords()
                    .get(axis.index())
                    .map_or(0, |coord| coord.to_bits())
            };
            let (mut low, mut high) = (axis.min_value(), axis.max_value());
            if normalized(axis.default_value()) == coord {
                return (tag.to_be_bytes(), axis.default_value());
            }
            for _ in 0..40 {
                let mid = f32::midpoint(low, high);
                if normalized(mid) < coord {
                    low = mid;
                } else {
                    high = mid;
                }
            }
            (tag.to_be_bytes(), high)
        })
        .collect()
}

fn source(face: &RunFace<'_>, colored: bool) -> Option<FontSource> {
    let font = FontRef::from_index(face.font.data.as_ref(), face.font.index).ok()?;
    if [b"COLR", b"CBDT", b"sbix", b"SVG "]
        .iter()
        .filter(|tag| !colored || **tag != b"COLR")
        .any(|tag| font.table_data(Tag::new(tag)).is_some())
    {
        return None;
    }
    let gasp = font
        .gasp()
        .ok()
        .filter(|table| table.version() <= 1 && table.num_ranges() <= 1024);
    let mut strikes = Vec::new();
    if let Ok(eblc) = font.eblc()
        && (eblc.major_version(), eblc.minor_version()) == (2, 0)
        && eblc.num_sizes() <= 1024
    {
        strikes.extend(eblc.bitmap_sizes().iter().filter_map(|size| {
            (size.ppem_x() == size.ppem_y()
                && size.end_glyph_index().to_u32() >= size.start_glyph_index().to_u32() + 3)
                .then_some(size.ppem_y())
        }));
        if let Some(data) = font.table_data(Tag::new(b"EBSC")) {
            let data = data.as_bytes();
            if let Some(header) = data.get(..8)
                && header[..4] == [0, 2, 0, 0]
                && let Ok(count) = <[u8; 4]>::try_from(&header[4..])
                && let Ok(count) = usize::try_from(u32::from_be_bytes(count))
                && count <= 1024
                && let Some(records) = data.get(8..8 + count * 28)
            {
                strikes.extend(
                    records
                        .as_chunks::<28>()
                        .0
                        .iter()
                        .filter(|rec| rec[24] == rec[25])
                        .map(|rec| rec[24]),
                );
            }
        }
    }
    let (gasp_version, ranges) = if let Some(table) = gasp {
        (
            Some(table.version()),
            table
                .gasp_ranges()
                .iter()
                .map(|range| (range.range_max_ppem(), range.range_gasp_behavior().bits()))
                .collect(),
        )
    } else {
        (None, Vec::new())
    };
    let data = face.font.clone();
    Some(FontSource {
        axes: Box::new(move |coords| denormalize(&data, coords)),
        gasp_version,
        ranges,
        strikes,
        hinted: font
            .maxp()
            .ok()
            .and_then(|table| table.max_size_of_instructions())
            .unwrap_or(0)
            > 0,
    })
}
