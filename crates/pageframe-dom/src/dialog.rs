use markup5ever::local_name;
use pageframe_traits::events::{DomEvent, DomEventData};
use pageframe_traits::node_id::NodeId;

use crate::BaseDocument;
use crate::qual_name;

impl BaseDocument {
    #[must_use]
    pub fn is_dialog(&self, node_id: NodeId) -> bool {
        self.nodes
            .get(node_id)
            .is_some_and(|node| node.data.is_element_with_tag_name(&local_name!("dialog")))
    }

    #[must_use]
    pub fn is_dialog_open(&self, node_id: NodeId) -> bool {
        self.is_dialog(node_id)
            && self
                .nodes
                .get(node_id)
                .is_some_and(|node| node.attr(local_name!("open")).is_some())
    }

    #[must_use]
    pub fn dialog_return_value(&self, node_id: NodeId) -> Option<&str> {
        self.overlay
            .dialog_return_values
            .get(&node_id)
            .map(String::as_str)
    }

    pub fn set_dialog_return_value(&mut self, node_id: NodeId, value: String) {
        self.overlay.dialog_return_values.insert(node_id, value);
    }

    pub fn show_dialog(&mut self, node_id: NodeId) -> bool {
        if !self.is_dialog(node_id) || self.is_dialog_open(node_id) {
            return false;
        }
        self.set_dialog_open(node_id, true);
        true
    }

    pub fn show_modal_dialog(&mut self, node_id: NodeId) -> bool {
        let connected = self
            .nodes
            .get(node_id)
            .is_some_and(|node| node.flags.is_in_document());
        if !self.is_dialog(node_id) || self.is_dialog_open(node_id) || !connected {
            return false;
        }
        self.set_dialog_open(node_id, true);
        self.set_dialog_modal(node_id, true);
        let target = self
            .autofocus_target(node_id)
            .or_else(|| self.first_focusable_in(node_id))
            .unwrap_or(node_id);
        self.set_focus_to(target);
        true
    }

    pub fn close_dialog(&mut self, node_id: NodeId, return_value: Option<&str>) -> bool {
        if !self.is_dialog_open(node_id) {
            return false;
        }
        let opener = self.modal_openers.get(&node_id).copied();
        let was_modal = self.is_modal(node_id);
        let focus_inside = self
            .focus_node_id
            .is_some_and(|id| self.is_inclusive_ancestor(node_id, id));
        if let Some(value) = return_value {
            self.overlay
                .dialog_return_values
                .insert(node_id, value.to_owned());
        }
        self.set_dialog_open(node_id, false);
        self.remove_from_top_layer(node_id);
        if was_modal || focus_inside {
            let usable = opener.filter(|&id| {
                self.nodes.get(id).is_some_and(|node| {
                    node.flags.is_in_document() && node.is_focussable() && !self.is_inert(id)
                })
            });
            match usable {
                Some(opener) => {
                    self.set_focus_to(opener);
                }
                None if focus_inside => self.clear_focus(),
                None => {}
            }
        }
        self.queue_event(DomEvent::new(node_id, DomEventData::Close));
        true
    }

    pub fn request_close_dialog(&mut self, node_id: NodeId) -> bool {
        if !self.is_dialog_open(node_id) {
            return false;
        }
        self.queue_event(DomEvent::new(node_id, DomEventData::Cancel));
        true
    }

    pub(crate) fn nearest_dialog(&self, start: NodeId) -> Option<NodeId> {
        let mut current = Some(start);
        while let Some(id) = current {
            if self.is_dialog(id) {
                return Some(id);
            }
            current = self.nodes.get(id).and_then(|node| node.parent);
        }
        None
    }

    fn set_dialog_open(&mut self, node_id: NodeId, open: bool) {
        let mut mutator = self.mutate();
        if open {
            mutator.set_attribute(node_id, qual_name!("open"), "");
        } else {
            mutator.clear_attribute(node_id, qual_name!("open"));
        }
        drop(mutator);
        self.shell_provider.request_redraw();
    }

    fn first_focusable_in(&self, root: NodeId) -> Option<NodeId> {
        let mut stack: Vec<NodeId> = self
            .nodes
            .get(root)?
            .children
            .iter()
            .rev()
            .copied()
            .collect();
        while let Some(id) = stack.pop() {
            let node = self.nodes.get(id)?;
            if node.is_focussable() && !node.is_disabled() {
                return Some(id);
            }
            stack.extend(node.children.iter().rev().copied());
        }
        None
    }
}
