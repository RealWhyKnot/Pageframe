use std::ops::Deref;

use style::properties::ComputedValues;
use stylo_taffy::{StyleFlags, TaffyStyloStyle};
use taffy::tree::{LayoutInput, LayoutOutput};
use taffy::{
    AvailableSpace, BoxGenerationMode, CompactLength, CoreStyle as _, FlexDirection, FlexWrap,
    FlexboxContainerStyle as _, FlexboxItemStyle as _, LayoutPartialTree as _, NodeId,
    RequestedAxis, ResolveOrZero as _, RunMode, SizingMode, compute_flexbox_layout,
};

use super::{LayoutPassState, resolve_calc_value};
use crate::dom_node_id;
use crate::node::Node;

#[derive(Clone, Copy, Debug)]
pub(super) struct MeasuredRow {
    row: crate::NodeId,
    adds_margins: bool,
}

fn shapes_its_share<T: Deref<Target = ComputedValues>>(style: &TaffyStyloStyle<T>) -> bool {
    let is_plain = |length: CompactLength| {
        matches!(
            length.tag(),
            CompactLength::LENGTH_TAG | CompactLength::AUTO_TAG
        )
    };
    let margin = style.margin();
    let padding = style.padding();
    !style.flex_basis().is_auto()
        || !style.min_size().width.is_auto()
        || !style.max_size().width.is_auto()
        || !is_plain(style.size().width.into_raw())
        || !is_plain(margin.left.into_raw())
        || !is_plain(margin.right.into_raw())
        || !is_plain(padding.left.into_raw())
        || !is_plain(padding.right.into_raw())
}

impl LayoutPassState<'_> {
    pub(super) fn lay_out_flex_container(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
    ) -> LayoutOutput {
        let limits_heights = self.limit_flex_item_widths(node_id, &inputs);
        let fitted = if self.sizes_its_row_by_content(node_id, &inputs) {
            if !limits_heights && !self.has_items_shaping_their_share(node_id) {
                let output = compute_flexbox_layout(self, node_id, inputs);
                let fits = match inputs.available_space.width {
                    AvailableSpace::Definite(available) => output.size.width <= available,
                    AvailableSpace::MinContent | AvailableSpace::MaxContent => true,
                };
                if fits {
                    return output;
                }
            }
            self.fit_flex_row(node_id, inputs)
        } else {
            inputs
        };
        if limits_heights {
            self.limit_flex_item_heights(node_id, &fitted);
        }
        compute_flexbox_layout(self, node_id, fitted)
    }

    fn fit_flex_row(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutInput {
        let width = match inputs.available_space.width {
            AvailableSpace::Definite(available) => {
                let max_content = self.flex_row_width(node_id, inputs, AvailableSpace::MaxContent);
                if max_content <= available {
                    max_content
                } else {
                    self.flex_row_width(node_id, inputs, AvailableSpace::MinContent)
                        .max(available)
                        .min(max_content)
                }
            }
            space => self.flex_row_width(node_id, inputs, space),
        };
        let mut fitted = inputs;
        fitted.known_dimensions.width = Some(width);
        fitted.known_dimensions_are_definite.width = true;
        fitted
    }

    #[inline]
    pub(super) fn mark_measured_row_item<T: Deref<Target = ComputedValues>>(
        &self,
        node: &Node,
        style: &mut TaffyStyloStyle<T>,
    ) {
        if let Some(measured) = self.measured_row
            && node.layout_parent.get() == Some(measured.row)
        {
            style.flags.insert(StyleFlags::SIZES_PARENT_ROW);
            style
                .flags
                .set(StyleFlags::MARGINS_ADDED_BY_ROW, measured.adds_margins);
        }
    }

    fn sizes_its_row_by_content(&self, node_id: NodeId, inputs: &LayoutInput) -> bool {
        if inputs.known_dimensions.width.is_some()
            || inputs.run_mode == RunMode::PerformHiddenLayout
        {
            return false;
        }
        let style = self.nodes[dom_node_id(node_id)].layout_style();
        matches!(
            style.flex_direction(),
            FlexDirection::Row | FlexDirection::RowReverse
        ) && !matches!(
            style.flex_wrap(),
            FlexWrap::Balance | FlexWrap::BalanceReverse
        )
    }

    fn has_items_shaping_their_share(&self, node_id: NodeId) -> bool {
        let row = dom_node_id(node_id);
        let mut index = 0;
        while let Some(child) = self.child_at(row, index) {
            index += 1;
            let node = &self.nodes[child];
            if node.is_out_of_flow() {
                continue;
            }
            let style = self.child_layout_style(node);
            if style.box_generation_mode() != BoxGenerationMode::None && shapes_its_share(&style) {
                return true;
            }
        }
        false
    }

    fn row_has_its_items_width(&self, node_id: NodeId, inputs: &LayoutInput) -> bool {
        let style = self.get_core_container_style(node_id);
        (inputs.sizing_mode == SizingMode::ContentSize || style.size().width.is_auto())
            && style.min_size().width.is_auto()
            && style.max_size().width.is_auto()
            && style.aspect_ratio().is_none()
    }

    fn row_item_margins(&self, row: crate::NodeId) -> f32 {
        let mut margins = 0.0;
        let mut index = 0;
        while let Some(child) = self.child_at(row, index) {
            index += 1;
            let node = &self.nodes[child];
            if node.is_out_of_flow() {
                continue;
            }
            let style = self.child_layout_style(node);
            if style.box_generation_mode() != BoxGenerationMode::None {
                margins += style
                    .margin()
                    .resolve_or_zero(None, resolve_calc_value)
                    .horizontal_axis_sum();
            }
        }
        margins
    }

    fn flex_row_width(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        space: AvailableSpace,
    ) -> f32 {
        let mut measure = inputs;
        measure.run_mode = RunMode::ComputeSize;
        measure.axis = RequestedAxis::Horizontal;
        measure.available_space.width = space;
        let row = dom_node_id(node_id);
        let breaks_between_items = space == AvailableSpace::MinContent
            && self.nodes[row].layout_style().flex_wrap() != FlexWrap::NoWrap;
        if breaks_between_items {
            return compute_flexbox_layout(self, node_id, measure).size.width;
        }
        let adds_margins = self.row_has_its_items_width(node_id, &inputs);
        let margins = if adds_margins {
            self.row_item_margins(row)
        } else {
            0.0
        };
        let previous = self.measured_row.replace(MeasuredRow { row, adds_margins });
        let width = compute_flexbox_layout(self, node_id, measure).size.width;
        self.measured_row = previous;
        width + margins
    }
}
