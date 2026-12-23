use crate::events::focus::{commit_text, generate_focus_events};
use crate::text_field::CaretReveal;
use crate::{BaseDocument, node::GeneratedTextInputEvent, util::ACTION_MOD};
use crate::{ScrollBehavior, ScrollLogicalPosition};
use keyboard_types::{Key, Modifiers, NamedKey};
use markup5ever::local_name;
use pageframe_traits::node_id::NodeId;
use pageframe_traits::{
    SmolStr,
    events::{DomEvent, DomEventData, PageframeInputEvent, PageframeKeyEvent},
};
use style::invalidation::element::restyle_hints::RestyleHint;

pub(super) enum KeyboardOrTextInputEvent {
    KeyPress(PageframeKeyEvent),
    AppleStandardKeyBinding(SmolStr),
}

fn is_modifier_key(key: &Key) -> bool {
    matches!(
        key,
        Key::Named(
            NamedKey::Shift
                | NamedKey::Control
                | NamedKey::Alt
                | NamedKey::AltGraph
                | NamedKey::Meta
                | NamedKey::CapsLock
                | NamedKey::NumLock
                | NamedKey::ScrollLock
                | NamedKey::Fn
                | NamedKey::FnLock
                | NamedKey::Symbol
                | NamedKey::SymbolLock
        )
    )
}

fn activatable(doc: &BaseDocument, target: NodeId, space: bool) -> bool {
    if doc.focus_node_id != Some(target) || doc.is_inert(target) {
        return false;
    }
    let Some(el) = doc
        .get_node(target)
        .and_then(crate::node::Node::element_data)
    else {
        return false;
    };
    if el.is_disabled() {
        return false;
    }
    match el.name.local {
        local_name!("button") | local_name!("summary") => true,
        local_name!("a") => !space && el.attr(local_name!("href")).is_some(),
        local_name!("input") => match el.input_type().as_deref() {
            Some("checkbox" | "radio") => space,
            Some("button" | "submit" | "reset" | "file" | "image") => true,
            _ => false,
        },
        _ => false,
    }
}
pub(super) fn is_space(event: &PageframeKeyEvent) -> bool {
    matches!(&event.key, Key::Character(text) if text == " ")
}

fn activation_key(event: &PageframeKeyEvent) -> bool {
    !event.is_composing
        && !event
            .modifiers
            .intersects(Modifiers::CONTROL | Modifiers::META | Modifiers::ALT)
}

pub(super) fn release_space(
    doc: &mut BaseDocument,
    target: NodeId,
    event: &PageframeKeyEvent,
    dispatch: &mut dyn FnMut(DomEvent),
) {
    if is_space(event)
        && doc.space_key_target.take() == Some(target)
        && activation_key(event)
        && activatable(doc, target, true)
    {
        dispatch(DomEvent::new(
            target,
            doc.nodes[target].synthetic_click_event(event.modifiers),
        ));
    }
}

fn handle_control_key(
    doc: &mut BaseDocument,
    target: NodeId,
    event: &PageframeKeyEvent,
    dispatch_event: &mut dyn FnMut(DomEvent),
) -> bool {
    if event.state.is_pressed() && activation_key(event) {
        if event.key == Key::Named(NamedKey::Enter) && activatable(doc, target, false) {
            dispatch_event(DomEvent::new(
                target,
                doc.nodes[target].synthetic_click_event(event.modifiers),
            ));
            return true;
        }
        if is_space(event) && activatable(doc, target, true) {
            if !event.is_auto_repeating {
                doc.space_key_target = Some(target);
            }
            return true;
        }
    }
    if event.key == Key::Named(NamedKey::Tab) {
        let backwards = event.modifiers.contains(Modifiers::SHIFT);
        generate_focus_events(
            doc,
            &mut |doc| {
                let next = if backwards {
                    doc.focus_prev_node()
                } else {
                    doc.focus_next_node()
                };
                if let Some(id) = next {
                    doc.date_edge(id, backwards);
                    doc.scroll_into_view(
                        id,
                        ScrollBehavior::Auto,
                        ScrollLogicalPosition::CenterIfHidden,
                        ScrollLogicalPosition::CenterIfHidden,
                    );
                }
            },
            dispatch_event,
        );
        return true;
    }

    false
}

