use pageframe_traits::node_id::NodeId;
use taffy::{CompactLength, CoreStyle as _, LayoutInput, LayoutOutput, RunMode};

use crate::dom_node_id;
use crate::layout::LayoutPassState;
use crate::node::NodeData;

fn is_auto_or_length(value: CompactLength) -> bool {
    value.is_auto() || value.tag() == CompactLength::LENGTH_TAG
}

impl LayoutPassState<'_> {
    pub(in crate::layout) fn final_layout_at_another_parent_height(
        &mut self,
        node_id: taffy::NodeId,
        inputs: &LayoutInput,
    ) -> Option<LayoutOutput> {
        if inputs.run_mode != RunMode::PerformLayout {
            return None;
        }
        let output = self
            .node_from_id_mut(node_id)
            .try_layout_data_mut()?
            .cache
            .final_layout_at_any_parent_height(inputs)?;
        self.layout_ignores_parent_height(dom_node_id(node_id))
            .then_some(output)
    }

    fn layout_ignores_parent_height(&self, node_id: NodeId) -> bool {
        #[cfg(feature = "writing-mode")]
        if self.layout_wm.is_vertical() {
            return false;
        }
        let node = &self.nodes[node_id];
        let NodeData::Element(element) = &node.data else {
            return false;
        };
        if node.is_out_of_flow()
            || node.flags.is_table_root()
            || node
                .primary_styles()
                .is_none_or(|style| style.writing_mode.is_vertical())
        {
            return false;
        }
        let style = node.layout_style();
        let block_sizes = [
            style.size().height.into_raw(),
            style.min_size().height.into_raw(),
            style.max_size().height.into_raw(),
        ];
        block_sizes.into_iter().all(is_auto_or_length)
            && element.inline_layout_data.as_deref().is_none_or(|inline| {
                inline.layout.inline_boxes().all(|inline_box| {
                    self.inline_box_ignores_parent_height(NodeId::from_u64(inline_box.id))
                })
            })
    }

    fn inline_box_ignores_parent_height(&self, box_id: NodeId) -> bool {
        let Some(node) = self.nodes.get(box_id) else {
            return false;
        };
        let style = node.layout_style();
        let margin = style.margin();
        let padding = style.padding();
        [
            margin.top.into_raw(),
            margin.bottom.into_raw(),
            padding.top.into_raw(),
            padding.bottom.into_raw(),
        ]
        .into_iter()
        .all(is_auto_or_length)
    }
}
