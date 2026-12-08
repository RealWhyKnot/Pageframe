use pageframe_traits::node_id::NodeId;
use style_dom::ElementState;

use crate::BaseDocument;

#[derive(Default)]
pub(crate) struct UrlTarget {
    fragment: String,
    node_id: Option<NodeId>,
}

impl UrlTarget {
    pub(crate) fn from_fragment(fragment: Option<&str>) -> Self {
        Self {
            fragment: decode(fragment.unwrap_or_default()),
            node_id: None,
        }
    }

    pub(crate) fn is_active(&self) -> bool {
        !self.fragment.is_empty()
    }
}

fn decode(fragment: &str) -> String {
    percent_encoding::percent_decode_str(fragment)
        .decode_utf8_lossy()
        .into_owned()
}

impl BaseDocument {
    pub(crate) fn set_target_fragment(&mut self, fragment: &str) {
        self.url_target.fragment = decode(fragment);
        self.refresh_url_target();
    }

    pub(crate) fn refresh_url_target(&mut self) {
        let next = if self.url_target.is_active() {
            self.get_fragment_target(&self.url_target.fragment)
                .filter(|&id| self.nodes[id].flags.is_in_document())
        } else {
            None
        };
        let previous = self.url_target.node_id;
        if previous == next {
            return;
        }
        self.url_target.node_id = next;
        if let Some(id) = previous.filter(|&id| self.get_node(id).is_some()) {
            self.set_url_target_state(id, false);
        }
        if let Some(id) = next {
            self.set_url_target_state(id, true);
        }
    }

    fn set_url_target_state(&mut self, node_id: NodeId, targeted: bool) {
        let in_document = self.nodes[node_id].flags.is_in_document();
        let apply = |node: &mut crate::Node| {
            if let Some(element) = node.element_data_mut() {
                element.element_state.set(ElementState::URLTARGET, targeted);
            }
            node.mark_ancestors_dirty();
        };
        if in_document {
            self.snapshot_node_and(node_id, ElementState::URLTARGET, apply);
        } else {
            apply(&mut self.nodes[node_id]);
        }
    }
}
