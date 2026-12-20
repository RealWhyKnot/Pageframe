use super::{EffectBody, ElementCx, PageframeDomPainter, PaintLayerOptions};
use crate::blend::convert_blend_mode;
use crate::retained::{
    CacheLookup, CaptureState, LOCAL_CLIP_MARGIN, MAX_FULL_RECORD_EXTENT, MIN_CACHED_COMMANDS,
    RetainedCacheKey, RetainedFragmentCache, RetainedRecorder, SCROLL_BAND_MARGIN,
    canonical_f64_bits, decompose_retained_transform, rect_contains_rect,
    scene_supports_directwrite,
};
use kurbo::{Affine, Point, Rect, Size, Vec2};
use pageframe_dom::Node;
use pageframe_render::{PaintScene, RetainedFragment, replay_scene_ref};
use peniko::BlendMode;
use std::sync::Arc;
use style::computed_values::position::T as StyloPosition;
use style::dom::TElement;
use style::properties::ComputedValues;

impl PageframeDomPainter<'_, '_> {
    pub(super) fn poison_retained_capture(&self) {
        if let Some(mut state) = self.capture_state.get() {
            state.poisoned = true;
            self.capture_state.set(Some(state));
        }
    }

    pub(super) fn poison_if_escapes_retained_capture(&self, bounds: impl FnOnce() -> Rect) -> bool {
        if let Some(capture) = self.capture_state.get()
            && !rect_contains_rect(capture.viewport, bounds())
        {
            self.poison_retained_capture();
            return true;
        }
        false
    }

    pub(super) fn capture_is_poisoned(&self) -> bool {
        self.capture_state.get().is_some_and(|state| state.poisoned)
    }

    pub(super) fn node_poisons_retained_capture(
        &self,
        node: &Node,
        styles: &ComputedValues,
        is_backdrop_root: bool,
    ) -> bool {
        if self.capture_state.get().is_none() {
            return false;
        }
        let local_name = node.local_name();
        let element = node.element_data();
        let effects = styles.get_effects();
        let has_blend = convert_blend_mode(effects.mix_blend_mode) != BlendMode::default();
        let is_dynamic_media = local_name == "video"
            || local_name == "canvas"
            || element.is_some_and(|el| {
                el.sub_doc_data().is_some()
                    || (node.is_focussed() && el.text_input_data().is_some())
            });
        #[cfg(feature = "custom-widget")]
        let is_custom_widget = self
            .custom_widget_scenes
            .contains_key(&(self.dom.id(), node.id))
            || element.is_some_and(|el| el.custom_widget_data().is_some());
        #[cfg(not(feature = "custom-widget"))]
        let is_custom_widget = false;

        is_backdrop_root
            || !effects.backdrop_filter.0.is_empty()
            || has_blend
            || is_dynamic_media
            || is_custom_widget
            || styles.get_box().position == StyloPosition::Sticky
    }

    fn sc_root_is_ineligible(cx: &ElementCx<'_, '_>, has_visible_scrollbar: bool) -> bool {
        use style::properties::generated::longhands::background_attachment::single_value::computed_value::T as BackgroundAttachment;

        let local_name = cx.node.local_name();
        let has_fixed_bg = cx
            .style
            .get_background()
            .background_attachment
            .0
            .contains(&BackgroundAttachment::Fixed);
        #[cfg(feature = "custom-widget")]
        let is_custom_widget =
            cx.custom_widget_scene.is_some() || cx.element.custom_widget_data().is_some();
        #[cfg(not(feature = "custom-widget"))]
        let is_custom_widget = false;

        local_name == "video"
            || local_name == "canvas"
            || is_custom_widget
            || cx.element.sub_doc_data().is_some()
            || (cx.text_input.is_some() && cx.node.is_focussed())
            || has_fixed_bg
            || !cx.style.get_effects().backdrop_filter.0.is_empty()
            || has_visible_scrollbar
            || cx.style.get_box().position == StyloPosition::Sticky
    }

