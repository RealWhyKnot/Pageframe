use markup5ever::{local_name, ns};
use pageframe_traits::node_id::NodeId;
use style_dom::ElementState;

use crate::node::ElementData;
use crate::{BaseDocument, Node};

const FORM_STATE: ElementState = ElementState::REQUIRED
    .union(ElementState::OPTIONAL_)
    .union(ElementState::READONLY)
    .union(ElementState::READWRITE)
    .union(ElementState::VALID)
    .union(ElementState::INVALID)
    .union(ElementState::PLACEHOLDER_SHOWN);

#[derive(Clone, Copy, PartialEq, Eq)]
enum InputKind {
    Text,
    Number,
    Date,
    Checkbox,
    Radio,
    File,
    Hidden,
    Submit,
    Button,
    Range,
    Color,
}

impl InputKind {
    fn of(element: &ElementData) -> Self {
        let Some(kind) = element.input_type() else {
            return Self::Text;
        };
        match &*kind {
            "number" => Self::Number,
            "date" | "month" | "week" | "time" | "datetime-local" => Self::Date,
            "checkbox" => Self::Checkbox,
            "radio" => Self::Radio,
            "file" => Self::File,
            "hidden" => Self::Hidden,
            "submit" | "image" => Self::Submit,
            "reset" | "button" => Self::Button,
            "range" => Self::Range,
            "color" => Self::Color,
            _ => Self::Text,
        }
    }

    const fn has_placeholder(self) -> bool {
        matches!(self, Self::Text | Self::Number)
    }

    const fn has_readonly(self) -> bool {
        matches!(self, Self::Text | Self::Number | Self::Date)
    }

    const fn has_required(self) -> bool {
        matches!(
            self,
            Self::Text | Self::Number | Self::Date | Self::Checkbox | Self::Radio | Self::File
        )
    }
}

#[derive(Clone, Copy)]
enum Validity {
    Barred,
    Valid,
    Invalid,
}

impl Validity {
    const fn of(invalid: bool) -> Self {
        if invalid { Self::Invalid } else { Self::Valid }
    }
}

struct ControlState {
    read_write: bool,
    required: bool,
    validity: Validity,
}

impl ControlState {
    fn bits(&self) -> ElementState {
        let mut state = if self.read_write {
            ElementState::READWRITE
        } else {
            ElementState::READONLY
        };
        state |= if self.required {
            ElementState::REQUIRED
        } else {
            ElementState::OPTIONAL_
        };
        match self.validity {
            Validity::Barred => {}
            Validity::Valid => state |= ElementState::VALID,
            Validity::Invalid => state |= ElementState::INVALID,
        }
        state
    }
}

pub(crate) fn editability(element: &ElementData) -> ElementState {
    let is_editing_host = element
        .attr(local_name!("contenteditable"))
        .is_some_and(|value| {
            value.is_empty()
                || value.eq_ignore_ascii_case("true")
                || value.eq_ignore_ascii_case("plaintext-only")
        });
    if is_editing_host {
        ElementState::READWRITE
    } else {
        ElementState::READONLY
    }
}

fn placeholder_shown(element: &ElementData, value_is_empty: bool) -> bool {
    value_is_empty
        && element
            .attr(local_name!("placeholder"))
            .is_some_and(|text| text.chars().any(|ch| ch != '\n' && ch != '\r'))
}

fn text_value_is_empty(element: &ElementData, fallback: impl FnOnce() -> bool) -> bool {
    element
        .text_input_data()
        .map_or_else(fallback, |input| input.value().is_empty())
}

fn input_state(element: &ElementData, validity: Validity) -> ElementState {
    let kind = InputKind::of(element);
    let value_is_empty = text_value_is_empty(element, || {
        element.attr(local_name!("value")).is_none_or(str::is_empty)
    });
    let readonly = kind.has_readonly() && element.has_attr(local_name!("readonly"));
    let mut state = ControlState {
        read_write: kind.has_readonly() && !readonly && !element.is_disabled(),
        required: kind.has_required() && element.has_attr(local_name!("required")),
        validity,
    }
    .bits();
    if kind.has_placeholder() && placeholder_shown(element, value_is_empty) {
        state |= ElementState::PLACEHOLDER_SHOWN;
    }
    state
}

