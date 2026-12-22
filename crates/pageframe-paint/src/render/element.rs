use super::{
    ClipMode, EffectBody, ElementCx, ElementEffects, ElementGeometry, OuterEffectLayers,
    PageframeDomPainter, PaintLayerOptions, box_geometry::pixel_phase,
    is_culled_or_unrepresentable, is_flex_or_grid, is_painted_above_text,
};
use crate::blend::convert_blend_mode;
use crate::filters::{filter_reach, pixel_filters};
use crate::kurbo_css::flatten_quarter_arcs;
use crate::layers::LayerManager;
use kurbo::{Affine, Point, Rect, Size, Vec2};
use pageframe_dom::CopyStyleGetters;
use pageframe_dom::node::SpecialElementData;
use pageframe_dom::{ElementData, Node, NodeId};
use pageframe_render::PaintScene;
use peniko::{BlendMode, Fill};
use style::computed_values::float::T as StyloFloat;
use style::computed_values::isolation::T as Isolation;
use style::dom::TElement;
use style::properties::ComputedValues;
use style::properties::generated::longhands::visibility::computed_value::T as StyloVisibility;
use style::values::specified::box_::DisplayInside;

impl PageframeDomPainter<'_, '_> {
    pub(super) fn render_element(
        &self,
        scene: &mut impl PaintScene,
        node_id: NodeId,
        parent_style_transform: Affine,
        clip_rect: Rect,
    ) {
        let node = &self.dom.as_ref().tree()[node_id];
        match self.projection(node) {
            Some(projection) => {
                if self.capture_state.get().is_some() {
                    self.poison_retained_capture();
                    return;
                }
                self.render_projected_element(
                    scene,
                    node_id,
                    parent_style_transform,
                    clip_rect,
                    &projection,
                );
            }
            None => {
                self.render_element_with(scene, node_id, parent_style_transform, clip_rect, None);
            }
        }
    }

    pub(super) fn render_element_with(
        &self,
        scene: &mut impl PaintScene,
        node_id: NodeId,
        parent_style_transform: Affine,
        clip_rect: Rect,
        own_transform: Option<Affine>,
    ) {
        if self.backdrop_stop == Some(node_id) {
            self.backdrop_reached.set(true);
        }
        if self.backdrop_reached.get() || self.capture_is_poisoned() {
            return;
        }
        if self.top_layer_node.get() != Some(node_id) && self.dom.as_ref().is_in_top_layer(node_id)
        {
            return;
        }
        let is_backdrop_root = self.backdrop_root == Some(node_id);
        if is_backdrop_root {
            self.backdrop_started.set(true);
        }
        let node = &self.dom.as_ref().tree()[node_id];
        if matches!(node.taffy_display(), taffy::Display::None) {
            return;
        }
        let Some(styles) = node.primary_styles() else {
            return;
        };
        if self.node_poisons_retained_capture(node, &styles, is_backdrop_root) {
            self.poison_retained_capture();
            return;
        }
        if node.local_name() == "input"
            && node
                .element_data()
                .and_then(ElementData::input_type)
                .as_deref()
                == Some("hidden")
        {
            return;
        }
        let hidden = styles.get_inherited_box().visibility != StyloVisibility::Visible;
        if hidden
            && self.handle_hidden_visibility(
                scene,
                node,
                &styles,
                parent_style_transform,
                clip_rect,
            )
        {
            return;
        }

        let Some(effects) = self.resolve_element_effects(node, &styles, is_backdrop_root) else {
            return;
        };
        let Some(geometry) = self.compute_element_geometry(
            node,
            &styles,
            parent_style_transform,
            own_transform,
            &effects.filters,
            clip_rect,
        ) else {
            return;
        };

        #[cfg(feature = "custom-widget")]
        let custom_widget_scene = self.custom_widget_scenes.get(&(self.dom.id(), node_id));
        #[cfg(not(feature = "custom-widget"))]
        let custom_widget_scene = None;

        let mut cx = self.element_cx(
            node,
            *node.final_layout(),
            geometry.transform,
            custom_widget_scene,
        );
        let (clip_mode, child_clip_rect) = Self::resolve_clip_mode(
            &cx,
            geometry.should_clip,
            geometry.screen_transform,
            clip_rect,
        );
        let options = PaintLayerOptions {
            opacity: effects.opacity,
            row_opacity: effects.row_opacity,
            filters: &effects.filters,
            content_position: geometry.content_position,
            child_clip_rect,
            clip_mode,
            is_backdrop_root,
            hidden,
            has_own_transform: own_transform.is_some(),
        };
        self.paint_element_layers(scene, &mut cx, &styles, &options);
    }

