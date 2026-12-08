//! The `Node` (and `CharacterData`) prototypes: tree structure, tree mutation,
//! text content and event listener registration.

use boa_engine::object::JsObject;
use boa_engine::object::builtins::JsArray;
use boa_engine::value::JsValue;
use boa_engine::{Context, JsNativeError, JsResult};
use pageframe_dom::NodeId;
use pageframe_dom::node::NodeData;

use super::listeners::{add_event_listener, remove_event_listener};
use super::{
    define_accessor, define_method, dom_ctx, js_str, node_id_of_value, node_or_null, node_wrapper,
    this_node_id, to_rust_string,
};

pub(crate) fn init_node_proto(proto: &JsObject, context: &mut Context) {
    define_accessor(proto, "nodeType", Some(node_type), None, context);
    define_accessor(proto, "nodeName", Some(node_name), None, context);
    define_accessor(proto, "parentNode", Some(parent_node), None, context);
    define_accessor(proto, "parentElement", Some(parent_node), None, context);
    define_accessor(proto, "childNodes", Some(child_nodes), None, context);
    define_accessor(proto, "firstChild", Some(first_child), None, context);
    define_accessor(proto, "lastChild", Some(last_child), None, context);
    define_accessor(
        proto,
        "previousSibling",
        Some(previous_sibling),
        None,
        context,
    );
    define_accessor(proto, "nextSibling", Some(next_sibling), None, context);
    define_accessor(proto, "isConnected", Some(is_connected), None, context);
    define_accessor(proto, "ownerDocument", Some(owner_document), None, context);
    define_accessor(
        proto,
        "textContent",
        Some(text_content),
        Some(set_text_content),
        context,
    );
    define_accessor(
        proto,
        "nodeValue",
        Some(node_value),
        Some(set_node_value),
        context,
    );

    define_method(proto, "appendChild", 1, append_child, context);
    define_method(proto, "insertBefore", 2, insert_before, context);
    define_method(proto, "removeChild", 1, remove_child, context);
    define_method(proto, "replaceChild", 2, replace_child, context);
    define_method(proto, "remove", 0, remove, context);
    // ChildNode mixin
    define_method(proto, "before", 1, before, context);
    define_method(proto, "after", 1, after, context);
    define_method(proto, "replaceWith", 1, replace_with, context);
    define_method(proto, "hasChildNodes", 0, has_child_nodes, context);
    define_method(proto, "contains", 1, contains, context);
    define_method(proto, "cloneNode", 1, clone_node, context);
    define_method(proto, "addEventListener", 2, add_event_listener, context);
    define_method(
        proto,
        "removeEventListener",
        2,
        remove_event_listener,
        context,
    );
}

pub(crate) fn init_character_data_proto(proto: &JsObject, context: &mut Context) {
    define_accessor(
        proto,
        "data",
        Some(node_value),
        Some(set_node_value),
        context,
    );
}

// === Read-only tree structure ===

fn node_type(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let doc = ctx.doc.borrow();
    let node_type = match doc.get_node(node_id).map(|node| &node.data) {
        Some(NodeData::Document(_)) => 9,
        Some(NodeData::Element(_)) if is_fragment(&doc, node_id) => 11,
        Some(NodeData::Element(_) | NodeData::AnonymousBlock(_)) => 1,
        Some(NodeData::Text(_)) => 3,
        Some(NodeData::Comment { .. }) => 8,
        None => 0,
    };
    Ok(JsValue::from(node_type))
}

fn node_name(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let doc = ctx.doc.borrow();
    let name = match doc.get_node(node_id).map(|node| &node.data) {
        Some(NodeData::Document(_)) => "#document".to_string(),
        // Fragments' special `#document-fragment` name is not uppercased
        Some(NodeData::Element(data)) if is_fragment(&doc, node_id) => data.name.local.to_string(),
        Some(NodeData::Element(data) | NodeData::AnonymousBlock(data)) => {
            if data.name.ns == pageframe_dom::ns!(html) {
                str::to_ascii_uppercase(&data.name.local)
            } else {
                data.name.local.to_string()
            }
        }
        Some(NodeData::Text(_)) => "#text".to_string(),
        Some(NodeData::Comment { .. }) => "#comment".to_string(),
        None => String::new(),
    };
    Ok(js_str(&name))
}

