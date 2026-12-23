use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use bitflags::bitflags;
use markup5ever::{local_name, ns};
use pageframe_traits::node_id::NodeId;
use style_dom::ElementState;

use crate::node::ElementData;
use crate::traversal::{AncestorTraverser, TreeTraverser};
use crate::{BaseDocument, Node};

bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct ValidityFlags: u16 {
        const VALUE_MISSING = 1 << 0;
        const TYPE_MISMATCH = 1 << 1;
        const PATTERN_MISMATCH = 1 << 2;
        const TOO_LONG = 1 << 3;
        const TOO_SHORT = 1 << 4;
        const RANGE_UNDERFLOW = 1 << 5;
        const RANGE_OVERFLOW = 1 << 6;
        const STEP_MISMATCH = 1 << 7;
        const BAD_INPUT = 1 << 8;
        const CUSTOM_ERROR = 1 << 9;
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct RadioGroupKey {
    name: String,
    owner: Option<NodeId>,
    root: NodeId,
}

#[derive(Default)]
pub(crate) struct FormValidationState {
    custom_messages: HashMap<NodeId, String>,
    user_edited: HashSet<NodeId>,
}

impl FormValidationState {
    pub(crate) fn forget(&mut self, node_id: NodeId) {
        if !self.custom_messages.is_empty() {
            self.custom_messages.remove(&node_id);
        }
        self.forget_user_edit(node_id);
    }

    fn forget_user_edit(&mut self, node_id: NodeId) {
        if !self.user_edited.is_empty() {
            self.user_edited.remove(&node_id);
        }
    }

    fn has_custom_message(&self, node_id: NodeId) -> bool {
        !self.custom_messages.is_empty() && self.custom_messages.contains_key(&node_id)
    }

    fn was_user_edited(&self, node_id: NodeId) -> bool {
        !self.user_edited.is_empty() && self.user_edited.contains(&node_id)
    }
}

const KNOWN_INPUT_TYPES: [&str; 22] = [
    "hidden",
    "text",
    "search",
    "tel",
    "url",
    "email",
    "password",
    "date",
    "month",
    "week",
    "time",
    "datetime-local",
    "number",
    "range",
    "color",
    "checkbox",
    "radio",
    "file",
    "submit",
    "image",
    "reset",
    "button",
];

const VALIDATING_ELEMENTS: [&str; 7] = [
    "button", "fieldset", "input", "object", "output", "select", "textarea",
];

fn effective_input_type(element: &ElementData) -> Cow<'_, str> {
    element
        .input_type()
        .filter(|kind| KNOWN_INPUT_TYPES.contains(&&**kind))
        .unwrap_or(Cow::Borrowed("text"))
}

pub(crate) fn is_radio_input(element: &ElementData) -> bool {
    element.name.ns == ns!(html)
        && element.name.local == local_name!("input")
        && effective_input_type(element) == "radio"
}

fn has_length_constraints(kind: &str) -> bool {
    matches!(
        kind,
        "text" | "search" | "url" | "tel" | "email" | "password"
    )
}

fn length_limit(value: Option<&str>) -> Option<usize> {
    value.and_then(|text| text.trim_ascii().parse().ok())
}
impl ElementData {
    pub(crate) fn text_maxlength(&self) -> Option<usize> {
        let max = length_limit(self.attr(local_name!("maxlength")))?;
        (self.name.local == local_name!("textarea")
            || has_length_constraints(&effective_input_type(self)))
        .then_some(max)
    }
}

fn is_submit_button(element: &ElementData) -> bool {
    element.attr(local_name!("type")).is_none_or(|kind| {
        !kind.eq_ignore_ascii_case("reset") && !kind.eq_ignore_ascii_case("button")
    })
}

fn element_will_validate(element: &ElementData) -> bool {
    if element.name.ns != ns!(html) || element.is_disabled() {
        return false;
    }
    match element.name.local {
        local_name!("input") => {
            let kind = effective_input_type(element);
            let readonly_applies = has_length_constraints(&kind)
                || matches!(
                    &*kind,
                    "number" | "date" | "month" | "week" | "time" | "datetime-local"
                );
            !(matches!(&*kind, "hidden" | "reset" | "button")
                || (readonly_applies && element.has_attr(local_name!("readonly"))))
        }
        local_name!("textarea") => !element.has_attr(local_name!("readonly")),
        local_name!("select") => true,
        local_name!("button") => is_submit_button(element),
        _ => false,
    }
}

