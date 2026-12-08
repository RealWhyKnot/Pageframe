//! Element prototype installation and tree navigation.

use boa_engine::object::JsObject;
use boa_engine::{Context, JsResult, JsValue};
use pageframe_dom::NodeId;

use super::{
    NativeFnPtr, define_accessor, define_method, dom_ctx, js_str, node_wrapper, this_node_id,
};
use crate::convert::to_f64;

mod adjacent;
mod attributes;
mod form_api;
mod form_controls;
mod geometry;
mod markup;
mod scrolling;
mod select;
pub(crate) mod selectors;
mod validation;

pub(crate) use attributes::{
    clear_attr, read_attr, remove_inline_property, set_inline_property, write_attr,
    write_inline_style,
};
pub(crate) use form_api::init_form_proto;
pub(crate) use scrolling::parse_scroll_to_args;

pub(crate) fn init_element_proto(proto: &JsObject, context: &mut Context) {
    init_element_attr_accessors(proto, context);
    init_element_layout_accessors(proto, context);
    init_element_methods(proto, context);
    form_api::init_control_accessors(proto, context);
    validation::init_control_validation(proto, context);
}

fn init_element_attr_accessors(proto: &JsObject, context: &mut Context) {
    let accessors: [(&str, Option<NativeFnPtr>, Option<NativeFnPtr>); 24] = [
        ("tagName", Some(tag_name), None),
        ("localName", Some(local_name), None),
        ("namespaceURI", Some(namespace_uri), None),
        ("id", Some(attributes::get_id), Some(attributes::set_id)),
        (
            "className",
            Some(attributes::get_class_name),
            Some(attributes::set_class_name),
        ),
        (
            "value",
            Some(form_controls::get_value),
            Some(form_controls::set_value),
        ),
        (
            "valueAsNumber",
            Some(form_controls::get_value_as_number),
            Some(form_controls::set_value_as_number),
        ),
        (
            "checked",
            Some(form_controls::get_checked),
            Some(form_controls::set_checked),
        ),
        (
            "indeterminate",
            Some(form_controls::get_indeterminate),
            Some(form_controls::set_indeterminate),
        ),
        ("options", Some(select::get_options), None),
        (
            "selectedIndex",
            Some(select::get_selected_index),
            Some(select::set_selected_index),
        ),
        (
            "disabled",
            Some(attributes::get_disabled),
            Some(attributes::set_disabled),
        ),
        (
            "hidden",
            Some(attributes::get_hidden),
            Some(attributes::set_hidden),
        ),
        (
            "width",
            Some(attributes::get_width),
            Some(attributes::set_width),
        ),
        (
            "height",
            Some(attributes::get_height),
            Some(attributes::set_height),
        ),
        (
            "selectionStart",
            Some(form_controls::get_selection_start),
            Some(form_controls::set_selection_start),
        ),
        (
            "selectionEnd",
            Some(form_controls::get_selection_end),
            Some(form_controls::set_selection_end),
        ),
        (
            "placeholder",
            Some(form_controls::get_placeholder),
            Some(form_controls::set_placeholder),
        ),
        (
            "type",
            Some(form_controls::get_type),
            Some(form_controls::set_type),
        ),
        (
            "autofocus",
            Some(form_controls::get_autofocus),
            Some(form_controls::set_autofocus),
        ),
        // `style` is `[PutForwards=cssText]`: assignment sets `style.cssText`
        (
            "style",
            Some(markup::get_style),
            Some(super::style::set_css_text),
        ),
        ("sheet", Some(markup::get_sheet), None),
        (
            "innerHTML",
            Some(markup::get_inner_html),
            Some(markup::set_inner_html),
        ),
        ("attributes", Some(attributes::attributes), None),
    ];
    for (name, getter, setter) in accessors {
        define_accessor(proto, name, getter, setter, context);
    }
}