pub(crate) fn handle_key_or_input_event<F: FnMut(DomEvent)>(
    doc: &mut BaseDocument,
    target: NodeId,
    event: KeyboardOrTextInputEvent,
    mut dispatch_event: F,
) {
    if let KeyboardOrTextInputEvent::KeyPress(event) = &event
        && event.state.is_pressed()
        && !is_modifier_key(&event.key)
        && !event
            .modifiers
            .intersects(Modifiers::CONTROL | Modifiers::META | Modifiers::ALT)
    {
        doc.show_focus_ring();
    }
    if let KeyboardOrTextInputEvent::KeyPress(event) = &event
        && event.state.is_pressed()
        && !event.modifiers.contains(ACTION_MOD)
        && let Some(select) = doc
            .focus_node_id
            .filter(|&id| id == target && doc.is_select(id) && !doc.nodes[id].is_disabled())
    {
        let handled = doc.select_key(select, &event.key, &mut dispatch_event);
        if handled && event.key != Key::Named(NamedKey::Tab) {
            return;
        }
    }
    if let KeyboardOrTextInputEvent::KeyPress(event) = &event
        && event.state.is_pressed()
        && !event.modifiers.contains(ACTION_MOD)
        && let Some(range) = doc.focus_node_id.filter(|&id| {
            id == target
                && doc.nodes[id]
                    .element_data()
                    .is_some_and(|el| el.is_range_input() && !el.is_disabled())
        })
        && doc.range_key(range, &event.key, &mut dispatch_event)
    {
        return;
    }
    if let KeyboardOrTextInputEvent::KeyPress(event) = &event {
        if event.state.is_pressed() && doc.date_key(target, event, &mut dispatch_event) {
            return;
        }
        if doc.number_key(target, event, &mut dispatch_event)
            || doc.radio_key(target, event, &mut dispatch_event)
        {
            return;
        }
        if handle_control_key(doc, target, event, &mut dispatch_event) {
            return;
        }

        if doc.focus_node_id == Some(target) && doc.move_caret_by_page(target, event) {
            return;
        }

        // Handle copy (Ctrl+C/Cmd+C) for text selection when no text input is focused
        if try_copy_document_selection(doc, event) || doc.scroll_by_key(target, event) {
            return;
        }
    }

    if let Some(node_id) = doc.focus_node_id {
        if target != node_id {
            return;
        }

        let node = &mut doc.nodes[node_id];
        let Some(element_data) = node.element_data_mut() else {
            return;
        };
        if element_data.is_disabled() {
            return;
        }

        let read_only = element_data.has_attr(local_name!("readonly"));
        let maxlength = element_data.text_maxlength();
        if let Some(input_data) = element_data.text_input_data_mut() {
            let before = input_data.value_to_remember();
            let mut font_ctx = doc
                .font_ctx
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let generated_event = match event {
                KeyboardOrTextInputEvent::KeyPress(pageframe_key_event) => input_data
                    .apply_keypress_event(
                        &mut font_ctx,
                        &mut doc.layout_ctx,
                        &*doc.shell_provider,
                        pageframe_key_event,
                        read_only,
                        maxlength,
                    ),
                KeyboardOrTextInputEvent::AppleStandardKeyBinding(command) => input_data
                    .apply_apple_standard_keybinding(
                        &mut font_ctx,
                        &mut doc.layout_ctx,
                        &*doc.shell_provider,
                        &command,
                        read_only,
                        maxlength,
                    ),
            };
            drop(font_ctx);

            input_data.sync_password_deletion();
            input_data.remember_edit(generated_event.as_ref(), before);

            if let Some(generated_event) = generated_event {
                doc.apply_generated_text_input_event(node_id, &generated_event, dispatch_event);
            }
        }
    }
}

fn try_copy_document_selection(doc: &BaseDocument, event: &PageframeKeyEvent) -> bool {
    if !event.state.is_pressed()
        || !event.modifiers.contains(ACTION_MOD)
        || !matches!(&event.key, Key::Character(ch) if ch.to_lowercase() == "c")
    {
        return false;
    }

    let has_focused_text_input = doc.focus_node_id.is_some_and(|id| {
        doc.get_node(id)
            .and_then(|node| node.element_data())
            .is_some_and(|el| el.text_input_data().is_some())
    });

    if !has_focused_text_input && let Some(text) = doc.get_selected_text() {
        let _ = doc.shell_provider.set_clipboard_text(text);
        return true;
    }

    false
}

impl BaseDocument {
    pub(crate) fn apply_generated_text_input_event<F: FnMut(DomEvent)>(
        &mut self,
        node_id: NodeId,
        event: &GeneratedTextInputEvent,
        mut dispatch_event: F,
    ) {
        let node = &mut self.nodes[node_id];
        let element_data = node
            .element_data_mut()
            .expect("apply_generated_text_input_event called on a node that is not an element");
        let input_data = element_data
            .text_input_data_mut()
            .expect("apply_generated_text_input_event called on a node that is not a text input");

        match event {
            GeneratedTextInputEvent::Input => {
                let value = input_data.value().to_string();
                if crate::dir_auto::has_auto_direction(element_data) {
                    node.set_restyle_hint(RestyleHint::RESTYLE_SELF);
                }
                self.note_user_edit(node_id);
                self.flush_form_state(node_id);
                self.relayout_text_field(node_id);
                self.reveal_caret(node_id, CaretReveal::Edge);
                dispatch_event(DomEvent::new(
                    node_id,
                    DomEventData::Input(PageframeInputEvent { value }),
                ));
                self.shell_provider.request_redraw();
            }
            GeneratedTextInputEvent::PreEditChange => {
                self.relayout_text_field(node_id);
                self.reveal_caret(node_id, CaretReveal::Edge);
                self.shell_provider.request_redraw();
            }
            GeneratedTextInputEvent::Select => self.shell_provider.request_redraw(),
            GeneratedTextInputEvent::Submit => {
                commit_text(self, node_id, &mut dispatch_event);
                // TODO: Generate submit event that can be handled by script
                implicit_form_submission(self, node_id);
            }
        }
    }
}

/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#field-that-blocks-implicit-submission>
fn implicit_form_submission(doc: &BaseDocument, text_target: NodeId) {
    let Some(form_owner_id) = doc.controls_to_form.get(&text_target) else {
        return;
    };
    if doc
        .controls_to_form
        .iter()
        .filter(|(_control_id, form_id)| *form_id == form_owner_id)
        .filter_map(|(control_id, _)| doc.nodes[*control_id].element_data())
        .filter(|element_data| {
            element_data.input_type().is_some_and(|input_type| {
                matches!(
                    &*input_type,
                    "text"
                        | "search"
                        | "email"
                        | "url"
                        | "tel"
                        | "password"
                        | "date"
                        | "month"
                        | "week"
                        | "time"
                        | "datetime-local"
                        | "number"
                )
            })
        })
        .count()
        > 1
    {
        return;
    }

    doc.submit_form(*form_owner_id, *form_owner_id);
}