fn parent_node(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let parent_id = ctx
        .doc
        .borrow()
        .get_node(node_id)
        .and_then(|node| node.parent);
    Ok(node_or_null(&ctx, parent_id, context))
}

fn child_ids(ctx: &crate::state::DomCtx, node_id: NodeId) -> Vec<NodeId> {
    ctx.doc
        .borrow()
        .get_node(node_id)
        .map_or_default(|node| node.children.to_vec())
}

fn child_nodes(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let children = child_ids(&ctx, node_id);
    let wrappers: Vec<JsValue> = children
        .into_iter()
        .map(|child_id| node_wrapper(&ctx, child_id, context).into())
        .collect();
    Ok(JsArray::from_iter(wrappers, context).into())
}

fn first_child(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let child_id = ctx
        .doc
        .borrow()
        .get_node(node_id)
        .and_then(|node| node.children.first().copied());
    Ok(node_or_null(&ctx, child_id, context))
}

fn last_child(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let child_id = ctx
        .doc
        .borrow()
        .get_node(node_id)
        .and_then(|node| node.children.last().copied());
    Ok(node_or_null(&ctx, child_id, context))
}

fn sibling(ctx: &crate::state::DomCtx, node_id: NodeId, offset: isize) -> Option<NodeId> {
    let doc = ctx.doc.borrow();
    let node = doc.get_node(node_id)?;
    let parent = doc.get_node(node.parent?)?;
    let index = parent.index_of_child(node_id)?;
    let sibling_index = index.checked_add_signed(offset)?;
    parent.children.get(sibling_index).copied()
}

fn previous_sibling(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let sibling_id = sibling(&ctx, node_id, -1);
    Ok(node_or_null(&ctx, sibling_id, context))
}

fn next_sibling(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let sibling_id = sibling(&ctx, node_id, 1);
    Ok(node_or_null(&ctx, sibling_id, context))
}

fn is_connected(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let connected = ctx
        .doc
        .borrow()
        .get_node(node_id)
        .is_some_and(|node| node.flags.is_in_document());
    Ok(JsValue::from(connected))
}

fn owner_document(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let _ = this_node_id(this)?;
    let root_id = ctx.doc.borrow().root_node().id;
    Ok(node_or_null(&ctx, Some(root_id), context))
}

// === Text content ===

pub(crate) fn text_content(
    this: &JsValue,
    _: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let doc = ctx.doc.borrow();
    let text = doc
        .get_node(node_id)
        .map_or_default(pageframe_dom::Node::text_content);
    Ok(js_str(&text))
}

pub(crate) fn set_text_content(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let text = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;

    let is_text_like = {
        let doc = ctx.doc.borrow();
        matches!(
            doc.get_node(node_id).map(|node| &node.data),
            Some(NodeData::Text(_) | NodeData::Comment { .. })
        )
    };

    if is_text_like {
        ctx.doc.borrow_mut().mutate().set_node_text(node_id, &text);
        return Ok(JsValue::undefined());
    }

    let observing = super::mutations::is_observing(&ctx);
    let mut dropped = Vec::new();
    let mut detached = Vec::new();
    {
        let mut doc = ctx.doc.borrow_mut();
        let mut mutr = doc.mutate();
        let existing = mutr.child_ids(node_id);
        {
            let state = ctx.state.borrow();
            for child_id in existing {
                if !observing
                    && !super::subtree_has_wrapper(mutr.doc, child_id, &state.node_wrappers)
                {
                    let _ = mutr.remove_and_drop_node_with(child_id, &mut |dropped_id| {
                        dropped.push(dropped_id);
                    });
                } else {
                    mutr.remove_node(child_id);
                    detached.push(child_id);
                }
            }
        }
        if !text.is_empty() {
            let text_id = mutr.create_text_node(&text);
            mutr.append_children(node_id, &[text_id]);
        }
    }
    if !detached.is_empty() {
        let mut state = ctx.state.borrow_mut();
        for child_id in detached {
            state.detached_nodes.insert(child_id);
        }
    }
    super::cleanup_dropped_nodes(&ctx, &dropped);
    Ok(JsValue::undefined())
}