fn init_element_layout_accessors(proto: &JsObject, context: &mut Context) {
    let accessors: [(&str, Option<NativeFnPtr>, Option<NativeFnPtr>); 23] = [
        (
            "outerHTML",
            Some(markup::get_outer_html),
            Some(adjacent::set_outer_html),
        ),
        // The setter is approximated with `textContent` semantics (no `<br>` insertion)
        (
            "innerText",
            Some(markup::get_inner_text),
            Some(super::node::set_text_content),
        ),
        // The `outerText` getter is the same as `innerText`'s
        ("outerText", Some(markup::get_inner_text), None),
        ("content", Some(markup::get_content), None),
        ("children", Some(children), None),
        ("childElementCount", Some(child_element_count), None),
        ("firstElementChild", Some(first_element_child), None),
        ("lastElementChild", Some(last_element_child), None),
        ("nextElementSibling", Some(next_element_sibling), None),
        (
            "previousElementSibling",
            Some(previous_element_sibling),
            None,
        ),
        ("offsetWidth", Some(geometry::offset_width), None),
        ("offsetHeight", Some(geometry::offset_height), None),
        ("offsetLeft", Some(geometry::offset_left), None),
        ("offsetTop", Some(geometry::offset_top), None),
        ("clientWidth", Some(geometry::client_width), None),
        ("clientTop", Some(geometry::client_top), None),
        ("clientLeft", Some(geometry::client_left), None),
        ("offsetParent", Some(geometry::offset_parent), None),
        ("clientHeight", Some(geometry::client_height), None),
        ("scrollWidth", Some(geometry::scroll_width), None),
        ("scrollHeight", Some(geometry::scroll_height), None),
        (
            "scrollTop",
            Some(scrolling::get_scroll_top),
            Some(scrolling::set_scroll_top),
        ),
        (
            "scrollLeft",
            Some(scrolling::get_scroll_left),
            Some(scrolling::set_scroll_left),
        ),
    ];
    for (name, getter, setter) in accessors {
        define_accessor(proto, name, getter, setter, context);
    }
}

fn init_element_methods(proto: &JsObject, context: &mut Context) {
    let methods: [(&str, usize, NativeFnPtr); 30] = [
        ("setSelectionRange", 2, form_controls::set_selection_range),
        ("select", 0, form_controls::select),
        ("scroll", 2, scrolling::scroll_to_method),
        ("scrollTo", 2, scrolling::scroll_to_method),
        ("scrollBy", 2, scrolling::scroll_by_method),
        ("scrollIntoView", 0, scrolling::scroll_into_view),
        ("getAttribute", 1, attributes::get_attribute),
        ("setAttribute", 2, attributes::set_attribute),
        ("removeAttribute", 1, attributes::remove_attribute),
        ("hasAttribute", 1, attributes::has_attribute),
        ("toggleAttribute", 1, attributes::toggle_attribute),
        ("insertAdjacentHTML", 2, adjacent::insert_adjacent_html),
        (
            "insertAdjacentElement",
            2,
            adjacent::insert_adjacent_element,
        ),
        ("insertAdjacentText", 2, adjacent::insert_adjacent_text),
        ("getAttributeNames", 0, attributes::get_attribute_names),
        ("focus", 0, form_controls::focus),
        ("blur", 0, form_controls::blur),
        (
            "getBoundingClientRect",
            0,
            geometry::get_bounding_client_rect,
        ),
        ("getClientRects", 0, geometry::get_client_rects),
        ("checkVisibility", 0, geometry::check_visibility),
        // ParentNode mixin mutation helpers
        ("append", 1, super::node::append),
        ("prepend", 1, super::node::prepend),
        ("replaceChildren", 1, super::node::replace_children),
        ("querySelector", 1, selectors::query_selector),
        ("querySelectorAll", 1, selectors::query_selector_all),
        ("matches", 1, selectors::matches),
        ("webkitMatchesSelector", 1, selectors::matches),
        ("closest", 1, selectors::closest),
        (
            "getElementsByTagName",
            1,
            selectors::get_elements_by_tag_name,
        ),
        (
            "getElementsByClassName",
            1,
            selectors::get_elements_by_class_name,
        ),
    ];
    for (name, length, body) in methods {
        define_method(proto, name, length, body, context);
    }
}