pub(crate) fn parse_float(text: &str) -> Option<f64> {
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    let (mantissa, exponent) = unsigned
        .split_once(['e', 'E'])
        .map_or((unsigned, None), |(mantissa, exponent)| {
            (mantissa, Some(exponent))
        });
    let (whole, fraction) = mantissa
        .split_once('.')
        .map_or((mantissa, None), |(whole, fraction)| {
            (whole, Some(fraction))
        });
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let mantissa_ok = match fraction {
        Some(fraction) => digits(fraction) && (whole.is_empty() || digits(whole)),
        None => digits(whole),
    };
    let exponent_ok = exponent
        .is_none_or(|exponent| digits(exponent.strip_prefix(['+', '-']).unwrap_or(exponent)));
    if !(mantissa_ok && exponent_ok) {
        return None;
    }
    text.parse::<f64>().ok().filter(|value| value.is_finite())
}

fn is_email_local_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b".!#$%&'*+/=?^_`{|}~-".contains(&byte)
}

fn is_domain_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    (1..=63).contains(&bytes.len())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
        && bytes.first() != Some(&b'-')
        && bytes.last() != Some(&b'-')
}

fn is_valid_email(text: &str) -> bool {
    text.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty()
            && local.bytes().all(is_email_local_byte)
            && domain.split('.').all(is_domain_label)
    })
}

fn email_mismatch(element: &ElementData, value: &str) -> bool {
    if element.has_attr(local_name!("multiple")) {
        value
            .split(',')
            .map(str::trim_ascii)
            .any(|entry| !is_valid_email(entry))
    } else {
        !is_valid_email(value.trim_ascii())
    }
}

pub(crate) fn allowed_step(element: &ElementData) -> Option<f64> {
    match element.attr(local_name!("step")) {
        Some(step) if step.eq_ignore_ascii_case("any") => None,
        Some(step) => Some(parse_float(step).filter(|step| *step > 0.0).unwrap_or(1.0)),
        None => Some(1.0),
    }
}

pub(crate) fn step_base(element: &ElementData, min: Option<f64>) -> f64 {
    min.or_else(|| element.attr(local_name!("value")).and_then(parse_float))
        .unwrap_or(0.0)
}

pub(crate) fn is_near_whole(steps: f64) -> bool {
    (steps - steps.round()).abs() <= 1e-9 * steps.abs().max(1.0)
}

fn step_mismatch(element: &ElementData, number: f64, min: Option<f64>) -> bool {
    allowed_step(element)
        .is_some_and(|step| !is_near_whole((number - step_base(element, min)) / step))
}

fn number_validity(element: &ElementData, value: &str) -> ValidityFlags {
    let Some(number) = parse_float(value) else {
        return ValidityFlags::BAD_INPUT;
    };
    let min = element.attr(local_name!("min")).and_then(parse_float);
    let max = element.attr(local_name!("max")).and_then(parse_float);
    let mut flags = ValidityFlags::empty();
    flags.set(
        ValidityFlags::RANGE_UNDERFLOW,
        min.is_some_and(|min| number < min),
    );
    flags.set(
        ValidityFlags::RANGE_OVERFLOW,
        max.is_some_and(|max| number > max),
    );
    flags.set(
        ValidityFlags::STEP_MISMATCH,
        step_mismatch(element, number, min),
    );
    flags
}

fn input_value(element: &ElementData) -> &str {
    element.text_input_data().map_or_else(
        || element.attr(local_name!("value")).unwrap_or_default(),
        crate::node::TextInputData::value,
    )
}

pub struct PatternCheck<'a> {
    pub pattern: &'a str,
    pub value: &'a str,
    pub multiple: bool,
}

