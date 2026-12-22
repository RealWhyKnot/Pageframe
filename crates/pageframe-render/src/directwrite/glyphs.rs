use super::{memory, raster};
use crate::{Glyph, PaintRef, PaintScene};
use kurbo::Affine;
use num_traits::ToPrimitive as _;
use peniko::{Color, Fill, FontData, ImageBrush};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::{
    cell::{Cell, RefCell},
    collections::hash_map::Entry,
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
const FACE_EVICT_TARGET: usize = MAX_FACES * 3 / 4;
const MAX_MASKS: usize = 4096;
const MASK_EVICT_TARGET: usize = MAX_MASKS * 3 / 4;
const MAX_BYTES: usize = 16 << 20;
const BYTE_EVICT_TARGET: usize = MAX_BYTES * 3 / 4;
const MAX_SCRATCH_IMAGES: usize = 1024;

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
pub(super) struct MaskKey {
    face: u64,
    pub(super) ppem: u32,
    pub(super) matrix: [u32; 4],
    pub(super) gdi_measure: bool,
    pub(super) mode: i32,
    pub(super) glyph: u16,
    pub(super) quarters: [u8; 2],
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

struct BaseEntry {
    base: Option<Rc<Base>>,
    last_used: u64,
}

struct FaceEntry {
    serial: Option<u64>,
    last_used: u64,
}

struct MaskEntry {
    mask: raster::Mask,
    last_used: u64,
}

type FaceKey = (u64, u32, SmallVec<[i16; 8]>, i32, bool);

struct Cache {
    loaded: FxHashMap<u64, CachedFace>,
    bases: FxHashMap<(u64, u32), BaseEntry>,
    faces: FxHashMap<FaceKey, FaceEntry>,
    serial: u64,
    tick: u64,
    masks: FxHashMap<MaskKey, MaskEntry>,
    bytes: usize,
    memory: memory::MemoryFiles,
}

impl Cache {
    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }
}

thread_local! {
    static CACHE: RefCell<Option<Cache>> = {
        // SAFETY: The binding supplies the IDWriteFactory interface ID and writable storage for the returned pointer.
        let factory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_ISOLATED) };
        RefCell::new(factory.ok().map(|factory| Cache {
            loaded: FxHashMap::default(),
            bases: FxHashMap::default(),
            faces: FxHashMap::default(),
            serial: 0,
            tick: 0,
            masks: FxHashMap::default(),
            bytes: 0,
            memory: memory::MemoryFiles::new(factory),
        }))
    };
    static IMAGE_SCRATCH: Cell<Vec<(ImageBrush, (f64, f64))>> = const { Cell::new(Vec::new()) };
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
        let tick = cache.next_tick();
        let base = if let Some(entry) = cache.bases.get_mut(&base_key) {
            entry.last_used = tick;
            Rc::clone(entry.base.as_ref()?)
        } else {
            if cache.bases.len() >= MAX_FACES {
                evict_oldest_bases(&mut cache.bases, FACE_EVICT_TARGET);
            }
            let base = source().and_then(|profile| {
                let memory = cache.memory.file(&self.font.data)?;
                Some(Rc::new(Base { profile, memory }))
            });
            let result = base.as_ref().map(Rc::clone);
            cache.bases.insert(
                base_key,
                BaseEntry {
                    base,
                    last_used: tick,
                },
            );
            result?
        };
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
            SmallVec::from_slice(self.coords),
            simulations.0,
            skew,
        );
        let tick = cache.next_tick();
        if let Some(entry) = cache.faces.get_mut(&key) {
            entry.last_used = tick;
            return entry.serial;
        }
        if cache.faces.len() >= MAX_FACES {
            evict_oldest_faces(&mut cache.faces, &mut cache.loaded, FACE_EVICT_TARGET);
        }
        let axes = if self.coords.iter().any(|&coord| coord != 0) {
            (base.profile.axes)(self.coords)
        } else {
            Vec::new()
        };
        let serial = raster::open(
            cache.memory.factory(),
            base.memory.file.clone(),
            self.font.index,
            simulations,
            &axes,
        )
        .map(|face| {
            cache.serial += 1;
            cache
                .loaded
                .insert(cache.serial, CachedFace { face, base, skew });
            cache.serial
        });
        cache.faces.insert(
            key,
            FaceEntry {
                serial,
                last_used: tick,
            },
        );
        serial
    }
}

