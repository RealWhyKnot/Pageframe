use taffy::{
    CacheTree as _, CoreStyle as _, Display, LayoutInput, LayoutOutput, RequestedAxis, RunMode,
    Size, SizingMode,
};

use crate::dom_node_id;
use crate::layout::LayoutPassState;
use crate::layout::replaced::is_replaced_element;
use crate::node::NodeData;
use crate::util;

fn at_content_height(inputs: &LayoutInput) -> LayoutInput {
    LayoutInput {
        known_dimensions: Size {
            width: inputs.known_dimensions.width,
            height: None,
        },
        ..*inputs
    }
}

impl LayoutPassState<'_> {
    pub(in crate::layout) fn measure_by_laying_out(
        &mut self,
        node_id: taffy::NodeId,
        inputs: LayoutInput,
    ) -> Option<LayoutOutput> {
        let asks_for_content_height = inputs.run_mode == RunMode::ComputeSize
            && inputs.axis != RequestedAxis::Horizontal
            && inputs.known_dimensions.width.is_some()
            && inputs.known_dimensions.height.is_none();
        if !asks_for_content_height
            || self.size_probe_depth > 0
            || !self.nodes[dom_node_id(node_id)].is_out_of_flow()
            || !self.is_a_plain_block_of_content_height(node_id, &inputs)
        {
            return None;
        }
        let laid_out = LayoutInput {
            run_mode: RunMode::PerformLayout,
            axis: RequestedAxis::Both,
            ..inputs
        };
        let output = self.compute_child_layout_internal(node_id, laid_out, None);
        let measured = LayoutOutput::from_outer_size(output.size);
        self.cache_store(node_id, &laid_out, output);
        Some(measured)
    }

    pub(in crate::layout) fn final_layout_at_its_content_height(
        &mut self,
        node_id: taffy::NodeId,
        inputs: &LayoutInput,
    ) -> Option<LayoutOutput> {
        if inputs.run_mode != RunMode::PerformLayout
            || inputs.known_dimensions.width.is_none()
            || inputs.known_dimensions_are_definite.height
        {
            return None;
        }
        let height = inputs.known_dimensions.height?;
        let content_height = at_content_height(inputs);
        let output = self
            .node_from_id_mut(node_id)
            .try_layout_data_mut()?
            .cache
            .get(&content_height)?;
        let same_layout = output.size.height.to_bits() == height.to_bits()
            && self.is_a_plain_block_of_content_height(node_id, &content_height);
        if !same_layout {
            return None;
        }
        self.cache_store(node_id, inputs, output.clone());
        Some(output)
    }

    fn is_a_plain_block_of_content_height(
        &self,
        node_id: taffy::NodeId,
        inputs: &LayoutInput,
    ) -> bool {
        if inputs.sizing_mode != SizingMode::ContentSize {
            return false;
        }
        #[cfg(feature = "writing-mode")]
        if self.layout_wm.is_vertical() {
            return false;
        }
        let node = &self.nodes[dom_node_id(node_id)];
        let NodeData::Element(element) = &node.data else {
            return false;
        };
        let tag = &element.name.local;
        let has_its_own_layout = matches!(
            tag.as_ref(),
            "textarea" | "progress" | "meter" | "input" | "fieldset" | "legend"
        ) || is_replaced_element(tag)
            || node.flags.is_table_root()
            || node.flags.is_inline_root()
            || node.is_ruby_box()
            || !matches!(node.taffy_display(), Display::Block | Display::FlowRoot);
        if has_its_own_layout {
            return false;
        }
        let reads_inside = node.primary_styles().is_none_or(|style| {
            style.writing_mode.is_vertical()
                || style.is_multicol()
                || util::max_clamped_lines(&style).is_some()
        });
        if reads_inside {
            return false;
        }
        node.layout_style().aspect_ratio().is_none()
            && self
                .apply_size_containment(node_id, *inputs)
                .known_dimensions
                == inputs.known_dimensions
            && self.empty_list_item_line_height(node_id, inputs).is_none()
    }
}
