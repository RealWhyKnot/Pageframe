mod driver;
#[cfg(feature = "file-input")]
mod files;
mod focus;
mod ime;
mod keyboard;
mod pointer;

use crate::util::Point;
pub use driver::{EventDriver, EventHandler, NoopEventHandler};
use focus::generate_focus_events;
pub(crate) use ime::handle_ime_event;
use keyboard::{KeyboardOrTextInputEvent, handle_key_or_input_event};
use keyboard_types::{Key, NamedKey};
use pageframe_traits::events::{
    DomEvent, DomEventData, PageframeInputEvent, PageframeKeyEvent, PointerCoords, ToggleState,
    UiEvent,
};
use pageframe_traits::node_id::NodeId;
pub(crate) use pointer::DragMode;
use pointer::{handle_click, handle_pointerdown, handle_pointermove, handle_pointerup};

use crate::{BaseDocument, events::pointer::handle_wheel};

pub(crate) fn dispatch_input(
    target: NodeId,
    value: String,
    dispatch_event: &mut dyn FnMut(DomEvent),
) {
    dispatch_event(DomEvent::new(
        target,
        DomEventData::Input(PageframeInputEvent { value }),
    ));
}

pub(crate) fn dispatch_change(
    target: NodeId,
    value: String,
    dispatch_event: &mut dyn FnMut(DomEvent),
) {
    dispatch_event(DomEvent::new(
        target,
        DomEventData::Change(PageframeInputEvent { value }),
    ));
}

pub(crate) fn dispatch_input_and_change(
    target: NodeId,
    value: String,
    dispatch_event: &mut dyn FnMut(DomEvent),
) {
    dispatch_input(target, value.clone(), dispatch_event);
    dispatch_change(target, value, dispatch_event);
}

pub(crate) fn focus_node(
    doc: &mut BaseDocument,
    target: NodeId,
    dispatch_event: &mut dyn FnMut(DomEvent),
) {
    generate_focus_events(
        doc,
        &mut |doc| {
            doc.set_focus_from_pointer(target);
        },
        dispatch_event,
    );
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "CSS pixel scroll offsets fit in f32"
)]
fn f64_to_f32(value: f64) -> f32 {
    value as f32
}

fn adjust_coords_for_subdocument(
    coords: &mut PointerCoords,
    offset: Point<f32>,
    viewport_scroll: Point<f64>,
) {
    coords.page_x -= offset.x - f64_to_f32(viewport_scroll.x);
    coords.page_y -= offset.y - f64_to_f32(viewport_scroll.y);
    coords.client_x -= offset.x;
    coords.client_y -= offset.y;
}

