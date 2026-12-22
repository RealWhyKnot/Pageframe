use style::computed_values::text_wrap_mode::T as TextWrapMode;
use stylo_taffy::CopyStyleGetters;
use taffy::tree::{LayoutInput, LayoutOutput};
use taffy::{
    CoreStyle as _, NodeId, Overflow, ResolveOrZero as _, RunMode, ScrollableOverflow, Size,
    compute_leaf_layout,
};

use super::{
    FormControlSizing, LayoutPassState, keeps_overflow_inside, positive_integer_attr,
    resolve_calc_value,
};
use crate::dom_node_id;
use crate::node::Node;
use markup5ever::local_name;

const FALLBACK_ROWS: u32 = 2;
const FALLBACK_COLS: u32 = 20;

struct BarRoom {
    spare_width: f32,
    taken_height: f32,
}

impl BarRoom {
    fn of(node: &Node, scale: f32) -> Self {
        let Some(style) = node.primary_styles() else {
            return Self {
                spare_width: 0.0,
                taken_height: 0.0,
            };
        };
        let shown = node.shown_scrollbars();
        let px = |length| stylo_taffy::layout_unit_px(length, scale);
        let is_auto_x =
            style.clone_overflow_x() == style::values::computed::Overflow::Auto && shown.inline;
        Self {
            spare_width: px(stylo_taffy::gutter::bar_beyond_gutter(&style, shown)),
            taken_height: if is_auto_x {
                px(stylo_taffy::gutter::inline_bar(&style, shown))
            } else {
                0.0
            },
        }
    }
}

impl LayoutPassState<'_> {
    pub(super) fn layout_textarea(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        form_control: Option<&FormControlSizing>,
        font_size: Option<f32>,
        resolved_line_height: Option<f32>,
    ) -> LayoutOutput {
        let node = &self.nodes[dom_node_id(node_id)];
        let Some(element_data) = node.element_data() else {
            return LayoutOutput::HIDDEN;
        };
        let rows = positive_integer_attr(element_data, local_name!("rows"), FALLBACK_ROWS);
        let cols = positive_integer_attr(element_data, local_name!("cols"), FALLBACK_COLS);
        let (text_width, line_height) = match form_control {
            Some(control) => (control.text_width(cols, 0.0), control.line_height),
            None => (
                font_size.unwrap_or(16.0) * 0.6 * cols,
                resolved_line_height.unwrap_or(16.0),
            ),
        };

        let style = node.layout_style();
        let bars = BarRoom::of(node, style.device_scale);
        let mut output = compute_leaf_layout(
            inputs,
            &style,
            resolve_calc_value,
            |_known_size, _available_space| Size {
                width: (text_width + bars.spare_width).max(0.0),
                height: (line_height * rows - bars.taken_height).max(0.0),
            },
        );
        if let Some(control) = form_control {
            let basis = inputs.parent_size.width;
            let first_line = style
                .border()
                .top
                .resolve_or_zero(basis, resolve_calc_value)
                + style
                    .padding()
                    .top
                    .resolve_or_zero(basis, resolve_calc_value)
                + control.baseline;
            output.baselines.first = Some(first_line);
            output.baselines.last = Some(first_line);
        }
        drop(style);
        if inputs.run_mode != RunMode::PerformLayout {
            return keeps_overflow_inside(output);
        }
        output.scrollable_overflow_rect = self.layout_textarea_text(node_id, &inputs, output.size);
        output
    }

    fn layout_textarea_text(
        &mut self,
        node_id: NodeId,
        inputs: &LayoutInput,
        size: Size<f32>,
    ) -> ScrollableOverflow {
        let node = &self.nodes[dom_node_id(node_id)];
        let (is_vertical, wraps) = node.primary_styles().map_or((false, true), |style| {
            (
                style.writing_mode.is_vertical(),
                style.clone_text_wrap_mode() == TextWrapMode::Wrap,
            )
        });
        let style = node.layout_style();
        let basis = inputs.parent_size.width;
        let padding = style.padding().resolve_or_zero(basis, resolve_calc_value);
        let border = style.border().resolve_or_zero(basis, resolve_calc_value);
        let overflow = style.overflow();
        let gutter = if overflow.y == Overflow::Scroll {
            style.scrollbar_width()
        } else {
            0.0
        };
        let scrolls = overflow.x.is_scroll_container() || overflow.y.is_scroll_container();
        let is_rtl = style.direction().is_rtl();
        drop(style);

        let client_width = (size.width - border.left - border.right - gutter).max(0.0);
        let content_width = (client_width - padding.left - padding.right).max(0.0);
        let text = self.layout_text_field(node_id, content_width, wraps);
        let Some(text) = text.filter(|_| scrolls && !is_vertical) else {
            return ScrollableOverflow::ZERO;
        };
        ScrollableOverflow::new(
            taffy::Rect {
                left: if is_rtl {
                    (client_width - padding.right - text.width).min(0.0)
                } else {
                    0.0
                },
                right: if is_rtl {
                    client_width
                } else {
                    padding.left + text.width
                },
                top: 0.0,
                bottom: padding.top + text.height + padding.bottom,
            },
            taffy::Point {
                x: is_rtl,
                y: false,
            },
        )
    }

    pub(super) fn layout_text_field(
        &mut self,
        node_id: NodeId,
        content_width: f32,
        wraps: bool,
    ) -> Option<Size<f32>> {
        let doc = &mut *self.doc;
        let scale = doc.viewport.scale();
        let input = doc.nodes[dom_node_id(node_id)]
            .data
            .downcast_element_mut()?
            .text_input_data_mut()?;
        input.set_width(Some(content_width * scale));
        input.refresh_layout(
            &mut doc
                .font_ctx
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            &mut doc.layout_ctx,
        );
        input.text_extent(wraps)
    }
}