impl BaseDocument {
    #[must_use]
    pub fn pattern_check(&self, node_id: NodeId) -> Option<PatternCheck<'_>> {
        let element = self.get_node(node_id)?.element_data()?;
        if element.name.local != local_name!("input")
            || !self.control_will_validate(node_id, element)
        {
            return None;
        }
        let kind = effective_input_type(element);
        let pattern = element.attr(local_name!("pattern"))?;
        let value = input_value(element);
        (has_length_constraints(&kind) && !value.is_empty()).then(|| PatternCheck {
            pattern,
            value,
            multiple: &*kind == "email" && element.has_attr(local_name!("multiple")),
        })
    }

    #[must_use]
    pub fn has_validation_api(&self, node_id: NodeId) -> bool {
        self.get_node(node_id)
            .and_then(Node::element_data)
            .is_some_and(|element| {
                element.name.ns == ns!(html) && VALIDATING_ELEMENTS.contains(&&*element.name.local)
            })
    }

    #[must_use]
    pub fn will_validate(&self, node_id: NodeId) -> bool {
        self.get_node(node_id)
            .and_then(Node::element_data)
            .is_some_and(|element| self.control_will_validate(node_id, element))
    }

    pub(crate) fn control_will_validate(&self, node_id: NodeId, element: &ElementData) -> bool {
        element_will_validate(element)
            && !AncestorTraverser::new(self, node_id).any(|ancestor_id| {
                self.get_node(ancestor_id).is_some_and(|ancestor| {
                    ancestor
                        .data
                        .is_element_with_tag_name(&local_name!("datalist"))
                })
            })
    }

    fn radio_name(&self, node_id: NodeId) -> Option<&str> {
        self.get_node(node_id)
            .and_then(Node::element_data)
            .filter(|element| is_radio_input(element))
            .and_then(|element| element.attr(local_name!("name")))
            .filter(|name| !name.is_empty())
    }

    pub(crate) fn radio_group_key(&self, node_id: NodeId) -> Option<RadioGroupKey> {
        let name = self.radio_name(node_id)?;
        Some(RadioGroupKey {
            name: name.to_owned(),
            owner: self.form_owner(node_id),
            root: self.tree_root(node_id),
        })
    }

    pub(crate) fn collect_radio_inputs(&self, subtree_root: NodeId, out: &mut HashSet<NodeId>) {
        out.extend(
            TreeTraverser::new_with_root(self, subtree_root)
                .filter(|&member_id| self.radio_name(member_id).is_some()),
        );
    }

    pub(crate) fn collect_radio_group_keys(
        &self,
        subtree_root: NodeId,
        out: &mut HashSet<RadioGroupKey>,
    ) {
        out.extend(
            TreeTraverser::new_with_root(self, subtree_root)
                .filter_map(|member_id| self.radio_group_key(member_id)),
        );
    }

    pub(crate) fn radio_group(&self, node_id: NodeId) -> Vec<NodeId> {
        let Some(name) = self.radio_name(node_id) else {
            return vec![node_id];
        };
        let owner = self.form_owner(node_id);
        TreeTraverser::new_with_root(self, self.tree_root(node_id))
            .filter(|&member_id| {
                member_id == node_id
                    || (self.radio_name(member_id) == Some(name)
                        && self.form_owner(member_id) == owner)
            })
            .collect()
    }

    pub(crate) fn refresh_radio_group_for_node(&mut self, node_id: NodeId) {
        for member_id in self.radio_group(node_id) {
            self.flush_form_state(member_id);
        }
    }

    pub(crate) fn refresh_radio_groups(&mut self, keys: &HashSet<RadioGroupKey>) {
        let roots: HashSet<NodeId> = keys
            .iter()
            .map(|key| key.root)
            .filter(|&root| self.get_node(root).is_some())
            .collect();
        let members: Vec<NodeId> = roots
            .into_iter()
            .flat_map(|root| TreeTraverser::new_with_root(self, root))
            .filter(|&member_id| {
                self.radio_group_key(member_id)
                    .is_some_and(|key| keys.contains(&key))
            })
            .collect();
        for member_id in members {
            self.flush_form_state(member_id);
        }
    }

    fn radio_value_missing(&self, node_id: NodeId, element: &ElementData) -> bool {
        if element.element_state.contains(ElementState::CHECKED) {
            return false;
        }
        let group = self.radio_group(node_id);
        let members = || {
            group
                .iter()
                .filter_map(|&member_id| self.get_node(member_id).and_then(Node::element_data))
        };
        let required = members()
            .any(|member| member.has_attr(local_name!("required")) && !member.is_disabled());
        required && !members().any(|member| member.element_state.contains(ElementState::CHECKED))
    }

    #[must_use]
    pub fn validity_flags(&self, node_id: NodeId) -> ValidityFlags {
        let Some(node) = self.get_node(node_id) else {
            return ValidityFlags::empty();
        };
        node.element_data()
            .map_or_else(ValidityFlags::empty, |element| {
                self.element_validity(node, element)
            })
    }

    #[must_use]
    pub fn custom_validity(&self, node_id: NodeId) -> &str {
        self.form_validation
            .custom_messages
            .get(&node_id)
            .map_or("", String::as_str)
    }

    pub fn set_custom_validity(&mut self, node_id: NodeId, message: &str) {
        let messages = &mut self.form_validation.custom_messages;
        let changed = if message.is_empty() {
            messages.remove(&node_id).is_some()
        } else {
            messages.insert(node_id, message.to_owned()).is_none()
        };
        if changed {
            self.flush_form_state(node_id);
        }
    }

    pub(crate) fn note_user_edit(&mut self, node_id: NodeId) {
        self.form_validation.user_edited.insert(node_id);
    }

    pub(crate) fn clear_user_edit(&mut self, node_id: NodeId) {
        self.form_validation.forget_user_edit(node_id);
    }

    pub(crate) fn element_validity(&self, node: &Node, element: &ElementData) -> ValidityFlags {
        let mut flags = if self.control_will_validate(node.id, element) {
            self.value_validity(node, element)
        } else {
            ValidityFlags::empty()
        };
        flags.set(
            ValidityFlags::CUSTOM_ERROR,
            self.form_validation.has_custom_message(node.id),
        );
        flags
    }

    fn value_validity(&self, node: &Node, element: &ElementData) -> ValidityFlags {
        let required = element.has_attr(local_name!("required"));
        match element.name.local {
            local_name!("input") => self.input_validity(node.id, element, required),
            local_name!("textarea") => {
                let value = element.text_input_data().map_or_else(
                    || Cow::Owned(node.text_content()),
                    |input| Cow::Borrowed(input.value()),
                );
                let mut flags = self.length_validity(node.id, element, &value);
                flags.set(ValidityFlags::VALUE_MISSING, required && value.is_empty());
                flags
            }
            local_name!("select") if required && self.select_value_missing(node.id) => {
                ValidityFlags::VALUE_MISSING
            }
            _ => ValidityFlags::empty(),
        }
    }

    fn input_validity(
        &self,
        node_id: NodeId,
        element: &ElementData,
        required: bool,
    ) -> ValidityFlags {
        let kind = effective_input_type(element);
        match &*kind {
            "checkbox" if required && !element.element_state.contains(ElementState::CHECKED) => {
                ValidityFlags::VALUE_MISSING
            }
            "radio" if self.radio_value_missing(node_id, element) => ValidityFlags::VALUE_MISSING,
            "checkbox" | "radio" | "submit" | "image" | "reset" | "button" | "hidden" | "range"
            | "color" => ValidityFlags::empty(),
            _ => {
                let value = input_value(element);
                if value.is_empty() {
                    return if required {
                        ValidityFlags::VALUE_MISSING
                    } else {
                        ValidityFlags::empty()
                    };
                }
                let mut flags = match &*kind {
                    "email" if email_mismatch(element, value) => ValidityFlags::TYPE_MISMATCH,
                    "url" if url::Url::parse(value.trim_ascii()).is_err() => {
                        ValidityFlags::TYPE_MISMATCH
                    }
                    "number" => number_validity(element, value),
                    _ => ValidityFlags::empty(),
                };
                if has_length_constraints(&kind) {
                    flags |= self.length_validity(node_id, element, value);
                }
                flags
            }
        }
    }

    fn length_validity(
        &self,
        node_id: NodeId,
        element: &ElementData,
        value: &str,
    ) -> ValidityFlags {
        if !self.form_validation.was_user_edited(node_id) {
            return ValidityFlags::empty();
        }
        let length = value.encode_utf16().count();
        let mut flags = ValidityFlags::empty();
        flags.set(
            ValidityFlags::TOO_LONG,
            element.text_maxlength().is_some_and(|max| length > max),
        );
        flags.set(
            ValidityFlags::TOO_SHORT,
            length > 0
                && length_limit(element.attr(local_name!("minlength")))
                    .is_some_and(|min| length < min),
        );
        flags
    }
}
