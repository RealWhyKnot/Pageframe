use super::{
    ElementCx,
    box_geometry::{corner_radii, line_ellipsis, pixel_phase, snap_vertical_baseline},
    pixels, table_borders, text_field,
};
use crate::color::ToColorColor as _;
use crate::kurbo_css::CssBox;
use crate::text::TextPaintOptions;
use kurbo::{Affine, Insets, Point, Rect, Size, Vec2};
use num_traits::ToPrimitive as _;
use pageframe_dom::node::TextInputData;
use pageframe_dom::{CopyStyleGetters, NodeId, WritingModeExt as _};
use pageframe_render::PaintScene;
use peniko::Fill;
use style::logical_geometry::PhysicalSide;
use style::properties::ComputedValues;
use style::values::computed::{BorderStyle, CSSPixelLength, ColorOrAuto};
use taffy::Layout;

impl ElementCx<'_, '_> {
    fn inline_fragment_edges(
        &self,
        style: &ComputedValues,
        fragment: &crate::text::InlineFragment,
    ) -> (Insets, Insets, [bool; 4]) {
        let basis = self
            .element
            .inline_layout_data
            .as_ref()
            .map_or(0.0, |layout| layout.percent_basis);
        let basis = CSSPixelLength::new(basis);
        let s_border = style.get_border();
        let s_padding = style.get_padding();
        let width = |width: &style::values::computed::BorderSideWidth, line: BorderStyle| {
            if line.none_or_hidden() {
                0.0
            } else {
                table_borders::device_width(width.0.to_f64_px() * self.scale)
            }
        };
        let inset = |value: &style::values::computed::NonNegativeLengthPercentage| {
            f64::from(value.0.resolve(basis).px()) * self.scale
        };
        let writing_mode = style.writing_mode;
        let present = |side: PhysicalSide| {
            if side == writing_mode.inline_start_physical_side() {
                fragment.is_start
            } else if side == writing_mode.inline_end_physical_side() {
                fragment.is_end
            } else {
                true
            }
        };
        let has_left = present(PhysicalSide::Left);
        let has_top = present(PhysicalSide::Top);
        let has_right = present(PhysicalSide::Right);
        let has_bottom = present(PhysicalSide::Bottom);
        let side = |is_present: bool, value: f64| if is_present { value } else { 0.0 };
        let border = Insets::new(
            side(
                has_left,
                width(&s_border.border_left_width, s_border.border_left_style),
            ),
            side(
                has_top,
                width(&s_border.border_top_width, s_border.border_top_style),
            ),
            side(
                has_right,
                width(&s_border.border_right_width, s_border.border_right_style),
            ),
            side(
                has_bottom,
                width(&s_border.border_bottom_width, s_border.border_bottom_style),
            ),
        );
        let padding = Insets::new(
            side(has_left, inset(&s_padding.padding_left)),
            side(has_top, inset(&s_padding.padding_top)),
            side(has_right, inset(&s_padding.padding_right)),
            side(has_bottom, inset(&s_padding.padding_bottom)),
        );
        (border, padding, [has_left, has_top, has_right, has_bottom])
    }

