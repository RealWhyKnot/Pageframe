use markup5ever::local_name;
use style::properties::ComputedValues;
use stylo_taffy::gutter::ShownScrollbars;
use taffy::tree::{LayoutInput, LayoutOutput};
use taffy::{CoreStyle as _, NodeId, ResolveOrZero as _, RunMode};

use super::{LayoutPassState, resolve_calc_value};
use crate::dom_node_id;
use crate::node::Node;

const OVERFLOW_TOLERANCE: f32 = 0.5;
const EXTRA_PASSES: usize = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettlePass {
    Initial,
    Frozen,
}

pub(crate) fn auto_scrollbars(node: &Node, style: &ComputedValues) -> ShownScrollbars {
    let auto = stylo_taffy::gutter::auto_scrollbars(style);
    if !auto.block && !auto.inline {
        return auto;
    }
    let is_control = node.element_data().is_some_and(|element| {
        matches!(
            element.name.local,
            local_name!("textarea") | local_name!("select") | local_name!("input")
        )
    });
    if is_control {
        ShownScrollbars::default()
    } else {
        auto
    }
}

impl LayoutPassState<'_> {
    #[inline]
    pub(super) fn with_settled_scrollbars(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        output: LayoutOutput,
    ) -> LayoutOutput {
        if inputs.run_mode != RunMode::PerformLayout
            || !self.nodes[dom_node_id(node_id)].may_show_scrollbar()
        {
            return output;
        }
        self.settle_scrollbars(node_id, inputs, output)
    }

    #[cold]
    #[inline(never)]
    fn settle_scrollbars(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        output: LayoutOutput,
    ) -> LayoutOutput {
        let Some(needed) = self.overflowing_axes(node_id, &inputs, &output, SettlePass::Initial)
        else {
            return output;
        };
        if needed == self.nodes[dom_node_id(node_id)].shown_scrollbars() {
            return output;
        }
        let mut shown = needed;
        let mut output = self.lay_out_with_scrollbars(node_id, inputs, shown);
        for _ in 0..EXTRA_PASSES {
            let Some(needed) = self.overflowing_axes(node_id, &inputs, &output, SettlePass::Frozen)
            else {
                break;
            };
            let grown = ShownScrollbars {
                block: shown.block || needed.block,
                inline: shown.inline || needed.inline,
                custom: shown.custom,
            };
            if grown == shown {
                break;
            }
            shown = grown;
            output = self.lay_out_with_scrollbars(node_id, inputs, shown);
        }
        output
    }

    fn lay_out_with_scrollbars(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        shown: ShownScrollbars,
    ) -> LayoutOutput {
        let node = &mut self.nodes[dom_node_id(node_id)];
        node.set_shown_scrollbars(shown);
        if let Some(layout_data) = node.try_layout_data_mut() {
            layout_data.cache.clear();
        }
        self.lay_out_child(node_id, inputs, None)
    }

    fn overflowing_axes(
        &self,
        node_id: NodeId,
        inputs: &LayoutInput,
        output: &LayoutOutput,
        pass: SettlePass,
    ) -> Option<ShownScrollbars> {
        let node = &self.nodes[dom_node_id(node_id)];
        let style = node.layout_style();
        let used = style.overflow();
        let has_no_box = output.size.width <= 0.0 && output.size.height <= 0.0;
        if has_no_box || (!used.x.is_scroll_container() && !used.y.is_scroll_container()) {
            return None;
        }
        let computed = node.primary_styles()?;
        let auto = auto_scrollbars(node, &computed);
        let shown = node.shown_scrollbars();
        let border = style
            .border()
            .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
        let gutter = stylo_taffy::layout_unit_px(
            stylo_taffy::gutter::total(&computed, shown),
            style.device_scale,
        );
        let bar = stylo_taffy::layout_unit_px(
            stylo_taffy::gutter::inline_bar(&computed, shown),
            style.device_scale,
        );
        let end_gutter = if stylo_taffy::gutter::both_edges(&computed) {
            gutter / 2.0
        } else {
            gutter
        };
        let overflow = output.scrollable_overflow_rect;
        let reversed = overflow.is_reversed();
        let block_extent = if reversed.y {
            -overflow.top()
        } else {
            overflow.bottom() + bar - output.size.height + border.top + border.bottom
        };
        let inline_extent = if reversed.x {
            -overflow.left()
        } else {
            overflow.right() + end_gutter - output.size.width + border.left + border.right
        };
        let block = auto.block && used.y.is_scroll_container() && block_extent > OVERFLOW_TOLERANCE;
        let inline =
            auto.inline && used.x.is_scroll_container() && inline_extent > OVERFLOW_TOLERANCE;
        let unshown = stylo_taffy::layout_unit_px(
            stylo_taffy::gutter::total(&computed, shown.hidden()),
            style.device_scale,
        );
        let fits_without_bars = block_extent - bar <= OVERFLOW_TOLERANCE
            && inline_extent - (gutter - unshown) <= OVERFLOW_TOLERANCE;
        if pass == SettlePass::Initial && auto.block && auto.inline && fits_without_bars {
            return Some(shown.hidden());
        }
        Some(ShownScrollbars {
            block,
            inline,
            custom: shown.custom,
        })
    }
}