    fn compute_retained_sc_clips(
        &self,
        cx: &ElementCx<'_, '_>,
        body: &EffectBody<'_>,
        decomposed: crate::retained::DecomposedTransform,
    ) -> Option<(Rect, Rect, Rect)> {
        let layout = cx.node.final_layout();
        let border_box = Rect::from_origin_size(
            Point::ORIGIN,
            Size::new(
                f64::from(layout.size.width) * self.scale,
                f64::from(layout.size.height) * self.scale,
            ),
        );
        let mut sc_local_bbox = decomposed
            .local_transform
            .transform_rect_bbox(cx.node.scrollable_overflow().union(border_box));
        if let Some(stacking_context) = cx.node.stacking_context()
            && !stacking_context.children.is_empty()
        {
            let hoisted = stacking_context.hoisted_content_bbox(
                self.dom.as_ref().tree(),
                cx.node.id,
                self.scale,
            );
            let hoisted_scaled = Rect::new(
                f64::from(hoisted.left) * self.scale,
                f64::from(hoisted.top) * self.scale,
                f64::from(hoisted.right) * self.scale,
                f64::from(hoisted.bottom) * self.scale,
            );
            let hoisted_local = self
                .scrolled_transform(cx.node, decomposed.local_transform)
                .transform_rect_bbox(hoisted_scaled);
            sc_local_bbox = sc_local_bbox.union(hoisted_local);
        }
        if !sc_local_bbox.is_finite() {
            return None;
        }
        let screen_to_local = Vec2::new(
            self.initial_x - decomposed.replay_offset.x,
            self.initial_y - decomposed.replay_offset.y,
        );
        let current_local_clip = body.child_clip_rect + screen_to_local;
        let sc_expanded_bbox = sc_local_bbox.inflate(LOCAL_CLIP_MARGIN, LOCAL_CLIP_MARGIN);
        let required_local_clip = current_local_clip.intersect(sc_expanded_bbox);
        Some((current_local_clip, sc_expanded_bbox, required_local_clip))
    }

    fn record_bypass_and_paint(
        &self,
        cx: &mut ElementCx<'_, '_>,
        scene: &mut impl PaintScene,
        body: &EffectBody<'_>,
    ) {
        self.dom
            .with_retained_scene_cache::<RetainedFragmentCache, _>(
                RetainedFragmentCache::record_bypass,
            );
        self.paint_effect_body(cx, scene, body);
    }

    pub(super) fn paint_effect_body_or_retained(
        &self,
        cx: &mut ElementCx<'_, '_>,
        scene: &mut impl PaintScene,
        body: &EffectBody<'_>,
        options: &PaintLayerOptions<'_>,
        has_backdrop: bool,
    ) {
        let Some(sc) = cx.node.stacking_context() else {
            self.paint_effect_body(cx, scene, body);
            return;
        };
        if self.root_element_id == Some(cx.node.id)
            || cx.node.id == self.dom.root_node().id
            || self.capture_state.get().is_some()
            || self.backdrop_stop.is_some()
            || !scene.supports_retained_fragments()
        {
            self.paint_effect_body(cx, scene, body);
            return;
        }
        if self.dom.devtools().show_layout
            || !self.selection_ranges.is_empty()
            || self.in_projection.get()
            || options.is_backdrop_root
            || options.hidden
            || has_backdrop
        {
            self.record_bypass_and_paint(cx, scene, body);
            return;
        }
        let Some(decomposed) = decompose_retained_transform(cx.transform) else {
            self.record_bypass_and_paint(cx, scene, body);
            return;
        };
        let Some((current_local_clip, sc_expanded_bbox, required_local_clip)) =
            self.compute_retained_sc_clips(cx, body, decomposed)
        else {
            self.record_bypass_and_paint(cx, scene, body);
            return;
        };

        let directwrite = scene_supports_directwrite(scene);
        let key = RetainedCacheKey {
            sc_node_id: cx.node.id,
            paint_epoch: sc.paint_epoch,
            global_paint_epoch: self.dom.global_paint_epoch(),
            scale_bits: canonical_f64_bits(self.scale),
            linear_2x2_bits: decomposed.linear_2x2_bits,
            fract_phase_bits: decomposed.fract_phase_bits,
            directwrite,
        };
        let lookup = self
            .dom
            .with_retained_scene_cache::<RetainedFragmentCache, _>(|cache| {
                cache.lookup(&key, required_local_clip)
            });
        match lookup {
            CacheLookup::Hit {
                fragment,
                layers_used_delta,
            } => {
                self.dom
                    .with_retained_scene_cache::<RetainedFragmentCache, _>(
                        RetainedFragmentCache::record_hit,
                    );
                self.layer_manager.take(layers_used_delta);
                scene
                    .draw_retained_fragment(&fragment, Affine::translate(decomposed.replay_offset));
            }
            CacheLookup::Ineligible => {
                self.paint_effect_body(cx, scene, body);
            }
            CacheLookup::Miss => {
                self.record_and_cache_sc_fragment(
                    cx,
                    scene,
                    body,
                    key,
                    decomposed,
                    (current_local_clip, sc_expanded_bbox, required_local_clip),
                );
            }
        }
    }