fn node_value(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let doc = ctx.doc.borrow();
    match doc.get_node(node_id).map(|node| &node.data) {
        Some(NodeData::Text(data)) => Ok(js_str(&data.content)),
        Some(NodeData::Comment { .. }) => Ok(js_str("")),
        _ => Ok(JsValue::null()),
    }
}

fn set_node_value(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let text = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let mut doc = ctx.doc.borrow_mut();
    doc.mutate().set_node_text(node_id, &text);
    Ok(JsValue::undefined())
}

// === Tree mutation ===

fn arg_node_id(args: &[JsValue], index: usize) -> JsResult<NodeId> {
    args.get(index).and_then(node_id_of_value).ok_or_else(|| {
        JsNativeError::typ()
            .with_message("argument is not a DOM node")
            .into()
    })
}

fn append_child(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let parent_id = this_node_id(this)?;
    let child_id = arg_node_id(args, 0)?;
    // Inserting a DocumentFragment moves its children
    let node_ids = insertable_node_ids(&ctx, child_id);

    let mut doc = ctx.doc.borrow_mut();
    let mut mutr = doc.mutate();
    // Detach from any current parent first. This also makes "move to end of
    // same parent" operations behave correctly.
    detach_all(&mut mutr, &node_ids);
    mutr.append_children(parent_id, &node_ids);
    drop(mutr);
    drop(doc);

    Ok(args[0].clone())
}

fn insert_before(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let parent_id = this_node_id(this)?;
    let new_id = arg_node_id(args, 0)?;

    // A null/undefined reference node means "append"
    let ref_arg = args.get(1).cloned().unwrap_or_default();
    let ref_id = if ref_arg.is_null_or_undefined() {
        None
    } else {
        Some(arg_node_id(args, 1)?)
    };

    // Inserting a node before itself is a no-op
    if ref_id == Some(new_id) {
        return Ok(args[0].clone());
    }

    // Inserting a DocumentFragment moves its children
    let node_ids = insertable_node_ids(&ctx, new_id);

    let mut doc = ctx.doc.borrow_mut();
    let mut mutr = doc.mutate();
    detach_all(&mut mutr, &node_ids);
    match ref_id {
        Some(ref_id) if mutr.node_has_parent(ref_id) => {
            mutr.insert_nodes_before(ref_id, &node_ids);
        }
        _ => mutr.append_children(parent_id, &node_ids),
    }
    Ok(args[0].clone())
}

fn remove_child(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let _parent_id = this_node_id(this)?;
    let child_id = arg_node_id(args, 0)?;

    ctx.doc.borrow_mut().mutate().remove_node(child_id);
    ctx.state.borrow_mut().detached_nodes.insert(child_id);
    Ok(args[0].clone())
}

fn replace_child(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let parent_id = this_node_id(this)?;
    let new_id = arg_node_id(args, 0)?;
    let old_id = arg_node_id(args, 1)?;

    {
        let doc = ctx.doc.borrow();
        let mut ancestor_id = Some(parent_id);
        while let Some(id) = ancestor_id {
            if id == new_id {
                return Err(super::dom_exception(
                    context,
                    "HierarchyRequestError",
                    "the new child is an inclusive ancestor of this node",
                ));
            }
            ancestor_id = doc.get_node(id).and_then(|node| node.parent);
        }
        if doc.get_node(old_id).and_then(|node| node.parent) != Some(parent_id) {
            return Err(super::dom_exception(
                context,
                "NotFoundError",
                "the node to be replaced is not a child of this node",
            ));
        }
    }

    if new_id != old_id {
        // Inserting a DocumentFragment moves its children
        let node_ids = insertable_node_ids(&ctx, new_id);

        {
            let mut doc = ctx.doc.borrow_mut();
            let mut mutr = doc.mutate();
            detach_all(&mut mutr, &node_ids);
            mutr.insert_nodes_before(old_id, &node_ids);
            mutr.remove_node(old_id);
        }
        ctx.state.borrow_mut().detached_nodes.insert(old_id);
    }
    Ok(args[1].clone())
}

