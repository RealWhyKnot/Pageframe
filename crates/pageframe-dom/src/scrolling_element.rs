use pageframe_traits::node_id::NodeId;
use style::context::QuirksMode;
use stylo_taffy::CopyStyleGetters as _;

use crate::{BaseDocument, Node};

fn overflow_is_scrollable(node: &Node) -> bool {
    node.primary_styles().is_some_and(|styles| {
        !styles.clone_display().is_none()
            && (styles.clone_overflow_x().is_scrollable()
                || styles.clone_overflow_y().is_scrollable())
    })
}

impl BaseDocument {
    #[must_use]
    pub fn scrolling_element_id(&self) -> Option<NodeId> {
        let root = self.try_root_element()?;
        if self.quirks_mode() != QuirksMode::Quirks {
            return Some(root.id);
        }
        let body = self
            .find_body_node()
            .filter(|body| body.parent == Some(root.id))?;
        let potentially_scrollable = overflow_is_scrollable(root) && overflow_is_scrollable(body);
        (!potentially_scrollable).then_some(body.id)
    }
}