    fn record_and_cache_sc_fragment(
        &self,
        cx: &mut ElementCx<'_, '_>,
        scene: &mut impl PaintScene,
        body: &EffectBody<'_>,
        key: RetainedCacheKey,
        decomposed: crate::retained::DecomposedTransform,
        (current_local_clip, sc_expanded_bbox, required_local_clip): (Rect, Rect, Rect),
    ) {
        #[cfg(feature = "scrollbars")]
        let has_visible_scrollbar = self.dom.scrollbar_opacity(cx.node.id) > 0.0;
        #[cfg(not(feature = "scrollbars"))]
        let has_visible_scrollbar = false;
        if Self::sc_root_is_ineligible(cx, has_visible_scrollbar) {
            self.dom
                .with_retained_scene_cache::<RetainedFragmentCache, _>(|cache| {
                    cache.insert_ineligible(key);
                    cache.record_bypass();
                });
            self.paint_effect_body(cx, scene, body);
            return;
        }
        let recorded_local_clip = if sc_expanded_bbox.width() <= MAX_FULL_RECORD_EXTENT
            && sc_expanded_bbox.height() <= MAX_FULL_RECORD_EXTENT
        {
            sc_expanded_bbox.union(required_local_clip)
        } else {
            current_local_clip
                .inflate(SCROLL_BAND_MARGIN, SCROLL_BAND_MARGIN)
                .intersect(sc_expanded_bbox)
                .union(required_local_clip)
        };
        let local_body = EffectBody {
            child_clip_rect: recorded_local_clip,
            ..*body
        };
        let saved_transform = cx.transform;
        let layers_before = self.layer_manager.layers_used();
        let deferred_base = self.deferred_paints.borrow().len();

        cx.transform = decomposed.local_transform;
        self.capture_state.set(Some(CaptureState {
            viewport: recorded_local_clip,
            poisoned: false,
        }));
        let recorded = if key.directwrite {
            let mut recorder = RetainedRecorder::<true>::new();
            self.paint_effect_body(cx, &mut recorder, &local_body);
            recorder.into_scene()
        } else {
            let mut recorder = RetainedRecorder::<false>::new();
            self.paint_effect_body(cx, &mut recorder, &local_body);
            recorder.into_scene()
        };
        cx.transform = saved_transform;
        let capture = self.capture_state.take();

        let poisoned = capture.is_none_or(|state| state.poisoned);
        let deferred_escaped = self.deferred_paints.borrow().len() != deferred_base;
        let layers_used_delta = self.layer_manager.layers_used() - layers_before;

        if poisoned || deferred_escaped {
            self.layer_manager.restore(layers_before);
            self.deferred_paints.borrow_mut().truncate(deferred_base);
            self.dom
                .with_retained_scene_cache::<RetainedFragmentCache, _>(|cache| {
                    cache.insert_ineligible(key);
                    cache.record_bypass();
                });
            self.paint_effect_body(cx, scene, body);
            return;
        }
        let replay_transform = Affine::translate(decomposed.replay_offset);
        if recorded.commands.len() < MIN_CACHED_COMMANDS {
            self.dom
                .with_retained_scene_cache::<RetainedFragmentCache, _>(|cache| {
                    cache.insert_ineligible(key);
                });
            replay_scene_ref(&recorded, scene, replay_transform);
            return;
        }
        let fragment = Arc::new(RetainedFragment::new(Arc::new(recorded)));
        self.dom
            .with_retained_scene_cache::<RetainedFragmentCache, _>(|cache| {
                cache.insert_ready(
                    key,
                    Arc::clone(&fragment),
                    recorded_local_clip,
                    layers_used_delta,
                );
            });
        scene.draw_retained_fragment(&fragment, replay_transform);
    }
}
