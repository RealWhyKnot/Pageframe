use taffy::tree::{LayoutInput, LayoutOutput};
use taffy::{
    AvailableSpace, FlexDirection, FlexWrap, FlexboxContainerStyle as _, NodeId, SizingMode,
    compute_flexbox_layout,
};

use super::LayoutPassState;
use super::replaced::is_replaced_element;
use crate::dom_node_id;

#[derive(Clone, Copy, Debug)]
pub(super) struct RunningFlex {
    container: crate::NodeId,
    has_width: bool,
    height_is_definite: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct RowItemMinimum {
    pub(super) row_has_width: bool,
}

impl LayoutPassState<'_> {
    pub(super) fn run_flex(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        let running = RunningFlex {
            container: dom_node_id(node_id),
            has_width: inputs.known_dimensions.width.is_some(),
            height_is_definite: inputs.known_dimensions.height.is_some()
                && inputs.known_dimensions_are_definite.height,
        };
        let kept = self.unkept_row_items.len();
        let previous = self.running_flex.replace(running);
        let output = compute_flexbox_layout(self, node_id, inputs);
        self.running_flex = previous;
        if self.unkept_row_items.len() > kept {
            self.forget_row_item_measures(kept);
        }
        output
    }

    #[cold]
    #[inline(never)]
    fn forget_row_item_measures(&mut self, kept: usize) {
        while self.unkept_row_items.len() > kept
            && let Some(item) = self.unkept_row_items.pop()
        {
            if let Some(layout_data) = self.nodes[item].try_layout_data_mut() {
                layout_data.cache.forget_measures();
            }
        }
    }

    fn row_of(&self, item: crate::NodeId) -> Option<(RunningFlex, bool)> {
        let running = self.running_flex?;
        if self.nodes[item].layout_parent.get() != Some(running.container) {
            return None;
        }
        let style = self.nodes[running.container].layout_style();
        matches!(
            style.flex_direction(),
            FlexDirection::Row | FlexDirection::RowReverse
        )
        .then(|| (running, style.flex_wrap() != FlexWrap::NoWrap))
    }

    fn width_follows_height(&self, item: crate::NodeId) -> bool {
        let node = &self.nodes[item];
        node.element_data()
            .is_some_and(|element| is_replaced_element(&element.name.local))
            || (node.may_shape_its_block_box()
                && node.primary_styles().is_some_and(|style| {
                    stylo_taffy::convert::aspect_ratio(style.get_position().aspect_ratio).is_some()
                }))
    }

    #[inline]
    pub(super) fn with_natural_height_of_row_item(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
    ) -> LayoutInput {
        if inputs.known_dimensions.width.is_some() || inputs.known_dimensions.height.is_none() {
            return inputs;
        }
        self.without_indefinite_row_height(node_id, inputs)
    }

    #[cold]
    #[inline(never)]
    fn without_indefinite_row_height(
        &mut self,
        node_id: NodeId,
        mut inputs: LayoutInput,
    ) -> LayoutInput {
        let item = dom_node_id(node_id);
        if !self.width_follows_height(item) {
            return inputs;
        }
        let Some((running, wraps)) = self.row_of(item) else {
            return inputs;
        };
        self.unkept_row_items.push(item);
        if !running.height_is_definite || wraps {
            inputs.known_dimensions.height = None;
        }
        inputs
    }

    pub(super) fn row_item_minimum(
        &mut self,
        item: crate::NodeId,
        inputs: &LayoutInput,
    ) -> Option<RowItemMinimum> {
        if inputs.sizing_mode != SizingMode::ContentSize
            || inputs.available_space.width != AvailableSpace::MinContent
        {
            return None;
        }
        let (running, _) = self.row_of(item)?;
        self.unkept_row_items.push(item);
        Some(RowItemMinimum {
            row_has_width: running.has_width,
        })
    }
}
