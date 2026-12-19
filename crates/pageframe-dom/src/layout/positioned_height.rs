use taffy::{
    AlignItemsKeyword, BlockItemStyle as _, CoreStyle as _, Display, FlexWrap,
    FlexboxContainerStyle as _, LayoutInput, RunMode,
};

use super::LayoutPassState;
use crate::dom_node_id;

impl LayoutPassState<'_> {
    pub(super) fn with_content_height_left_indefinite(
        &self,
        node_id: taffy::NodeId,
        mut inputs: LayoutInput,
    ) -> LayoutInput {
        let claims_a_definite_height = inputs.run_mode == RunMode::PerformLayout
            && inputs.known_dimensions.height.is_some()
            && inputs.known_dimensions_are_definite.height;
        if claims_a_definite_height && self.positioned_height_comes_from_content(node_id) {
            inputs.known_dimensions_are_definite.height = false;
        }
        inputs
    }

    fn positioned_height_comes_from_content(&self, node_id: taffy::NodeId) -> bool {
        let node = &self.nodes[dom_node_id(node_id)];
        if !node.is_out_of_flow() {
            return false;
        }
        let style = self.child_layout_style(node);
        let wraps_at_its_height =
            node.taffy_display() == Display::Flex && style.flex_wrap() != FlexWrap::NoWrap;
        if wraps_at_its_height || style.aspect_ratio().is_some() {
            return false;
        }
        let height = style.size().height;
        if !height.is_auto() {
            return height.is_sizing_keyword() && !height.is_stretch();
        }
        let inset = style.inset();
        let fills_its_insets = !inset.top.is_auto()
            && !inset.bottom.is_auto()
            && style.align_self().is_none_or(|align| {
                matches!(
                    align.keyword,
                    AlignItemsKeyword::Normal | AlignItemsKeyword::Stretch
                )
            });
        !fills_its_insets
    }
}