fn textarea_state(node: &Node, element: &ElementData, validity: Validity) -> ElementState {
    let value_is_empty = text_value_is_empty(element, || node.text_content().is_empty());
    let mut state = ControlState {
        read_write: !element.is_disabled() && !element.has_attr(local_name!("readonly")),
        required: element.has_attr(local_name!("required")),
        validity,
    }
    .bits();
    if placeholder_shown(element, value_is_empty) {
        state |= ElementState::PLACEHOLDER_SHOWN;
    }
    state
}

fn button_state(validity: Validity) -> ElementState {
    match validity {
        Validity::Barred => ElementState::READONLY,
        Validity::Valid => ElementState::READONLY | ElementState::VALID,
        Validity::Invalid => ElementState::READONLY | ElementState::INVALID,
    }
}

fn progress_state(element: &ElementData) -> ElementState {
    if element.has_attr(local_name!("value")) {
        ElementState::READONLY
    } else {
        ElementState::READONLY | ElementState::INDETERMINATE
    }
}

impl BaseDocument {
    pub fn flush_form_state(&mut self, node_id: NodeId) {
        let Some(node) = self.get_node(node_id) else {
            return;
        };
        let Some(element) = node.element_data() else {
            return;
        };
        let mask = if element.name.local == local_name!("progress") {
            FORM_STATE | ElementState::INDETERMINATE
        } else {
            FORM_STATE
        };
        let derived = self.derived_form_state(node, element);
        let current = element.element_state & mask;
        if current == derived {
            return;
        }
        let changed = current.symmetric_difference(derived);
        let restyle = node.flags.is_in_document() && self.style_depends_on_state(changed);
        self.snapshot_node_and(node_id, changed, |node| {
            if let Some(element) = node.element_data_mut() {
                element.element_state.remove(mask);
                element.element_state.insert(derived);
            }
            if restyle {
                node.mark_ancestors_dirty();
            }
        });
    }

    pub fn set_indeterminate(&mut self, node_id: NodeId, indeterminate: bool) {
        let unchanged = self
            .get_node(node_id)
            .and_then(Node::element_data)
            .is_none_or(|element| {
                !is_input(element)
                    || element.element_state.contains(ElementState::INDETERMINATE) == indeterminate
            });
        if unchanged {
            return;
        }
        self.snapshot_node_and(node_id, ElementState::INDETERMINATE, |node| {
            if let Some(element) = node.element_data_mut() {
                element
                    .element_state
                    .set(ElementState::INDETERMINATE, indeterminate);
            }
            node.mark_ancestors_dirty();
        });
        self.invalidate_paint_epochs_for_node(node_id);
    }

    #[must_use]
    pub fn is_indeterminate(&self, node_id: NodeId) -> bool {
        self.get_node(node_id)
            .and_then(Node::element_data)
            .is_some_and(|element| {
                is_input(element) && element.element_state.contains(ElementState::INDETERMINATE)
            })
    }

    fn derived_form_state(&self, node: &Node, element: &ElementData) -> ElementState {
        if element.name.ns != ns!(html) {
            return editability(element);
        }
        match element.name.local {
            local_name!("input") => input_state(element, self.control_validity(node, element)),
            local_name!("textarea") => {
                textarea_state(node, element, self.control_validity(node, element))
            }
            local_name!("select") => ControlState {
                read_write: false,
                required: element.has_attr(local_name!("required")),
                validity: self.control_validity(node, element),
            }
            .bits(),
            local_name!("button") => button_state(self.control_validity(node, element)),
            local_name!("progress") => progress_state(element),
            _ => editability(element),
        }
    }

    fn control_validity(&self, node: &Node, element: &ElementData) -> Validity {
        if self.control_will_validate(node.id, element) {
            Validity::of(!self.element_validity(node, element).is_empty())
        } else {
            Validity::Barred
        }
    }

    pub(crate) fn select_value_missing(&self, select: NodeId) -> bool {
        let Some(selected) = self.selected_option(select) else {
            return true;
        };
        let node = &self.nodes[select];
        let single = node.attr(local_name!("multiple")).is_none()
            && node
                .attr(local_name!("size"))
                .and_then(|size| size.trim().parse::<u32>().ok())
                .is_none_or(|size| size <= 1);
        single
            && self.select_options(select).first() == Some(&selected)
            && self.option_value(selected).is_empty()
    }
}

fn is_input(element: &ElementData) -> bool {
    element.name.ns == ns!(html) && element.name.local == local_name!("input")
}
