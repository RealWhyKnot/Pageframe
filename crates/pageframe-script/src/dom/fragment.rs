use boa_engine::Context;
use boa_engine::object::JsObject;

use super::element::selectors::{query_selector, query_selector_all};
use super::{NativeFnPtr, define_accessor, define_method};

const ACCESSORS: [(&str, NativeFnPtr); 4] = [
    ("children", super::element::children),
    ("childElementCount", super::element::child_element_count),
    ("firstElementChild", super::element::first_element_child),
    ("lastElementChild", super::element::last_element_child),
];

const METHODS: [(&str, usize, NativeFnPtr); 5] = [
    ("querySelector", 1, query_selector),
    ("querySelectorAll", 1, query_selector_all),
    ("append", 1, super::node::append),
    ("prepend", 1, super::node::prepend),
    ("replaceChildren", 1, super::node::replace_children),
];

pub(super) fn init_document_fragment_proto(proto: &JsObject, context: &mut Context) {
    for (name, getter) in ACCESSORS {
        define_accessor(proto, name, Some(getter), None, context);
    }
    for (name, length, method) in METHODS {
        define_method(proto, name, length, method, context);
    }
}