    fn resolve_element_effects(
        &self,
        node: &Node,
        styles: &ComputedValues,
        is_backdrop_root: bool,
    ) -> Option<ElementEffects> {
        let effects = styles.get_effects();
        if effects.opacity == 0.0 {
            return None;
        }
        let opacity = if is_backdrop_root {
            1.0
        } else {
            effects.opacity
        };
        let row_opacity = node.row_opacity()
            * node.removed_cell_opacity()
            * node.skipped_ancestor_opacity()
            * node.inline_ancestor_opacity();
        if row_opacity == 0.0 {
            return None;
        }
        let filters = if is_backdrop_root || effects.filter.0.is_empty() {
            Vec::new()
        } else {
            pixel_filters(&effects.filter.0, &styles.clone_color(), self.scale)
        };
        Some(ElementEffects {
            opacity,
            row_opacity,
            filters,
        })
    }

    pub(super) fn visits_unseen_boxes(&self) -> bool {
        self.backdrop_stop.is_some()
            || self.backdrop_root.is_some()
            || self.capture_state.get().is_some()
    }

    pub(super) fn screen_transform(&self, transform: Affine) -> Affine {
        if self.capture_state.get().is_some() {
            transform
        } else {
            Affine::translate(Vec2 {
                x: -self.initial_x,
                y: -self.initial_y,
            }) * transform
        }
    }

    pub(super) fn bounds_on_screen(&self, node: &Node, transform: Affine) -> (Affine, Rect) {
        let size = node.final_layout().size;
        let border_box = Rect::new(
            0.0,
            0.0,
            f64::from(size.width) * self.scale,
            f64::from(size.height) * self.scale,
        );
        let screen_transform = self.screen_transform(transform);
        let ink = node.scrollable_overflow().union(border_box);
        (screen_transform, screen_transform.transform_rect_bbox(ink))
    }

    fn compute_element_geometry(
        &self,
        node: &Node,
        styles: &ComputedValues,
        parent_style_transform: Affine,
        own_transform: Option<Affine>,
        filters: &[crate::filters::PixelFilter],
        clip_rect: Rect,
    ) -> Option<ElementGeometry> {
        let should_clip = self.should_clip_node(node, styles);
        let taffy::Layout {
            size,
            border,
            padding,
            ..
        } = *node.final_layout();
        let scaled_pb = (padding + border).map(f64::from);
        let content_position = Point {
            x: scaled_pb.left,
            y: scaled_pb.top,
        };
        let content_box_size = Size {
            width: (f64::from(size.width) - scaled_pb.left - scaled_pb.right) * self.scale,
            height: (f64::from(size.height) - scaled_pb.top - scaled_pb.bottom) * self.scale,
        };

        let transform = match own_transform {
            Some(own) => self.node_position(node, parent_style_transform) * own,
            None => self.node_transform(node, parent_style_transform),
        };
        let (screen_transform, screen_bbox) = self.bounds_on_screen(node, transform);
        let reach = filter_reach(filters);
        let screen_bbox = Rect::new(
            screen_bbox.x0 + reach.x0,
            screen_bbox.y0 + reach.y0,
            screen_bbox.x1 + reach.x1,
            screen_bbox.y1 + reach.y1,
        );
        if is_culled_or_unrepresentable(screen_bbox, clip_rect) {
            return None;
        }
        if !filters.is_empty() && self.poison_if_escapes_retained_capture(|| screen_bbox) {
            return None;
        }
        let clip_area = content_box_size.width * content_box_size.height;
        let overflow_area =
            node.scrollable_overflow().width() * node.scrollable_overflow().height();
        if should_clip && clip_area < 0.01 && overflow_area < 0.01 {
            return None;
        }
        Some(ElementGeometry {
            should_clip,
            content_position,
            transform,
            screen_transform,
        })
    }