fn remove(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let removed = {
        let mut doc = ctx.doc.borrow_mut();
        let mut mutr = doc.mutate();
        if mutr.node_has_parent(node_id) {
            mutr.remove_node(node_id);
            true
        } else {
            false
        }
    };
    if removed {
        ctx.state.borrow_mut().detached_nodes.insert(node_id);
    }
    Ok(JsValue::undefined())
}

// === DocumentFragment support ===

/// Is the node a `DocumentFragment` (e.g. a `<template>`'s contents, or created
/// with `document.createDocumentFragment()`)? Fragments are represented as
/// detached elements with the special name `#document-fragment`.
pub(crate) fn is_fragment(doc: &pageframe_dom::BaseDocument, node_id: NodeId) -> bool {
    doc.get_node(node_id)
        .and_then(|node| node.element_data())
        .is_some_and(|element| &*element.name.local == "#document-fragment")
}

/// Resolve a node argument for insertion, per the DOM spec's "insert a node"
/// steps: `DocumentFragment`s are expanded into (and their children detached
/// from) their children; other nodes insert as themselves.
fn insertable_node_ids(ctx: &crate::state::DomCtx, node_id: NodeId) -> Vec<NodeId> {
    let mut doc = ctx.doc.borrow_mut();
    if !is_fragment(&doc, node_id) {
        return vec![node_id];
    }
    let child_ids: Vec<NodeId> = doc
        .get_node(node_id)
        .map_or_default(|node| node.children.to_vec());
    let mut mutr = doc.mutate();
    for child_id in &child_ids {
        mutr.remove_node(*child_id);
    }
    child_ids
}

// === ParentNode / ChildNode mixin mutation helpers ===
//
// These accept any number of arguments, each either a node or a string
// (strings are converted to text nodes).

