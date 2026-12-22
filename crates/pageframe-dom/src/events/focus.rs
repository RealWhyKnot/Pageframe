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
        if doc.active_modal() == Some(id)
            || node.is_focussable()
            || node
                .attr(local_name!("tabindex"))
                .is_some_and(|value| value.trim().parse::<i32>().is_ok())
        {
            return Some(id);
        }
        id = node.parent?;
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
    let old_focus = doc.get_focussed_node_id();
    update_focus(doc);
    let new_focus = doc.get_focussed_node_id();

    if old_focus == new_focus {
        return;
    }

    if let Some(old_focus) = old_focus {
        commit_text(doc, old_focus, dispatch_event);
        dispatch_event(DomEvent::new(
            old_focus,
            DomEventData::Blur(PageframeFocusEvent),
        ));
        dispatch_event(DomEvent::new(
            old_focus,
            DomEventData::FocusOut(PageframeFocusEvent),
        ));
    }

    if let Some(new_focus) = new_focus {
        dispatch_event(DomEvent::new(
            new_focus,
            DomEventData::Focus(PageframeFocusEvent),
        ));
        dispatch_event(DomEvent::new(
            new_focus,
            DomEventData::FocusIn(PageframeFocusEvent),
        ));
    }
}