fn map_dom_event_to_ui_event(
    event: &mut DomEvent,
    node_offset: Point<f32>,
    viewport_scroll: Point<f64>,
) -> Option<UiEvent> {
    // TODO: eliminate clone
    match event.data.clone() {
        DomEventData::PointerMove(mut event) => {
            adjust_coords_for_subdocument(&mut event.coords, node_offset, viewport_scroll);
            Some(UiEvent::PointerMove(event))
        }
        DomEventData::PointerDown(mut event) => {
            adjust_coords_for_subdocument(&mut event.coords, node_offset, viewport_scroll);
            Some(UiEvent::PointerDown(event))
        }
        DomEventData::PointerUp(mut event) => {
            adjust_coords_for_subdocument(&mut event.coords, node_offset, viewport_scroll);
            Some(UiEvent::PointerUp(event))
        }
        DomEventData::PointerCancel(mut event) => {
            adjust_coords_for_subdocument(&mut event.coords, node_offset, viewport_scroll);
            Some(UiEvent::PointerCancel(event))
        }

        // The sub-document receives no further move events once the pointer
        // has left it, so the leave must be forwarded for it to end its hover
        DomEventData::PointerLeave(mut event) => {
            adjust_coords_for_subdocument(&mut event.coords, node_offset, viewport_scroll);
            Some(UiEvent::PointerLeave(event))
        }

        DomEventData::KeyDown(data) => Some(UiEvent::KeyDown(data)),
        DomEventData::KeyUp(data) => Some(UiEvent::KeyUp(data)),
        DomEventData::Ime(data) => Some(UiEvent::Ime(data)),
        DomEventData::AppleStandardKeybinding(data) => Some(UiEvent::AppleStandardKeybinding(data)),
        DomEventData::Wheel(data) => Some(UiEvent::Wheel(data)),

        // Enter/over/out, mouse, and touch events are recreated by the sub-document's
        // event driver from pointer events; the remaining DOM events have no UiEvent form.
        DomEventData::PointerEnter(_)
        | DomEventData::PointerOver(_)
        | DomEventData::PointerOut(_)
        | DomEventData::MouseMove(_)
        | DomEventData::MouseDown(_)
        | DomEventData::MouseUp(_)
        | DomEventData::MouseEnter(_)
        | DomEventData::MouseLeave(_)
        | DomEventData::MouseOver(_)
        | DomEventData::MouseOut(_)
        | DomEventData::TouchStart(_)
        | DomEventData::TouchMove(_)
        | DomEventData::TouchEnd(_)
        | DomEventData::TouchCancel(_)
        | DomEventData::KeyPress(_)
        | DomEventData::Click(_)
        | DomEventData::ContextMenu(_)
        | DomEventData::DoubleClick(_)
        | DomEventData::Input(_)
        | DomEventData::Change(_)
        | DomEventData::Scroll(_)
        | DomEventData::Focus(_)
        | DomEventData::Blur(_)
        | DomEventData::FocusIn(_)
        | DomEventData::FocusOut(_)
        | DomEventData::BeforeToggle(_)
        | DomEventData::Toggle(_)
        | DomEventData::Cancel
        | DomEventData::Close
        | DomEventData::DragEnter(_)
        | DomEventData::DragOver(_)
        | DomEventData::DragLeave(_)
        | DomEventData::Drop(_) => None,
    }
}

fn forward_event_to_embedded<F: FnMut(DomEvent)>(
    doc: &mut BaseDocument,
    target_node_id: NodeId,
    event: &mut DomEvent,
    pos: Point<f32>,
    dispatch_event: &mut F,
) -> bool {
    let set_focus = matches!(
        &event.data,
        DomEventData::PointerDown(_) | DomEventData::PointerUp(_)
    );
    let node = &mut doc.nodes[target_node_id];

    if let Some(sub_doc) = node.subdoc_mut() {
        let viewport_scroll = sub_doc.inner().viewport_scroll();
        if let Some(ui_event) = map_dom_event_to_ui_event(event, pos, viewport_scroll) {
            sub_doc.handle_ui_event(ui_event);
        }
        if set_focus {
            focus_node(doc, target_node_id, dispatch_event);
        }
        return true;
    }

    #[cfg(feature = "custom-widget")]
    if let Some(widget_data) = node
        .element_data_mut()
        .and_then(|el| el.custom_widget_data_mut())
    {
        let viewport_scroll = Point { x: 0.0, y: 0.0 };
        if let Some(ui_event) = map_dom_event_to_ui_event(event, pos, viewport_scroll) {
            widget_data.widget.handle_event(&ui_event);
        }
        if set_focus {
            focus_node(doc, target_node_id, dispatch_event);
        }
        return true;
    }

    false
}

fn is_escape(event: &PageframeKeyEvent) -> bool {
    event.state.is_pressed() && matches!(event.key, Key::Named(NamedKey::Escape))
}

fn may_move_caret(data: &DomEventData) -> bool {
    match data {
        DomEventData::KeyDown(_)
        | DomEventData::AppleStandardKeybinding(_)
        | DomEventData::Ime(_)
        | DomEventData::Click(_) => true,
        DomEventData::PointerDown(event) | DomEventData::PointerMove(event) => {
            !event.buttons.is_empty()
        }
        _ => false,
    }
}

fn run_overlay_default(doc: &mut BaseDocument, target: NodeId, data: &DomEventData) -> bool {
    match data {
        DomEventData::KeyDown(event) => is_escape(event) && doc.handle_escape(),
        DomEventData::BeforeToggle(toggle) if toggle.new_state == ToggleState::Open => {
            doc.finish_popover_request(target);
            true
        }
        DomEventData::Cancel => {
            doc.close_dialog(target, None);
            true
        }
        _ => false,
    }
}