fn evict_oldest_bases(bases: &mut FxHashMap<(u64, u32), BaseEntry>, target_len: usize) {
    let remove_count = bases.len().saturating_sub(target_len);
    if remove_count == 0 {
        return;
    }
    let mut stamps: Vec<u64> = bases.values().map(|entry| entry.last_used).collect();
    let (_, &mut cutoff, _) = stamps.select_nth_unstable(remove_count - 1);
    bases.retain(|_, entry| entry.last_used > cutoff);
}

fn evict_oldest_faces(
    faces: &mut FxHashMap<FaceKey, FaceEntry>,
    loaded: &mut FxHashMap<u64, CachedFace>,
    target_len: usize,
) {
    let remove_count = faces.len().saturating_sub(target_len);
    if remove_count == 0 {
        return;
    }
    let mut stamps: Vec<u64> = faces.values().map(|entry| entry.last_used).collect();
    let (_, &mut cutoff, _) = stamps.select_nth_unstable(remove_count - 1);
    faces.retain(|_, entry| {
        if entry.last_used <= cutoff {
            if let Some(serial) = entry.serial {
                loaded.remove(&serial);
            }
            false
        } else {
            true
        }
    });
}

fn evict_masks(masks: &mut FxHashMap<MaskKey, MaskEntry>, bytes: &mut usize) {
    let mut entries: Vec<(u64, usize)> = masks
        .values()
        .map(|entry| (entry.last_used, entry.mask.byte_size()))
        .collect();
    entries.sort_unstable_by_key(|&(last_used, _)| last_used);
    let mut remaining_count = masks.len();
    let mut remaining_bytes = *bytes;
    let mut cutoff = None;
    for (last_used, size) in entries {
        if remaining_count <= MASK_EVICT_TARGET && remaining_bytes <= BYTE_EVICT_TARGET {
            break;
        }
        cutoff = Some(last_used);
        remaining_count = remaining_count.saturating_sub(1);
        remaining_bytes = remaining_bytes.saturating_sub(size);
    }
    let Some(cutoff) = cutoff else {
        return;
    };
    masks.retain(|_, entry| {
        if entry.last_used <= cutoff {
            *bytes = bytes.saturating_sub(entry.mask.byte_size());
            false
        } else {
            true
        }
    });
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
    let mut images = IMAGE_SCRATCH.take();
    let collected = CACHE.with_borrow_mut(|cache| {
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
            cache.tick = cache.tick.wrapping_add(1);
            let tick = cache.tick;
            let mask = match cache.masks.entry(key) {
                Entry::Occupied(entry) => {
                    let entry = entry.into_mut();
                    entry.last_used = tick;
                    &mut entry.mask
                }
                Entry::Vacant(entry) => {
                    let mask = raster::mask(cache.memory.factory(), &cached.face, key)?;
                    cache.bytes += mask.byte_size();
                    &mut entry
                        .insert(MaskEntry {
                            mask,
                            last_used: tick,
                        })
                        .mask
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
                evict_masks(&mut cache.masks, &mut cache.bytes);
            }
        }
        Some(())
    });
    let complete = collected.is_some();
    if complete {
        for (image, origin) in &images {
            scene.draw_image(image.as_ref(), Affine::translate(*origin));
        }
    }
    images.clear();
    images.shrink_to(MAX_SCRATCH_IMAGES);
    IMAGE_SCRATCH.set(images);
    complete
}
