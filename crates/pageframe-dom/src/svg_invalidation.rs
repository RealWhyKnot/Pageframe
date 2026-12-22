use crate::document::BaseDocument;
use crate::layout::damage::CONSTRUCT_BOX;
use markup5ever::{local_name, ns};
use pageframe_traits::node_id::NodeId;

impl BaseDocument {
    pub(crate) fn invalidate_inline_svg_root(&mut self, node_id: NodeId) {
        let Some(root_id) = self.outermost_svg_root(node_id) else {
            return;
        };
        let root = &mut self.nodes[root_id];
        root.insert_damage(CONSTRUCT_BOX);
        root.mark_ancestors_dirty();
        self.invalidate_paint_epochs_for_node(root_id);
    }

    pub(crate) fn outermost_svg_root(&self, node_id: NodeId) -> Option<NodeId> {
        let start = &self.nodes[node_id];
        let mut current = if start.is_element() {
            Some(node_id)
        } else {
            start.parent
        };
        let mut root = None;
        while let Some(id) = current {
            let node = &self.nodes[id];
            let Some(element) = node
                .element_data()
                .filter(|element| element.name.ns == ns!(svg))
            else {
                break;
            };
            if element.name.local == local_name!("svg") {
                root = Some(id);
            }
            current = node.parent;
        }
        root
    }
}