/// Convert the arguments of a `ParentNode`/`ChildNode` mutation method into node
/// ids, creating (detached) text nodes for string arguments and expanding
/// `DocumentFragment`s into their children
fn arg_node_ids(
    ctx: &crate::state::DomCtx,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<Vec<NodeId>> {
    let mut node_ids = Vec::with_capacity(args.len());
    for arg in args {
        if let Some(node_id) = node_id_of_value(arg) {
            node_ids.extend(insertable_node_ids(ctx, node_id));
        } else {
            let text = to_rust_string(arg, context)?;
            node_ids.push(ctx.doc.borrow_mut().mutate().create_text_node(&text));
        }
    }
    Ok(node_ids)
}

/// Detach (rather than drop) any already-parented nodes so that JS wrappers
/// referencing them remain valid
fn detach_all(mutr: &mut pageframe_dom::DocumentMutator<'_>, node_ids: &[NodeId]) {
    for node_id in node_ids {
        if mutr.node_has_parent(*node_id) {
            mutr.remove_node(*node_id);
        }
    }
}

pub(crate) fn append(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let parent_id = this_node_id(this)?;
    let node_ids = arg_node_ids(&ctx, args, context)?;
    let mut doc = ctx.doc.borrow_mut();
    doc.mutate().append_children(parent_id, &node_ids);
    Ok(JsValue::undefined())
}

pub(crate) fn prepend(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let parent_id = this_node_id(this)?;
    let node_ids = arg_node_ids(&ctx, args, context)?;
    let mut doc = ctx.doc.borrow_mut();
    doc.mutate().prepend_nodes(parent_id, &node_ids);
    Ok(JsValue::undefined())
}

pub(crate) fn replace_children(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let parent_id = this_node_id(this)?;
    let node_ids = arg_node_ids(&ctx, args, context)?;
    let observing = super::mutations::is_observing(&ctx);
    let mut dropped = Vec::new();
    let mut detached = Vec::new();
    {
        let mut doc = ctx.doc.borrow_mut();
        let mut mutr = doc.mutate();
        detach_all(&mut mutr, &node_ids);
        let existing = mutr.child_ids(parent_id);
        {
            let state = ctx.state.borrow();
            for child_id in existing {
                if !observing
                    && !super::subtree_has_wrapper(mutr.doc, child_id, &state.node_wrappers)
                {
                    let _ = mutr.remove_and_drop_node_with(child_id, &mut |dropped_id| {
                        dropped.push(dropped_id);
                    });
                } else {
                    mutr.remove_node(child_id);
                    detached.push(child_id);
                }
            }
        }
        mutr.append_children(parent_id, &node_ids);
    }
    if !detached.is_empty() {
        let mut state = ctx.state.borrow_mut();
        for child_id in detached {
            state.detached_nodes.insert(child_id);
        }
    }
    super::cleanup_dropped_nodes(&ctx, &dropped);
    Ok(JsValue::undefined())
}

fn before(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let anchor_id = this_node_id(this)?;
    let node_ids = arg_node_ids(&ctx, args, context)?;
    let mut doc = ctx.doc.borrow_mut();
    doc.mutate().before_node(anchor_id, &node_ids);
    Ok(JsValue::undefined())
}

fn after(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let anchor_id = this_node_id(this)?;
    let node_ids = arg_node_ids(&ctx, args, context)?;
    let mut doc = ctx.doc.borrow_mut();
    doc.mutate().after_node(anchor_id, &node_ids);
    Ok(JsValue::undefined())
}

fn replace_with(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let anchor_id = this_node_id(this)?;
    let node_ids = arg_node_ids(&ctx, args, context)?;
    {
        let mut doc = ctx.doc.borrow_mut();
        doc.mutate().replace_with_nodes(anchor_id, &node_ids);
    }
    if !node_ids.contains(&anchor_id) {
        ctx.state.borrow_mut().detached_nodes.insert(anchor_id);
    }
    Ok(JsValue::undefined())
}

fn has_child_nodes(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let has_children = ctx
        .doc
        .borrow()
        .get_node(node_id)
        .is_some_and(|node| !node.children.is_empty());
    Ok(JsValue::from(has_children))
}

fn contains(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let Some(mut current) = args.first().and_then(node_id_of_value) else {
        return Ok(JsValue::from(false));
    };

    let doc = ctx.doc.borrow();
    loop {
        if current == node_id {
            return Ok(JsValue::from(true));
        }
        match doc.get_node(current).and_then(|node| node.parent) {
            Some(parent_id) => current = parent_id,
            None => return Ok(JsValue::from(false)),
        }
    }
}

fn clone_node(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    enum CloneSrc {
        Element(pageframe_dom::QualName, Vec<pageframe_dom::Attribute>),
        Text(String),
        Other,
    }

    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let deep = args.first().is_some_and(JsValue::to_boolean);

    let new_node_id = {
        let mut doc = ctx.doc.borrow_mut();
        if deep {
            doc.mutate().deep_clone_node(node_id)
        } else {
            let src = match doc.get_node(node_id).map(|node| &node.data) {
                Some(NodeData::Element(data)) => {
                    CloneSrc::Element(data.name.clone(), data.attrs().to_vec())
                }
                Some(NodeData::Text(data)) => CloneSrc::Text(data.content.clone()),
                _ => CloneSrc::Other,
            };
            let mut mutr = doc.mutate();
            match src {
                CloneSrc::Element(name, attrs) => mutr.create_element(name, attrs),
                CloneSrc::Text(text) => mutr.create_text_node(&text),
                CloneSrc::Other => mutr.create_comment_node(""),
            }
        }
    };

    Ok(node_wrapper(&ctx, new_node_id, context).into())
}
