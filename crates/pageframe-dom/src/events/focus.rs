use markup5ever::local_name;
use pageframe_traits::{
    events::{DomEvent, DomEventData, PageframeFocusEvent},
    node_id::NodeId,
};

use super::dispatch_change;
use crate::BaseDocument;

pub(super) fn pointer_focus_target(doc: &BaseDocument, mut id: NodeId) -> Option<NodeId> {
    loop {
        let node = doc.get_node(id)?;
        if node.is_disabled() {
            return None;
        }
        if doc.has_focus_area(id) {
            return Some(id);
        }
        id = node.parent?;
    }
}

impl BaseDocument {
    fn has_focus_area(&self, id: NodeId) -> bool {
        let Some(node) = self.get_node(id) else {
            return false;
        };
        self.active_modal() == Some(id)
            || node.is_focussable()
            || node
                .attr(local_name!("tabindex"))
                .is_some_and(|value| value.trim().parse::<i32>().is_ok())
    }

    pub fn takes_script_focus(&self, id: NodeId) -> bool {
        let is_editing_host = || {
            self.get_node(id)
                .and_then(|node| node.attr(local_name!("contenteditable")))
                .is_some_and(|value| !value.eq_ignore_ascii_case("false"))
        };
        self.get_node(id)
            .is_some_and(|node| node.flags.is_in_document())
            && (self.has_focus_area(id) || is_editing_host())
            && self.can_retain_focus(id)
    }
}

pub(crate) fn commit_text(
    doc: &mut BaseDocument,
    id: NodeId,
    dispatch_event: &mut dyn FnMut(DomEvent),
) {
    if let Some(value) = doc.take_edited_text(id) {
        dispatch_change(id, value, dispatch_event);
    }
}

pub(crate) fn generate_focus_events(
    doc: &mut BaseDocument,
    update_focus: &mut dyn FnMut(&mut BaseDocument),
    dispatch_event: &mut dyn FnMut(DomEvent),
) {
    // Update focus, tracking which node was focussed before and after
    let old_focus = doc.focused_node_id();
    update_focus(doc);
    let new_focus = doc.focused_node_id();

    if old_focus == new_focus {
        return;
    }

    if let Some(old_focus) = old_focus {
        commit_text(doc, old_focus, dispatch_event);
        dispatch_event(DomEvent::new(
            old_focus,
            DomEventData::Blur(PageframeFocusEvent {
                related_target: new_focus,
            }),
        ));
        dispatch_event(DomEvent::new(
            old_focus,
            DomEventData::FocusOut(PageframeFocusEvent {
                related_target: new_focus,
            }),
        ));
    }

    if let Some(new_focus) = new_focus {
        dispatch_event(DomEvent::new(
            new_focus,
            DomEventData::Focus(PageframeFocusEvent {
                related_target: old_focus,
            }),
        ));
        dispatch_event(DomEvent::new(
            new_focus,
            DomEventData::FocusIn(PageframeFocusEvent {
                related_target: old_focus,
            }),
        ));
    }
}
