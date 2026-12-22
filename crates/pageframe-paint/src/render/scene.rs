use super::{DeferredPaint, PageframeDomPainter};
use crate::color::{Color, ToColorColor as _};
use crate::debug_overlay::render_debug_overlay;
use kurbo::{Affine, Point, Rect, Vec2};
use pageframe_dom::CopyStyleGetters;
use pageframe_dom::node::{NodeData, TextNodeData};
use pageframe_dom::{ElementData, Node, NodeId};
use pageframe_render::PaintScene;
use pageframe_traits::deep_stack::with_deep_stack;
use peniko::Fill;
use style::properties::ComputedValues;
use style::values::computed::{Contain, Overflow};
use style::values::specified::box_::{DisplayInside, DisplayOutside};

impl<'dom> PageframeDomPainter<'dom, '_> {
    pub(crate) fn paint_scene(&self, scene: &mut impl PaintScene) {
        if self.dom.has_pending_critical_resources() {
            return;
        }

        let viewport_scroll = self.dom.as_ref().viewport_scroll();

        let Some(root_element) = self.dom.as_ref().try_root_element() else {
            return;
        };
        let root_id = root_element.id;
        let bg_width = f64::from(self.width).max(f64::from(root_element.final_layout().size.width));
        let bg_height =
            f64::from(self.height).max(f64::from(root_element.final_layout().size.height));

        let background_color = self
            .canvas_source
            .and_then(|id| self.dom.as_ref().get_node(id))
            .and_then(|source| source.primary_styles())
            .map(|style| {
                let current_color = style.clone_color();
                style
                    .get_background_color()
                    .resolve_to_absolute(&current_color)
            });

        if let Some(bg_color) = background_color {
            let bg_color = bg_color.as_srgb_color();
            let rect =
                Rect::from_origin_size((self.initial_x, self.initial_y), (bg_width, bg_height));
            scene.fill(Fill::NonZero, Affine::IDENTITY, bg_color, None, &rect);
        }

        let viewport_clip_rect = Rect::new(0.0, 0.0, f64::from(self.width), f64::from(self.height));

        self.render_element(
            scene,
            root_id,
            Affine::translate(Vec2 {
                x: self.initial_x - (viewport_scroll.x * self.scale),
                y: self.initial_y - (viewport_scroll.y * self.scale),
            }),
            viewport_clip_rect,
        );
        self.draw_top_layer(scene, viewport_clip_rect);
        if !self.backdrop_reached.get() {
            let origin = Affine::translate((self.initial_x, self.initial_y));
            let canvas = background_color
                .map(|color| color.as_srgb_color())
                .filter(|color| color.components[3] > 0.0)
                .or_else(|| super::dark_canvas(self.dom))
                .unwrap_or(Color::WHITE);
            self.element_cx(root_element, *root_element.final_layout(), origin, None)
                .draw_viewport_scrollbars(scene, canvas);
        }
        self.draw_select_popup(scene);
        self.draw_date_popup(scene);
        self.draw_tooltip(scene);

        if self.dom.devtools().highlight_hover
            && let Some(node_id) = self.dom.as_ref().get_hover_node_id()
        {
            render_debug_overlay(
                scene,
                self.dom,
                node_id,
                self.scale,
                self.initial_x,
                self.initial_y,
            );
        }
        if let Some(node_id) = self.dom.devtools().highlight_node
            && self
                .dom
                .as_ref()
                .get_node(node_id)
                .is_some_and(|node| node.element_data().is_some())
        {
            render_debug_overlay(
                scene,
                self.dom,
                node_id,
                self.scale,
                self.initial_x,
                self.initial_y,
            );
        }
    }

    fn draw_top_layer(&self, scene: &mut impl PaintScene, clip_rect: Rect) {
        let dom = self.dom;
        let viewport = Rect::from_origin_size(
            (self.initial_x, self.initial_y),
            (f64::from(self.width), f64::from(self.height)),
        );
        for &node_id in dom.top_layer() {
            if self.backdrop_reached.get() {
                return;
            }
            let Some(node) = dom.get_node(node_id) else {
                continue;
            };
            if matches!(node.taffy_display(), taffy::Display::None) {
                continue;
            }
            if let Some(style) = dom.backdrop_style(node_id) {
                let current_color = style.clone_color();
                let color = style
                    .get_background_color()
                    .resolve_to_absolute(&current_color)
                    .as_srgb_color()
                    .multiply_alpha(style.get_effects().opacity);
                if color.components[3] > 0.0 {
                    scene.fill(Fill::NonZero, Affine::IDENTITY, color, None, &viewport);
                }
            }
            let origin = dom.top_layer_origin(node_id);
            let transform = Affine::translate(Vec2 {
                x: self.initial_x + f64::from(origin.x) * self.scale,
                y: self.initial_y + f64::from(origin.y) * self.scale,
            });
            self.top_layer_node.set(Some(node_id));
            self.render_element(scene, node_id, transform, clip_rect);
            self.top_layer_node.set(None);
        }
    }

    pub(super) fn node_transform(&self, node: &Node, parent: Affine) -> Affine {
        self.node_position(node, parent) * node.transform().copied().unwrap_or_default()
    }

    pub(super) fn node_position(&self, node: &Node, parent: Affine) -> Affine {
        let location = node.final_layout().location + node.sticky_offset();
        parent
            * Affine::translate(
                Vec2::new(f64::from(location.x), f64::from(location.y)) * self.scale,
            )
    }

    pub(super) fn scrolled_transform(&self, node: &Node, transform: Affine) -> Affine {
        transform.then_translate(Vec2 {
            x: -node.scroll_offset().x * self.scale,
            y: -node.scroll_offset().y * self.scale,
        })
    }

    pub(super) fn should_clip_node(&self, node: &Node, styles: &ComputedValues) -> bool {
        let box_style = styles.get_box();
        let contain_paint = box_style.slow_clone_contain().contains(Contain::PAINT) && {
            let display = styles.clone_display();
            let is_internal_table_box_other_than_cell = display.outside()
                == DisplayOutside::InternalTable
                && display.inside() != DisplayInside::TableCell;
            !display.is_inline_flow() && !is_internal_table_box_other_than_cell
        };
        let element = node.element_data();
        self.root_element_id != Some(node.id)
            && (element.and_then(ElementData::raster_image_data).is_some()
                || element.and_then(ElementData::sub_doc_data).is_some()
                || element.and_then(ElementData::text_input_data).is_some()
                || contain_paint
                || node
                    .used_overflow()
                    .is_some_and(|overflow| overflow != (Overflow::Visible, Overflow::Visible)))
    }

    pub(super) fn viewport_rect(&self) -> Rect {
        if let Some(capture) = self.capture_state.get() {
            return capture.viewport;
        }
        Rect::new(
            self.initial_x,
            self.initial_y,
            self.initial_x + f64::from(self.width),
            self.initial_y + f64::from(self.height),
        )
    }

    pub(super) fn render_node(
        &self,
        scene: &mut impl PaintScene,
        node_id: NodeId,
        parent_style_transform: Affine,
        clip_rect: Rect,
    ) {
        let node = &self.dom.as_ref().tree()[node_id];

        match &node.data {
            NodeData::Element(_) | NodeData::AnonymousBlock(_) => {
                self.render_element(scene, node_id, parent_style_transform, clip_rect);
            }
            NodeData::Text(TextNodeData { .. })
            | NodeData::Document(_)
            | NodeData::Comment { .. } => {}
        }
    }

    pub(super) fn next_deferred_batch(&self, base: usize, batch: &mut Vec<DeferredPaint>) -> bool {
        let mut pending = self.deferred_paints.borrow_mut();
        let Some(tail) = pending.get(base..).filter(|tail| !tail.is_empty()) else {
            return false;
        };
        if tail.iter().any(DeferredPaint::is_foreground) {
            batch.extend(pending.extract_if(base.., |paint| {
                paint.is_foreground() && !paint.is_table_borders()
            }));
            batch.extend(pending.extract_if(base.., |paint| paint.is_table_borders()));
        } else {
            batch.extend(pending.drain(base..));
        }
        true
    }

    pub(super) fn flush_deferred_paints(&'dom self, scene: &mut impl PaintScene, base: usize) {
        let mut batch = self.deferred_batches.borrow_mut().pop().unwrap_or_default();
        while self.next_deferred_batch(base, &mut batch) {
            for paint in batch.drain(..) {
                match paint {
                    DeferredPaint::TableBorders { node_id, transform } => {
                        let node = &self.dom.as_ref().tree()[node_id];
                        let cx = self.element_cx(node, *node.final_layout(), transform, None);
                        cx.paint_table_borders(scene);
                    }
                    DeferredPaint::Foreground {
                        node_id,
                        transform,
                        content_position,
                        clip_rect,
                    } => {
                        let node = &self.dom.as_ref().tree()[node_id];
                        let cx = self.element_cx(node, *node.final_layout(), transform, None);
                        cx.draw_float_children(scene, cx.transform, clip_rect);
                        cx.draw_inline_layout(scene, content_position);
                        cx.draw_marker(scene, content_position);
                        cx.draw_children(scene, cx.transform, clip_rect, None);
                    }
                    DeferredPaint::Element {
                        node_id,
                        transform,
                        clip_rect,
                        ..
                    } => with_deep_stack(|| self.render_node(scene, node_id, transform, clip_rect)),
                    DeferredPaint::InlineLayer {
                        root,
                        layer,
                        transform,
                    } => {
                        let node = &self.dom.as_ref().tree()[root];
                        let transform = self.node_transform(node, transform);
                        let layout = *node.final_layout();
                        let cx = self.element_cx(node, layout, transform, None);
                        let edges = (layout.padding + layout.border).map(f64::from);
                        cx.draw_inline_layout_in(
                            scene,
                            Point::new(edges.left, edges.top),
                            Some(layer),
                        );
                    }
                }
            }
        }
        self.deferred_batches.borrow_mut().push(batch);
    }
}