    pub(super) fn draw_inline_fragment(
        &self,
        scene: &mut impl PaintScene,
        transform: Affine,
        fragment: &crate::text::InlineFragment,
    ) {
        let is_vertical = self.style.writing_mode.is_vertical();
        let axes = if self.style.writing_mode.line_left_is_bottom() {
            Affine::new([0.0, -1.0, 1.0, 0.0, 0.0, 0.0])
        } else if is_vertical {
            Affine::new([0.0, 1.0, -1.0, 0.0, 0.0, 0.0])
        } else {
            Affine::IDENTITY
        };
        let transform = transform * axes.inverse();
        let origin = transform.translation();
        let snap_x = |value: f64| pixels::device_round(value + origin.x) - origin.x;
        let snap_y = |value: f64| pixels::device_round(value + origin.y) - origin.y;
        let rect = axes.transform_rect_bbox(fragment.rect);
        let node = self.context.dom.get_node(fragment.node_id);
        let Some((node, style)) = node
            .filter(|_| fragment.is_boxed)
            .and_then(|node| Some((node, node.primary_styles()?)))
        else {
            let rect = Rect::new(
                snap_x(rect.x0),
                snap_y(rect.y0),
                snap_x(rect.x1),
                snap_y(rect.y1),
            );
            scene.fill(Fill::NonZero, transform, fragment.color, None, &rect);
            return;
        };

        let (border, padding, [has_left, has_top, has_right, has_bottom]) =
            self.inline_fragment_edges(&style, fragment);
        let outer = if is_vertical {
            Rect::new(
                rect.x0 - border.x0 - padding.x0,
                rect.y0,
                rect.x1 + border.x1 + padding.x1,
                rect.y1,
            )
        } else {
            Rect::new(
                rect.x0,
                rect.y0 - border.y0 - padding.y0,
                rect.x1,
                rect.y1 + border.y1 + padding.y1,
            )
        };
        let left = snap_x(outer.x0);
        let top = snap_y(outer.y0);
        let box_size = Size::new(snap_x(outer.x1) - left, snap_y(outer.y1) - top);
        let mut radii = corner_radii(&style, box_size, self.scale);
        if !has_left {
            radii.top_left = Vec2::ZERO;
            radii.bottom_left = Vec2::ZERO;
        }
        if !has_right {
            radii.top_right = Vec2::ZERO;
            radii.bottom_right = Vec2::ZERO;
        }
        if !has_top {
            radii.top_left = Vec2::ZERO;
            radii.top_right = Vec2::ZERO;
        }
        if !has_bottom {
            radii.bottom_left = Vec2::ZERO;
            radii.bottom_right = Vec2::ZERO;
        }
        let mut cx = self.context.element_cx(
            node,
            Layout::new(),
            transform * Affine::translate((left, top)),
            None,
        );
        let outline_width = table_borders::device_width(
            style.get_outline().outline_width.0.to_f64_px() * self.scale,
        );
        cx.frame = CssBox::new(box_size.to_rect(), border, padding, outline_width, radii)
            .on_pixels(pixel_phase(cx.transform));
        cx.draw_outset_box_shadow(scene);
        let outer_clipped = cx.clips_dashed_background();
        if outer_clipped {
            cx.begin_dashed_background(scene);
        }
        cx.draw_background(scene, outer_clipped);
        cx.draw_inset_box_shadow(scene);
        cx.draw_border(scene, outer_clipped);
        if outer_clipped {
            scene.pop_layer();
        }
        cx.draw_outline(scene);
    }

    pub(super) fn draw_inline_layout(&self, scene: &mut impl PaintScene, pos: Point) {
        self.draw_inline_layout_in(scene, pos, None);
    }

    pub(super) fn draw_inline_layout_in(
        &self,
        scene: &mut impl PaintScene,
        pos: Point,
        only: Option<NodeId>,
    ) {
        if self.node.flags.is_inline_root() {
            let text_layout = self.element
                .inline_layout_data
                .as_ref()
                .unwrap_or_else(|| {
                    panic!("Tried to render node marked as inline root that does not have an inline layout: {:?}", self.node);
                });

            let subpixel_offset = text_layout.content_box_subpixel_offset;
            let origin = Point {
                x: pos.x + f64::from(subpixel_offset.x),
                y: pos.y + f64::from(subpixel_offset.y),
            };
            let is_vertical = self.style.writing_mode.is_vertical();
            let transform = self.transform
                * Affine::translate((origin.x * self.scale, origin.y * self.scale))
                * self.inline_axes(is_vertical)
                * Affine::translate((0.0, f64::from(text_layout.block_offset) * self.scale));
            let transform = if is_vertical {
                snap_vertical_baseline(transform, self.transform)
            } else {
                transform
            };

            let (visible_lines, ellipsis) = line_ellipsis(
                &self.style,
                &text_layout.layout,
                self.inline_content_extent(is_vertical),
                pageframe_dom::util::inherited_clamp_line(self.node),
            );

            self.draw_inline_pass(scene, transform, visible_lines, ellipsis, only);
        }
    }