pub(crate) fn handle_dom_event<F: FnMut(DomEvent)>(
    doc: &mut BaseDocument,
    event: &mut DomEvent,
    mut dispatch_event: F,
) {
    let target_node_id = event.target;
    let Some(node) = doc.get_node(target_node_id) else {
        return;
    };
    let pos = node.absolute_position(0.0, 0.0);

    let may_move_text_input_caret = may_move_caret(&event.data);

    if forward_event_to_embedded(doc, target_node_id, event, pos, &mut dispatch_event)
        || run_overlay_default(doc, target_node_id, &event.data)
    {
        return;
    }

    match &event.data {
        DomEventData::PointerMove(event) => {
            let changed = handle_pointermove(doc, target_node_id, event, dispatch_event);
            if changed {
                doc.shell_provider.request_redraw();
            }
        }
        DomEventData::PointerDown(event) => {
            handle_pointerdown(
                doc,
                target_node_id,
                event.page_x(),
                event.page_y(),
                event.button,
                event.mods,
                &mut dispatch_event,
            );
        }
        DomEventData::PointerUp(event) => {
            handle_pointerup(doc, target_node_id, event, dispatch_event);
        }
        DomEventData::Click(event) => {
            handle_click(doc, target_node_id, event, &mut dispatch_event);
        }
        DomEventData::KeyUp(event) => {
            keyboard::release_space(doc, target_node_id, event, &mut dispatch_event);
        }
        DomEventData::KeyDown(event) => {
            handle_key_or_input_event(
                doc,
                target_node_id,
                KeyboardOrTextInputEvent::KeyPress(event.clone()),
                dispatch_event,
            );
        }
        DomEventData::AppleStandardKeybinding(event) => {
            handle_key_or_input_event(
                doc,
                target_node_id,
                KeyboardOrTextInputEvent::AppleStandardKeyBinding(event.clone()),
                dispatch_event,
            );
        }
        DomEventData::Ime(event) => {
            handle_ime_event(doc, event.clone(), dispatch_event);
        }
        DomEventData::Wheel(event) => {
            handle_wheel(doc, target_node_id, event, dispatch_event);
        }
        DomEventData::MouseMove(_)
        | DomEventData::MouseDown(_)
        | DomEventData::MouseUp(_)
        | DomEventData::PointerCancel(_)
        | DomEventData::KeyPress(_)
        | DomEventData::Input(_)
        | DomEventData::Change(_)
        | DomEventData::ContextMenu(_)
        | DomEventData::DoubleClick(_)
        | DomEventData::PointerEnter(_)
        | DomEventData::PointerLeave(_)
        | DomEventData::PointerOver(_)
        | DomEventData::PointerOut(_)
        | DomEventData::MouseEnter(_)
        | DomEventData::MouseLeave(_)
        | DomEventData::MouseOver(_)
        | DomEventData::MouseOut(_)
        | DomEventData::TouchStart(_)
        | DomEventData::TouchMove(_)
        | DomEventData::TouchEnd(_)
        | DomEventData::TouchCancel(_)
        | DomEventData::Scroll(_)
        | DomEventData::Focus(_)
        | DomEventData::Blur(_)
        | DomEventData::FocusIn(_)
        | DomEventData::FocusOut(_)
        | DomEventData::BeforeToggle(_)
        | DomEventData::Toggle(_)
        | DomEventData::Cancel
        | DomEventData::Close
        | DomEventData::DragEnter(_)
        | DomEventData::DragOver(_)
        | DomEventData::DragLeave(_)
        | DomEventData::Drop(_) => {}
    }

    // Keep the focused text input scrolled so that its caret stays visible. Keyboard/IME events
    // target the focused input, and pointer events that hit a text input focus it, so the
    // focused node is the input whose caret may have moved.
    if may_move_text_input_caret && let Some(focus_id) = doc.focus_node_id {
        doc.clamp_text_input_scroll(focus_id);
    }
}