    fn resolve_clip_mode(
        cx: &ElementCx<'_, '_>,
        should_clip: bool,
        screen_transform: Affine,
        clip_rect: Rect,
    ) -> (ClipMode, Rect) {
        let clip_mode = if !should_clip {
            ClipMode::None
        } else if cx.text_input.is_some_and(|input| !input.is_multiline) {
            ClipMode::TextInput
        } else {
            ClipMode::PaddingBox
        };
        let child_clip_rect = match clip_mode {
            ClipMode::None => clip_rect,
            ClipMode::TextInput => clip_rect
                .intersect(screen_transform.transform_rect_bbox(cx.frame.text_input_clip_rect())),
            ClipMode::PaddingBox => {
                clip_rect.intersect(screen_transform.transform_rect_bbox(cx.frame.padding_box))
            }
        };
        (clip_mode, child_clip_rect)
    }

    fn handle_hidden_visibility(
        &self,
        scene: &mut impl PaintScene,
        node: &Node,
        styles: &ComputedValues,
        parent_style_transform: Affine,
        clip_rect: Rect,
    ) -> bool {
        if self.root_element_id == Some(node.id) {
            let transform = self.node_transform(node, parent_style_transform);
            self.element_cx(node, *node.final_layout(), transform, None)
                .draw_canvas_background(scene);
        }
        if styles.clone_display().inside() == DisplayInside::TableCell
            && styles.get_inherited_box().visibility == StyloVisibility::Collapse
        {
            let transform = self.node_transform(node, parent_style_transform);
            let cx = self.element_cx(node, *node.final_layout(), transform, None);
            let base = self.deferred_paints.borrow().len();
            cx.draw_children(scene, transform, clip_rect, Some(base));
            return true;
        }
        !self.has_visible_descendant(node)
    }

    fn paint_element_layers(
        &self,
        scene: &mut impl PaintScene,
        cx: &mut ElementCx<'_, '_>,
        styles: &ComputedValues,
        options: &PaintLayerOptions<'_>,
    ) {
        let node = cx.node;
        let clip_path_shape = if options.is_backdrop_root {
            None
        } else {
            self.dom.clip_path_of(node)
        };
        let has_clip_path = clip_path_shape.is_some();
        let clip_fill = if clip_path_shape.as_ref().is_some_and(|clip| clip.evenodd) {
            Fill::EvenOdd
        } else {
            Fill::NonZero
        };
        let mut clip_path_for_layer = clip_path_shape.map_or_default(|clip| clip.path);
        if has_clip_path {
            clip_path_for_layer.apply_affine(Affine::scale(self.scale));
            if let Some(phase) = pixel_phase(cx.transform) {
                clip_path_for_layer = flatten_quarter_arcs(&clip_path_for_layer, phase);
            }
        }

        let css_clip_rect = cx.css_clip_rect();
        if css_clip_rect.is_some_and(|rect| rect.is_zero_area()) {
            return;
        }
        let outer_layers =
            self.push_outer_effect_layers(scene, cx.transform, css_clip_rect, styles, options);
        let body = self.build_effect_body(
            cx,
            styles,
            options,
            has_clip_path || css_clip_rect.is_some(),
        );

        if options.filters.is_empty() && !has_clip_path && body.paints_own_box {
            cx.draw_box_shadow_under_legend(scene);
        }
        let backdrop = if options.is_backdrop_root || options.hidden {
            None
        } else {
            self.backdrop(node, styles, cx, options.has_own_transform)
        };

        self.layer_manager.maybe_with_clip_layer(
            scene,
            has_clip_path,
            clip_fill,
            cx.transform,
            &clip_path_for_layer,
            |scene| {
                self.paint_filtered_or_direct(
                    scene,
                    cx,
                    &body,
                    options,
                    has_clip_path,
                    backdrop.as_ref(),
                );
            },
        );

        LayerManager::maybe_pop_layer(scene, outer_layers.blend);
        LayerManager::maybe_pop_layer(scene, outer_layers.row);
        LayerManager::maybe_pop_layer(scene, outer_layers.css_clip);
    }

