use std::collections::HashMap;
use std::sync::Arc;

use kurbo::{Affine, Rect, Shape, Stroke, Vec2};
use pageframe_dom::{BaseDocument, NodeId};
use pageframe_render::recording::RenderCommand;
use pageframe_render::{
    Filter, Glyph, NormalizedCoord, Paint, PaintRef, PaintScene, RenderContext, RetainedFragment,
    Scene,
};
use peniko::{BlendMode, Color, ColorStop, Fill, FontData, StyleRef};

use crate::render::table_borders::Edges;

pub(crate) const MIN_CACHED_COMMANDS: usize = 4;
pub(crate) const MAX_FULL_RECORD_EXTENT: f64 = 4096.0;
pub(crate) const LOCAL_CLIP_MARGIN: f64 = 64.0;
pub(crate) const SCROLL_BAND_MARGIN: f64 = 256.0;

const MAX_CACHE_ENTRIES: usize = 512;
const MAX_CACHE_ESTIMATED_BYTES: usize = 16 << 20;
const MAX_SAFE_TRANSLATION: f64 = 1.0e7;
const IMAGE_PAINT_OVERHEAD_BYTES: usize = 128;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RetainedSceneCacheStats {
    pub hits: u64,
    pub misses: u64,
    pub bypasses: u64,
    pub entries: usize,
    pub estimated_bytes: usize,
}

