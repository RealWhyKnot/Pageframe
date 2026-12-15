use crate::{ElementData, local_name};
use accesskit::{Live, Node, Role, Toggled};
use style_dom::ElementState;

pub(super) fn apply(element: &ElementData, node: &mut Node) {
    if element.is_disabled() || element.attr(local_name!("aria-disabled")) == Some("true") {
        node.set_disabled();
    }
    if element.element_state.contains(ElementState::MODAL)
        || element.attr(local_name!("aria-modal")) == Some("true")
    {
        node.set_modal();
    }
    if element.attr(local_name!("aria-busy")) == Some("true") {
        node.set_busy();
    }
    if let Some(live) = live_priority(element, node.role()) {
        node.set_live(live);
    }
    if let Some(state) = toggle_state(element, node.role()) {
        node.set_toggled(state);
    }
}

fn live_priority(element: &ElementData, role: Role) -> Option<Live> {
    match element.attr(local_name!("aria-live")) {
        Some("off") => Some(Live::Off),
        Some("polite") => Some(Live::Polite),
        Some("assertive") => Some(Live::Assertive),
        _ => match role {
            Role::Status | Role::Log => Some(Live::Polite),
            Role::Alert => Some(Live::Assertive),
            _ => None,
        },
    }
}

fn toggle_state(element: &ElementData, role: Role) -> Option<Toggled> {
    if let Some(checked) = element.checkbox_input_checked() {
        return Some(
            if element.element_state.contains(ElementState::INDETERMINATE) {
                Toggled::Mixed
            } else {
                checked.into()
            },
        );
    }
    let value = match role {
        Role::Button => element.attr(local_name!("aria-pressed")),
        Role::CheckBox
        | Role::MenuItemCheckBox
        | Role::RadioButton
        | Role::MenuItemRadio
        | Role::Switch => element.attr(local_name!("aria-checked")),
        _ => None,
    };
    match value {
        Some("true") => Some(Toggled::True),
        Some("false") => Some(Toggled::False),
        Some("mixed") if matches!(role, Role::Button | Role::CheckBox | Role::MenuItemCheckBox) => {
            Some(Toggled::Mixed)
        }
        _ => None,
    }
}