// === Basic element info ===

fn tag_name(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let doc = ctx.doc.borrow();
    let name = doc
        .get_node(node_id)
        .and_then(|node| node.element_data())
        .map_or_default(|element| {
            if element.name.ns == pageframe_dom::ns!(html) {
                str::to_ascii_uppercase(&element.name.local)
            } else {
                element.name.local.to_string()
            }
        });
    Ok(js_str(&name))
}

fn local_name(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let doc = ctx.doc.borrow();
    let name = doc
        .get_node(node_id)
        .and_then(|node| node.element_data())
        .map_or_default(|element| element.name.local.to_string());
    Ok(js_str(&name))
}

fn namespace_uri(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let doc = ctx.doc.borrow();
    let ns = doc
        .get_node(node_id)
        .and_then(|node| node.element_data())
        .map_or_default(|element| element.name.ns.to_string());
    Ok(js_str(&ns))
}

/// The ids of the node's element children (in tree order)
fn element_children(
    doc: &pageframe_dom::BaseDocument,
    node_id: NodeId,
) -> impl DoubleEndedIterator<Item = NodeId> + '_ {
    doc.get_node(node_id)
        .map_or_default(|node| node.children.as_slice())
        .iter()
        .copied()
        .filter(|child_id| {
            doc.get_node(*child_id)
                .is_some_and(pageframe_dom::Node::is_element)
        })
}

pub(crate) fn children(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let child_ids: Vec<NodeId> = element_children(&ctx.doc.borrow(), node_id).collect();
    let wrappers: Vec<JsValue> = child_ids
        .iter()
        .map(|&child_id| node_wrapper(&ctx, child_id, context).into())
        .collect();
    Ok(boa_engine::object::builtins::JsArray::from_iter(wrappers, context).into())
}

pub(crate) fn child_element_count(
    this: &JsValue,
    _: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let count = element_children(&ctx.doc.borrow(), node_id).count();
    Ok(JsValue::from(to_f64(count)))
}

pub(crate) fn first_element_child(
    this: &JsValue,
    _: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let child_id = element_children(&ctx.doc.borrow(), node_id).next();
    Ok(super::node_or_null(&ctx, child_id, context))
}

pub(crate) fn last_element_child(
    this: &JsValue,
    _: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let child_id = element_children(&ctx.doc.borrow(), node_id).next_back();
    Ok(super::node_or_null(&ctx, child_id, context))
}

/// Find the nearest element sibling in the direction given by `offset`
/// (+1 = next, -1 = previous)
fn element_sibling(
    doc: &pageframe_dom::BaseDocument,
    node_id: NodeId,
    offset: isize,
) -> Option<NodeId> {
    let node = doc.get_node(node_id)?;
    let parent = doc.get_node(node.parent?)?;
    let mut index = parent.index_of_child(node_id)?;
    loop {
        index = index.checked_add_signed(offset)?;
        let sibling_id = *parent.children.get(index)?;
        if doc
            .get_node(sibling_id)
            .is_some_and(pageframe_dom::Node::is_element)
        {
            return Some(sibling_id);
        }
    }
}

fn next_element_sibling(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let sibling_id = element_sibling(&ctx.doc.borrow(), node_id, 1);
    Ok(super::node_or_null(&ctx, sibling_id, context))
}

fn previous_element_sibling(
    this: &JsValue,
    _: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let sibling_id = element_sibling(&ctx.doc.borrow(), node_id, -1);
    Ok(super::node_or_null(&ctx, sibling_id, context))
}