#[must_use]
pub fn retained_scene_cache_stats(doc: &BaseDocument) -> RetainedSceneCacheStats {
    doc.with_retained_scene_cache::<RetainedFragmentCache, _>(|cache| cache.stats())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RetainedCacheKey {
    pub(crate) sc_node_id: NodeId,
    pub(crate) paint_epoch: u64,
    pub(crate) global_paint_epoch: u64,
    pub(crate) scale_bits: u64,
    pub(crate) linear_2x2_bits: [u64; 4],
    pub(crate) fract_phase_bits: [u64; 2],
    pub(crate) directwrite: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct CaptureState {
    pub(crate) viewport: Rect,
    pub(crate) poisoned: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct DecomposedTransform {
    pub(crate) local_transform: Affine,
    pub(crate) replay_offset: Vec2,
    pub(crate) linear_2x2_bits: [u64; 4],
    pub(crate) fract_phase_bits: [u64; 2],
}

#[must_use]
pub(crate) fn canonical_f64_bits(value: f64) -> u64 {
    if value == 0.0 {
        0.0_f64.to_bits()
    } else {
        value.to_bits()
    }
}

#[must_use]
pub(crate) fn decompose_retained_transform(transform: Affine) -> Option<DecomposedTransform> {
    let [scale_x, skew_y, skew_x, scale_y, tx, ty] = transform.as_coeffs();
    if ![scale_x, skew_y, skew_x, scale_y, tx, ty]
        .into_iter()
        .all(f64::is_finite)
    {
        return None;
    }
    if tx.abs() >= MAX_SAFE_TRANSLATION || ty.abs() >= MAX_SAFE_TRANSLATION {
        return None;
    }
    let floor_x = tx.floor();
    let floor_y = ty.floor();
    let fract_x = tx - floor_x;
    let fract_y = ty - floor_y;
    if (floor_x + fract_x).to_bits() != tx.to_bits()
        || (floor_y + fract_y).to_bits() != ty.to_bits()
    {
        return None;
    }
    Some(DecomposedTransform {
        local_transform: Affine::new([scale_x, skew_y, skew_x, scale_y, fract_x, fract_y]),
        replay_offset: Vec2::new(floor_x, floor_y),
        linear_2x2_bits: [
            canonical_f64_bits(scale_x),
            canonical_f64_bits(skew_y),
            canonical_f64_bits(skew_x),
            canonical_f64_bits(scale_y),
        ],
        fract_phase_bits: [canonical_f64_bits(fract_x), canonical_f64_bits(fract_y)],
    })
}

#[must_use]
pub(crate) fn rect_contains_rect(outer: Rect, inner: Rect) -> bool {
    inner.width() <= 0.0
        || inner.height() <= 0.0
        || (outer.x0 <= inner.x0
            && outer.y0 <= inner.y0
            && outer.x1 >= inner.x1
            && outer.y1 >= inner.y1)
}

pub(crate) enum CacheLookup {
    Hit {
        fragment: Arc<RetainedFragment>,
        layers_used_delta: u32,
    },
    Ineligible,
    Miss,
}

enum CachedFragmentState {
    Ready {
        fragment: Arc<RetainedFragment>,
        recorded_local_clip: Rect,
        layers_used_delta: u32,
    },
    Ineligible,
}

struct CachedFragmentEntry {
    key: RetainedCacheKey,
    state: CachedFragmentState,
    last_used_tick: u64,
    estimated_bytes: usize,
}

#[derive(Default)]
pub(crate) struct RetainedFragmentCache {
    entries: HashMap<NodeId, CachedFragmentEntry>,
    tick: u64,
    estimated_bytes: usize,
    hits: u64,
    misses: u64,
    bypasses: u64,
    table_state: (u64, u64),
    tables: HashMap<NodeId, Option<Arc<Edges>>>,
}

impl RetainedFragmentCache {
    pub(crate) fn table_edges(
        &mut self,
        state: (u64, u64),
        table_id: NodeId,
        collect: impl FnOnce() -> Option<Edges>,
    ) -> Option<Arc<Edges>> {
        if self.table_state != state {
            self.table_state = state;
            self.tables.clear();
        }
        self.tables
            .entry(table_id)
            .or_insert_with(|| collect().map(Arc::new))
            .clone()
    }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    pub(crate) fn lookup(
        &mut self,
        key: &RetainedCacheKey,
        required_local_clip: Rect,
    ) -> CacheLookup {
        let next_tick = self.tick.wrapping_add(1);
        if let Some(entry) = self.entries.get_mut(&key.sc_node_id)
            && entry.key == *key
        {
            match &entry.state {
                CachedFragmentState::Ready {
                    fragment,
                    recorded_local_clip,
                    layers_used_delta,
                } => {
                    if rect_contains_rect(*recorded_local_clip, required_local_clip) {
                        self.tick = next_tick;
                        entry.last_used_tick = next_tick;
                        return CacheLookup::Hit {
                            fragment: Arc::clone(fragment),
                            layers_used_delta: *layers_used_delta,
                        };
                    }
                    self.misses += 1;
                    return CacheLookup::Miss;
                }
                CachedFragmentState::Ineligible => {
                    self.tick = next_tick;
                    entry.last_used_tick = next_tick;
                    self.bypasses += 1;
                    return CacheLookup::Ineligible;
                }
            }
        }
        self.misses += 1;
        CacheLookup::Miss
    }

    pub(crate) fn record_hit(&mut self) {
        self.hits += 1;
    }

    pub(crate) fn record_bypass(&mut self) {
        self.bypasses += 1;
    }

    pub(crate) fn insert_ready(
        &mut self,
        key: RetainedCacheKey,
        fragment: Arc<RetainedFragment>,
        recorded_local_clip: Rect,
        layers_used_delta: u32,
    ) {
        let bytes = estimate_scene_bytes(fragment.commands());
        self.remove_existing(key.sc_node_id);
        if bytes > MAX_CACHE_ESTIMATED_BYTES {
            return;
        }
        self.evict_for(bytes);
        let tick = self.next_tick();
        self.estimated_bytes = self.estimated_bytes.saturating_add(bytes);
        self.entries.insert(
            key.sc_node_id,
            CachedFragmentEntry {
                key,
                state: CachedFragmentState::Ready {
                    fragment,
                    recorded_local_clip,
                    layers_used_delta,
                },
                last_used_tick: tick,
                estimated_bytes: bytes,
            },
        );
    }

    pub(crate) fn insert_ineligible(&mut self, key: RetainedCacheKey) {
        self.remove_existing(key.sc_node_id);
        self.evict_for(0);
        let tick = self.next_tick();
        self.entries.insert(
            key.sc_node_id,
            CachedFragmentEntry {
                key,
                state: CachedFragmentState::Ineligible,
                last_used_tick: tick,
                estimated_bytes: 0,
            },
        );
    }

    pub(crate) fn stats(&self) -> RetainedSceneCacheStats {
        RetainedSceneCacheStats {
            hits: self.hits,
            misses: self.misses,
            bypasses: self.bypasses,
            entries: self.entries.len(),
            estimated_bytes: self.estimated_bytes,
        }
    }

    fn remove_existing(&mut self, node_id: NodeId) {
        if let Some(old) = self.entries.remove(&node_id) {
            self.estimated_bytes = self.estimated_bytes.saturating_sub(old.estimated_bytes);
        }
    }

    fn evict_for(&mut self, incoming_bytes: usize) {
        while !self.entries.is_empty()
            && (self.entries.len() >= MAX_CACHE_ENTRIES
                || self.estimated_bytes.saturating_add(incoming_bytes) > MAX_CACHE_ESTIMATED_BYTES)
        {
            let Some((&oldest_id, _)) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used_tick)
            else {
                break;
            };
            self.remove_existing(oldest_id);
        }
    }
}

fn paint_estimated_bytes(paint: &Paint) -> usize {
    match paint {
        Paint::Gradient(gradient) => gradient.stops.len() * std::mem::size_of::<ColorStop>(),
        Paint::Image(_) => IMAGE_PAINT_OVERHEAD_BYTES,
        Paint::Solid(_) | Paint::Resource(_) | Paint::Custom(_) => 0,
    }
}

pub(crate) fn estimate_scene_bytes(scene: &Scene) -> usize {
    let mut total = scene.commands.capacity() * std::mem::size_of::<RenderCommand>();
    for cmd in &scene.commands {
        let extra = match cmd {
            RenderCommand::PushLayer(layer) => std::mem::size_of_val(layer.clip.elements()),
            RenderCommand::PushClipLayer(clip) => std::mem::size_of_val(clip.clip.elements()),
            RenderCommand::Stroke(stroke) => {
                std::mem::size_of_val(stroke.shape.elements())
                    + paint_estimated_bytes(&stroke.brush)
            }
            RenderCommand::Fill(fill) => {
                std::mem::size_of_val(fill.shape.elements()) + paint_estimated_bytes(&fill.brush)
            }
            RenderCommand::GlyphRun(glyph_run) => {
                glyph_run.glyphs.len() * std::mem::size_of::<Glyph>()
                    + glyph_run.normalized_coords.len() * std::mem::size_of::<NormalizedCoord>()
                    + paint_estimated_bytes(&glyph_run.brush)
            }
            RenderCommand::PopLayer | RenderCommand::BoxShadow(_) => 0,
        };
        total = total.saturating_add(extra);
    }
    total
}

#[cfg(target_os = "windows")]
pub(crate) fn scene_supports_directwrite<SceneType: PaintScene>(scene: &mut SceneType) -> bool {
    use std::cell::RefCell;
    use std::sync::LazyLock;

    thread_local! {
        static DIRECTWRITE_SUPPORT: RefCell<Vec<(&'static str, bool)>> =
            const { RefCell::new(Vec::new()) };
    }
    static PROBE_FONT: LazyLock<FontData> =
        LazyLock::new(|| FontData::new(peniko::Blob::new(Arc::new([])), 0));

    let type_name = std::any::type_name::<SceneType>();
    if let Some(supported) = DIRECTWRITE_SUPPORT.with_borrow(|cache| {
        cache
            .iter()
            .find_map(|&(cached_name, supported)| (cached_name == type_name).then_some(supported))
    }) {
        return supported;
    }
    let supported = pageframe_render::directwrite::supported(scene, &PROBE_FONT);
    DIRECTWRITE_SUPPORT.with_borrow_mut(|cache| {
        if !cache
            .iter()
            .any(|&(cached_name, _)| cached_name == type_name)
        {
            cache.push((type_name, supported));
        }
    });
    supported
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn scene_supports_directwrite<SceneType: PaintScene>(_scene: &mut SceneType) -> bool {
    false
}

pub(crate) struct RetainedRecorder<const DIRECTWRITE: bool> {
    scene: Scene,
}

impl<const DIRECTWRITE: bool> RetainedRecorder<DIRECTWRITE> {
    pub(crate) fn new() -> Self {
        Self {
            scene: Scene::new(),
        }
    }

    pub(crate) fn into_scene(self) -> Scene {
        self.scene
    }
}

impl<const DIRECTWRITE: bool> RenderContext for RetainedRecorder<DIRECTWRITE> {}

impl<const DIRECTWRITE: bool> PaintScene for RetainedRecorder<DIRECTWRITE> {
    fn reset(&mut self) {
        self.scene.reset();
    }

    fn push_layer(
        &mut self,
        fill: Fill,
        blend: impl Into<BlendMode>,
        alpha: f32,
        transform: Affine,
        clip: &impl Shape,
        filter: Option<Arc<Filter>>,
        backdrop_filter: Option<Arc<Filter>>,
    ) {
        self.scene
            .push_layer(fill, blend, alpha, transform, clip, filter, backdrop_filter);
    }

    fn push_clip_layer(&mut self, fill: Fill, transform: Affine, clip: &impl Shape) {
        self.scene.push_clip_layer(fill, transform, clip);
    }

    fn pop_layer(&mut self) {
        self.scene.pop_layer();
    }

    fn stroke<'a>(
        &mut self,
        style: &Stroke,
        transform: Affine,
        brush: impl Into<PaintRef<'a>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
    ) {
        self.scene
            .stroke(style, transform, brush, brush_transform, shape);
    }

    fn fill<'a>(
        &mut self,
        style: Fill,
        transform: Affine,
        brush: impl Into<PaintRef<'a>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
    ) {
        self.scene
            .fill(style, transform, brush, brush_transform, shape);
    }

    fn draw_glyphs<'a, 's: 'a>(
        &'s mut self,
        font: &'a FontData,
        font_size: f32,
        hint: bool,
        normalized_coords: &'a [NormalizedCoord],
        embolden: kurbo::Vec2,
        style: impl Into<StyleRef<'a>>,
        brush: impl Into<PaintRef<'a>>,
        brush_alpha: f32,
        transform: Affine,
        glyph_transform: Option<Affine>,
        glyphs: impl Iterator<Item = Glyph> + Clone,
    ) {
        #[cfg(target_os = "windows")]
        let brush: PaintRef<'a> = {
            let paint: PaintRef<'a> = brush.into();
            if DIRECTWRITE
                && let Paint::Custom(custom) = &paint
                && let Some(native) =
                    custom.downcast_ref::<pageframe_render::directwrite::GlyphPaint>()
            {
                native.draw(&mut self.scene, font, font_size, transform, glyphs);
                return;
            }
            paint
        };
        self.scene.draw_glyphs(
            font,
            font_size,
            hint,
            normalized_coords,
            embolden,
            style,
            brush,
            brush_alpha,
            transform,
            glyph_transform,
            glyphs,
        );
    }

    fn draw_box_shadow(
        &mut self,
        transform: Affine,
        rect: Rect,
        brush: Color,
        radius: f64,
        std_dev: f64,
    ) {
        self.scene
            .draw_box_shadow(transform, rect, brush, radius, std_dev);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pageframe_render::replay_scene_ref;

    #[derive(Default)]
    struct CountingRetainedScene {
        fragment_replays: usize,
        fill_commands: usize,
        clip_layers: usize,
    }

    impl RenderContext for CountingRetainedScene {}

    impl PaintScene for CountingRetainedScene {
        fn reset(&mut self) {
            self.fragment_replays = 0;
            self.fill_commands = 0;
            self.clip_layers = 0;
        }

        fn push_layer(
            &mut self,
            _fill: Fill,
            _blend: impl Into<BlendMode>,
            _alpha: f32,
            _transform: Affine,
            _clip: &impl Shape,
            _filter: Option<Arc<Filter>>,
            _backdrop_filter: Option<Arc<Filter>>,
        ) {
        }

        fn push_clip_layer(&mut self, _fill: Fill, _transform: Affine, _clip: &impl Shape) {
            self.clip_layers += 1;
        }

        fn pop_layer(&mut self) {}

        fn stroke<'a>(
            &mut self,
            _style: &Stroke,
            _transform: Affine,
            _brush: impl Into<PaintRef<'a>>,
            _brush_transform: Option<Affine>,
            _shape: &impl Shape,
        ) {
        }

        fn fill<'a>(
            &mut self,
            _style: Fill,
            _transform: Affine,
            _brush: impl Into<PaintRef<'a>>,
            _brush_transform: Option<Affine>,
            _shape: &impl Shape,
        ) {
            self.fill_commands += 1;
        }

        fn draw_glyphs<'a, 's: 'a>(
            &'s mut self,
            _font: &'a FontData,
            _font_size: f32,
            _hint: bool,
            _normalized_coords: &'a [NormalizedCoord],
            _embolden: kurbo::Vec2,
            _style: impl Into<StyleRef<'a>>,
            _brush: impl Into<PaintRef<'a>>,
            _brush_alpha: f32,
            _transform: Affine,
            _glyph_transform: Option<Affine>,
            _glyphs: impl Iterator<Item = Glyph> + Clone,
        ) {
        }

        fn draw_box_shadow(
            &mut self,
            _transform: Affine,
            _rect: Rect,
            _brush: Color,
            _radius: f64,
            _std_dev: f64,
        ) {
        }

        fn supports_retained_fragments(&self) -> bool {
            true
        }

        fn draw_retained_fragment(&mut self, fragment: &RetainedFragment, transform: Affine) {
            self.fragment_replays += 1;
            replay_scene_ref(fragment.commands(), self, transform);
        }
    }

    fn make_key(node_index: u64, paint_epoch: u64) -> RetainedCacheKey {
        RetainedCacheKey {
            sc_node_id: NodeId::from_u64(node_index),
            paint_epoch,
            global_paint_epoch: 1,
            scale_bits: canonical_f64_bits(1.0),
            linear_2x2_bits: [
                canonical_f64_bits(1.0),
                canonical_f64_bits(0.0),
                canonical_f64_bits(0.0),
                canonical_f64_bits(1.0),
            ],
            fract_phase_bits: [canonical_f64_bits(0.0), canonical_f64_bits(0.0)],
            directwrite: false,
        }
    }

    fn sample_fragment(rect_count: usize) -> Arc<RetainedFragment> {
        let mut scene = Scene::new();
        for index in 0..rect_count {
            let offset = f64::from(u32::try_from(index).unwrap_or(0)) * 4.0;
            scene.fill(
                Fill::NonZero,
                Affine::IDENTITY,
                Color::from_rgb8(20, 80, 160),
                None,
                &Rect::new(offset, offset, offset + 10.0, offset + 10.0),
            );
        }
        Arc::new(RetainedFragment::new(Arc::new(scene)))
    }

    #[test]
    fn probe_and_borrowed_replay_work_for_supporting_scene() {
        let mut target = CountingRetainedScene::default();
        assert!(target.supports_retained_fragments());
        let plain = Scene::new();
        assert!(!plain.supports_retained_fragments());

        let fragment = sample_fragment(5);
        target.draw_retained_fragment(&fragment, Affine::translate((12.0, 24.0)));
        assert_eq!(target.fragment_replays, 1);
        assert_eq!(target.fill_commands, 5);
    }

    fn paint_sample_fragment(scene: &mut impl PaintScene, transform: Affine) {
        scene.push_clip_layer(Fill::NonZero, transform, &Rect::new(4.0, 4.0, 60.0, 60.0));
        scene.fill(
            Fill::NonZero,
            transform,
            Color::from_rgb8(200, 40, 60),
            None,
            &Rect::new(0.0, 0.0, 50.0, 50.0),
        );
        scene.fill(
            Fill::NonZero,
            transform * Affine::translate((10.0, 12.0)),
            Color::from_rgb8(30, 150, 220),
            None,
            &Rect::new(0.0, 0.0, 30.0, 25.0),
        );
        scene.pop_layer();
    }

    #[test]
    fn vello_cpu_borrowed_replay_matches_direct_paint_pixels() {
        let mut recorded = Scene::new();
        paint_sample_fragment(&mut recorded, Affine::IDENTITY);
        let fragment = Arc::new(RetainedFragment::new(Arc::new(recorded)));

        let shift = Affine::translate((13.0, 7.0));
        let direct = pageframe_render::render_to_buffer::<pageframe_render::VelloCpuImageRenderer, _>(
            |scene| paint_sample_fragment(scene, shift),
            96,
            96,
        );
        let replayed =
            pageframe_render::render_to_buffer::<pageframe_render::VelloCpuImageRenderer, _>(
                |scene| {
                    assert!(scene.supports_retained_fragments());
                    scene.draw_retained_fragment(&fragment, shift);
                },
                96,
                96,
            );
        assert_eq!(direct, replayed);
    }

    #[test]
    fn cache_evicts_lru_past_entry_cap_and_checks_clip_coverage() {
        let mut cache = RetainedFragmentCache::default();
        let clip = Rect::new(0.0, 0.0, 100.0, 100.0);

        for index in 1..=u64::try_from(MAX_CACHE_ENTRIES + 8).unwrap_or(72) {
            cache.insert_ready(make_key(index, 1), sample_fragment(4), clip, 1);
        }
        assert_eq!(cache.stats().entries, MAX_CACHE_ENTRIES);

        let oldest = make_key(1, 1);
        assert!(matches!(cache.lookup(&oldest, clip), CacheLookup::Miss));

        let newest = make_key(u64::try_from(MAX_CACHE_ENTRIES + 8).unwrap_or(72), 1);
        assert!(matches!(
            cache.lookup(&newest, Rect::new(10.0, 10.0, 80.0, 80.0)),
            CacheLookup::Hit {
                layers_used_delta: 1,
                ..
            }
        ));
        assert!(matches!(
            cache.lookup(&newest, Rect::new(0.0, 0.0, 150.0, 100.0)),
            CacheLookup::Miss
        ));
    }

    #[test]
    fn transform_decomposition_preserves_fractional_phase_and_rejects_huge_offsets() {
        let decomposed =
            decompose_retained_transform(Affine::new([1.5, 0.0, 0.0, 1.5, 102.25, -45.75]))
                .expect("valid affine");
        assert_eq!(decomposed.replay_offset, Vec2::new(102.0, -46.0));
        assert_eq!(
            decomposed.local_transform.as_coeffs().map(f64::to_bits),
            [1.5, 0.0, 0.0, 1.5, 0.25, 0.25].map(f64::to_bits)
        );
        assert!(decompose_retained_transform(Affine::translate((1.0e8, 0.0))).is_none());
        assert!(decompose_retained_transform(Affine::translate((f64::NAN, 0.0))).is_none());
    }
}