    fn push_outer_effect_layers(
        &self,
        scene: &mut impl PaintScene,
        transform: Affine,
        css_clip_rect: Option<Rect>,
        styles: &ComputedValues,
        options: &PaintLayerOptions<'_>,
    ) -> OuterEffectLayers {
        let css_clip = self.layer_manager.maybe_push_layer(
            scene,
            css_clip_rect.is_some(),
            BlendMode::default(),
            1.0,
            transform,
            &css_clip_rect.unwrap_or(Rect::ZERO),
            None,
            None,
        );
        let row = self.layer_manager.maybe_push_layer(
            scene,
            options.row_opacity < 1.0,
            BlendMode::default(),
            options.row_opacity,
            Affine::IDENTITY,
            &self.viewport_rect(),
            None,
            None,
        );

        let effects = styles.get_effects();
        let blend_mode = if options.is_backdrop_root {
            BlendMode::default()
        } else {
            convert_blend_mode(effects.mix_blend_mode)
        };
        let isolate = styles.get_box().isolation == Isolation::Isolate;
        let blend = self.layer_manager.maybe_push_layer(
            scene,
            isolate || blend_mode != BlendMode::default(),
            blend_mode,
            if isolate { 1.0 - f32::EPSILON } else { 1.0 },
            Affine::IDENTITY,
            &self.viewport_rect(),
            None,
            None,
        );
        OuterEffectLayers {
            css_clip,
            row,
            blend,
        }
    }

    fn build_effect_body<'node>(
        &self,
        cx: &ElementCx<'node, '_>,
        styles: &ComputedValues,
        options: &PaintLayerOptions<'_>,
        has_clip: bool,
    ) -> EffectBody<'node> {
        let node = cx.node;
        let parent = node
            .layout_parent
            .get()
            .and_then(|parent_id| self.dom.as_ref().tree().get(parent_id));
        let is_removed_cell = parent.and_then(Node::element_data).is_some_and(|element| {
            match &element.special_data {
                SpecialElementData::TableRoot(table) => table.cell_is_collapsed(node.id),
                _ => false,
            }
        });
        let paints_own_box =
            !options.hidden && !node.is_inline_with_only_block_children() && !is_removed_cell;
        let parent_is_flex_or_grid = parent.is_some_and(is_flex_or_grid);
        let is_table_part = parent.is_some_and(|parent| parent.flags.is_table_root());
        let is_paint_scope = parent.is_none_or(|parent| parent.flags.is_inline_root())
            || (parent_is_flex_or_grid && !is_table_part)
            || node.stacking_context().is_some()
            || is_painted_above_text(node, parent_is_flex_or_grid)
            || styles.clone_float() != StyloFloat::None
            || node.flags.is_table_root()
            || node.columns().is_some()
            || options.clip_mode != ClipMode::None
            || !options.filters.is_empty()
            || has_clip
            || options.has_own_transform
            || cx.custom_widget_scene.is_some();
        EffectBody {
            node,
            is_paint_scope,
            paints_own_box,
            clip_mode: options.clip_mode,
            content_position: options.content_position,
            child_clip_rect: options.child_clip_rect,
        }
    }
}
