use super::{
    ElementCx, PageframeDomPainter,
    box_geometry::{line_ellipsis, snap_vertical_baseline},
    is_painted_above_text,
};
use crate::color::Color;
use crate::layers::LayerManager;
use crate::text::TextPaintOptions;
use kurbo::Affine;
use pageframe_dom::node::SpecialElementData;
use pageframe_dom::{Node, NodeId};
use pageframe_render::PaintScene;
use pageframe_traits::deep_stack::with_deep_stack;
use peniko::BlendMode;
use style::properties::ComputedValues;
use style::properties::generated::longhands::visibility::computed_value::T as StyloVisibility;

impl PageframeDomPainter<'_, '_> {
    pub(super) fn draw_text_mask(
        &self,
        scene: &mut impl PaintScene,
        node_id: NodeId,
        transform: Affine,
        root: bool,
    ) {
        let node = &self.dom.as_ref().tree()[node_id];
        if matches!(node.taffy_display(), taffy::Display::None) || (!root && node.is_out_of_flow())
        {
            return;
        }
        let Some(styles) = node.primary_styles() else {
            return;
        };
        if styles.get_inherited_box().visibility != StyloVisibility::Visible
            || node.element_data().is_none()
        {
            return;
        }
        let cx = self.element_cx(node, *node.final_layout(), transform, None);
        let should_clip = self.should_clip_node(node, &styles);
        let pushed = if !should_clip {
            false
        } else if cx.text_input.is_some_and(|input| !input.is_multiline) {
            self.layer_manager.maybe_push_layer(
                scene,
                true,
                BlendMode::default(),
                1.0,
                transform,
                &cx.frame.text_input_clip_rect(),
                None,
                None,
            )
        } else if !cx.frame.has_border_radius() {
            self.layer_manager.maybe_push_layer(
                scene,
                true,
                BlendMode::default(),
                1.0,
                transform,
                &cx.frame.padding_box,
                None,
                None,
            )
        } else {
            self.layer_manager.maybe_push_layer(
                scene,
                true,
                BlendMode::default(),
                1.0,
                transform,
                &cx.frame.padding_box_shape(),
                None,
                None,
            )
        };
        let transform = self.scrolled_transform(node, transform);
        self.stroke_inline_text_mask(scene, node, &styles, &cx, transform);
        if let Some(children) = node.layout_children() {
            for &child_id in children {
                let child = &self.dom.as_ref().tree()[child_id];
                if let SpecialElementData::TableRoot(table) = &cx.element.special_data
                    && table.cell_is_collapsed(child_id)
                    && !is_painted_above_text(child, false)
                {
                    continue;
                }
                with_deep_stack(|| {
                    self.draw_text_mask(
                        scene,
                        child_id,
                        self.node_transform(child, transform),
                        false,
                    );
                });
            }
        }
        LayerManager::maybe_pop_layer(scene, pushed);
    }

    fn stroke_inline_text_mask(
        &self,
        scene: &mut impl PaintScene,
        node: &Node,
        styles: &ComputedValues,
        cx: &ElementCx<'_, '_>,
        transform: Affine,
    ) {
        let Some(layout) = node
            .flags
            .is_inline_root()
            .then_some(&cx.element.inline_layout_data)
            .and_then(Option::as_ref)
        else {
            return;
        };
        let layout_box = node.final_layout();
        let subpixel_offset = layout.content_box_subpixel_offset;
        let origin_x =
            f64::from(layout_box.padding.left + layout_box.border.left + subpixel_offset.x)
                - node.scroll_offset().x;
        let origin_y =
            f64::from(layout_box.padding.top + layout_box.border.top + subpixel_offset.y)
                - node.scroll_offset().y;
        let is_vertical = styles.writing_mode.is_vertical();
        let text_transform = transform
            * Affine::translate((origin_x * self.scale, origin_y * self.scale))
            * cx.inline_axes(is_vertical)
            * Affine::translate((0.0, f64::from(layout.block_offset) * self.scale));
        let text_transform = if is_vertical {
            snap_vertical_baseline(text_transform, transform)
        } else {
            text_transform
        };
        let (visible_lines, ellipsis) = line_ellipsis(
            styles,
            &layout.layout,
            cx.inline_content_extent(is_vertical),
            pageframe_dom::util::inherited_clamp_line(node),
        );
        crate::text::stroke_text(
            scene,
            layout.layout.lines().take(visible_lines),
            self.dom,
            text_transform,
            TextPaintOptions {
                scale: self.scale,
                brush_override: Some(Color::BLACK),
                ellipsis,
                text: Some(&layout.text),
                group: None,
                flat_ancestors: false,
                decorate: true,
            },
            node.id,
            &mut self.draw_text_context.borrow_mut(),
        );
    }
}