    pub(super) fn inline_content_extent(&self, is_vertical: bool) -> f32 {
        let content = self.node.layout_data().unsnapped.content_box_size();
        let extent = if is_vertical {
            content.height
        } else {
            content.width
        };
        (f64::from(extent) * self.scale).to_f32().unwrap_or(0.0)
    }

    pub(super) fn inline_axes(&self, is_vertical: bool) -> Affine {
        if !is_vertical {
            return Affine::IDENTITY;
        }
        let content = self.node.layout_data().unsnapped.content_box_size();
        if self.style.writing_mode.line_left_is_bottom() {
            return Affine::new([
                0.0,
                -1.0,
                1.0,
                0.0,
                0.0,
                f64::from(content.height) * self.scale,
            ]);
        }
        Affine::new([
            0.0,
            1.0,
            -1.0,
            0.0,
            f64::from(content.width) * self.scale,
            0.0,
        ])
    }

    pub(super) fn draw_text_input_text(&self, scene: &mut impl PaintScene, pos: Point) {
        let Some(input_data) = self.text_input else {
            return;
        };
        let y_offset = self.node.text_input_v_centering_offset(self.scale);
        let subpixel_offset = input_data.content_box_subpixel_offset;
        let pos = Point {
            x: pos.x + f64::from(subpixel_offset.x),
            y: pos.y + f64::from(subpixel_offset.y) + y_offset,
        };

        let scroll_offset = f64::from(input_data.scroll_offset) * self.scale;
        let (scroll_x, scroll_y) = if input_data.is_multiline {
            (0.0, scroll_offset)
        } else {
            (scroll_offset, 0.0)
        };

        let origin = Vec2::new(pos.x * self.scale - scroll_x, pos.y * self.scale - scroll_y);
        let transform = self.transform * Affine::translate(origin);

        self.draw_text_input_placeholder(scene, input_data, transform);
        if self.node.is_focussed() {
            self.draw_text_input_caret(scene, input_data, transform, origin);
        }
        self.draw_input_value(scene, input_data, transform, origin);
    }

    fn draw_text_input_placeholder(
        &self,
        scene: &mut impl PaintScene,
        input_data: &TextInputData,
        transform: Affine,
    ) {
        let Some(placeholder) = input_data.shown_placeholder() else {
            return;
        };
        let Some(layout) = placeholder.editor.try_layout() else {
            return;
        };
        let value_baseline = input_data
            .editor
            .try_layout()
            .filter(|_| !input_data.is_multiline)
            .and_then(|value| value.lines().next())
            .map(|line| line.metrics().baseline);
        let own_baseline = layout.lines().next().map(|line| line.metrics().baseline);
        let baseline_shift = value_baseline
            .zip(own_baseline)
            .map_or(0.0, |(value, own)| f64::from(value - own));
        let mut draw_text_context = self.context.draw_text_context.borrow_mut();
        crate::text::stroke_text(
            scene,
            layout.lines(),
            self.context.dom,
            transform * Affine::translate((0.0, baseline_shift)),
            TextPaintOptions {
                scale: self.scale,
                brush_override: Some(placeholder.style.clone_color().as_srgb_color()),
                ellipsis: None,
                text: None,
                group: None,
                flat_ancestors: false,
                decorate: true,
            },
            self.node.id,
            &mut draw_text_context,
        );
    }

    fn draw_text_input_caret(
        &self,
        scene: &mut impl PaintScene,
        input_data: &TextInputData,
        transform: Affine,
        origin: Vec2,
    ) {
        if let Some(cursor) = input_data.editor.cursor_geometry(0.0)
            && let Some(layout) = input_data.editor.try_layout()
        {
            let centred = !input_data.is_multiline && input_data.editor.raw_text().is_empty();
            let caret = text_field::caret_rect(layout, &cursor, self.scale, origin, centred);
            let color = self.style.get_inherited_text().color;
            let caret_color = match &self.style.get_inherited_ui().caret_color.0 {
                ColorOrAuto::Auto => color,
                ColorOrAuto::Color(caret_color) => caret_color.resolve_to_absolute(&color),
            };

            scene.fill(
                Fill::NonZero,
                transform,
                caret_color.as_srgb_color(),
                None,
                &caret,
            );
        }
    }
}
