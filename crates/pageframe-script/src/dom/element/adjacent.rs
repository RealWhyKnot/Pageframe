use boa_engine::{Context, JsNativeError, JsResult, JsValue};
use pageframe_dom::node::NodeData;
use pageframe_dom::{BaseDocument, NodeId, QualName};

use crate::dom::{dom_ctx, dom_exception, node_id_of_value, this_node_id, to_rust_string};
use crate::state::DomCtx;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Position {
    BeforeBegin,
    AfterBegin,
    BeforeEnd,
    AfterEnd,
}

impl Position {
    fn parse(text: &str) -> Option<Self> {
        [
            ("beforebegin", Self::BeforeBegin),
            ("afterbegin", Self::AfterBegin),
            ("beforeend", Self::BeforeEnd),
            ("afterend", Self::AfterEnd),
        ]
        .into_iter()
        .find(|(name, _)| text.eq_ignore_ascii_case(name))
        .map(|(_, position)| position)
    }

    const fn is_outside(self) -> bool {
        matches!(self, Self::BeforeBegin | Self::AfterEnd)
    }
}

fn position_arg(args: &[JsValue], context: &mut Context) -> JsResult<Position> {
    let text = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    Position::parse(&text).ok_or_else(|| {
        dom_exception(
            context,
            "SyntaxError",
            &format!("The value provided ('{text}') is not one of 'beforeBegin', 'afterBegin', 'beforeEnd', or 'afterEnd'."),
        )
    })
}

fn parent_of(doc: &BaseDocument, node_id: NodeId) -> Option<NodeId> {
    doc.get_node(node_id)?.parent
}

fn is_document(doc: &BaseDocument, node_id: NodeId) -> bool {
    doc.get_node(node_id)
        .is_some_and(|node| matches!(node.data, NodeData::Document(_)))
}

fn is_plain_element(doc: &BaseDocument, node_id: NodeId) -> bool {
    doc.get_node(node_id)
        .is_some_and(pageframe_dom::Node::is_element)
        && !crate::dom::node::is_fragment(doc, node_id)
}

fn is_inclusive_ancestor(doc: &BaseDocument, ancestor_id: NodeId, node_id: NodeId) -> bool {
    let mut current = Some(node_id);
    while let Some(current_id) = current {
        if current_id == ancestor_id {
            return true;
        }
        current = parent_of(doc, current_id);
    }
    false
}

fn insert_at(ctx: &DomCtx, target_id: NodeId, position: Position, node_ids: &[NodeId]) {
    let mut doc = ctx.doc.borrow_mut();
    let mut mutr = doc.mutate();
    match position {
        Position::BeforeBegin => mutr.before_node(target_id, node_ids),
        Position::AfterEnd => mutr.after_node(target_id, node_ids),
        Position::AfterBegin => mutr.prepend_nodes(target_id, node_ids),
        Position::BeforeEnd => mutr.append_children(target_id, node_ids),
    }
}

fn fragment_context_name(doc: &BaseDocument, context_id: NodeId) -> QualName {
    let name = doc
        .get_node(context_id)
        .and_then(|node| node.element_data())
        .map(|element| element.name.clone());
    match name {
        Some(name) if &*name.local != "html" && &*name.local != "#document-fragment" => name,
        _ => crate::dom::qual_name("body"),
    }
}

fn parse_fragment(ctx: &DomCtx, context_id: NodeId, html: &str) -> Vec<NodeId> {
    let mut doc = ctx.doc.borrow_mut();
    let name = fragment_context_name(&doc, context_id);
    let mut mutr = doc.mutate();
    let holder_id = mutr.create_element(name, Vec::new());
    mutr.set_inner_html(holder_id, html);
    let node_ids = mutr.child_ids(holder_id).to_vec();
    for node_id in &node_ids {
        mutr.remove_node(*node_id);
    }
    let _ = mutr.remove_and_drop_node(holder_id);
    node_ids
}

pub(super) fn insert_adjacent_html(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let target_id = this_node_id(this)?;
    let position = position_arg(args, context)?;
    let html = to_rust_string(args.get(1).unwrap_or(&JsValue::undefined()), context)?;
    let context_id = if position.is_outside() {
        let parent = parent_of(&ctx.doc.borrow(), target_id);
        match parent {
            Some(parent_id) if !is_document(&ctx.doc.borrow(), parent_id) => parent_id,
            _ => {
                return Err(dom_exception(
                    context,
                    "NoModificationAllowedError",
                    "The element has no parent.",
                ));
            }
        }
    } else {
        target_id
    };
    let node_ids = parse_fragment(&ctx, context_id, &html);
    insert_at(&ctx, target_id, position, &node_ids);
    crate::state::account_external_bytes(&ctx, html.len());
    Ok(JsValue::undefined())
}

pub(super) fn insert_adjacent_element(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let target_id = this_node_id(this)?;
    let position = position_arg(args, context)?;
    let element = args.get(1).cloned().unwrap_or_default();
    let node_id = node_id_of_value(&element)
        .filter(|id| is_plain_element(&ctx.doc.borrow(), *id))
        .ok_or_else(|| {
            JsNativeError::typ().with_message(
                "Failed to execute 'insertAdjacentElement': parameter 2 is not of type 'Element'.",
            )
        })?;
    if !insertion_allowed(&ctx, target_id, position, node_id, context)? {
        return Ok(JsValue::null());
    }
    insert_at(&ctx, target_id, position, &[node_id]);
    Ok(element)
}

fn insertion_allowed(
    ctx: &DomCtx,
    target_id: NodeId,
    position: Position,
    node_id: NodeId,
    context: &mut Context,
) -> JsResult<bool> {
    let doc = ctx.doc.borrow();
    let parent_id = if position.is_outside() {
        let Some(parent_id) = parent_of(&doc, target_id) else {
            return Ok(false);
        };
        parent_id
    } else {
        target_id
    };
    let hierarchy_error =
        is_inclusive_ancestor(&doc, node_id, parent_id) || is_document(&doc, parent_id);
    drop(doc);
    if hierarchy_error {
        return Err(dom_exception(
            context,
            "HierarchyRequestError",
            "The new child element contains the parent.",
        ));
    }
    Ok(true)
}

pub(super) fn insert_adjacent_text(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let target_id = this_node_id(this)?;
    let position = position_arg(args, context)?;
    let text = to_rust_string(args.get(1).unwrap_or(&JsValue::undefined()), context)?;
    if position.is_outside() {
        let doc = ctx.doc.borrow();
        match parent_of(&doc, target_id) {
            None => return Ok(JsValue::undefined()),
            Some(parent_id) if is_document(&doc, parent_id) => {
                drop(doc);
                return Err(dom_exception(
                    context,
                    "HierarchyRequestError",
                    "Text nodes may not be inserted into the Document.",
                ));
            }
            Some(_) => {}
        }
    }
    let text_id = ctx.doc.borrow_mut().mutate().create_text_node(&text);
    insert_at(&ctx, target_id, position, &[text_id]);
    Ok(JsValue::undefined())
}

pub(super) fn set_outer_html(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let target_id = this_node_id(this)?;
    let html = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let parent = parent_of(&ctx.doc.borrow(), target_id);
    let Some(parent_id) = parent else {
        return Ok(JsValue::undefined());
    };
    if is_document(&ctx.doc.borrow(), parent_id) {
        return Err(dom_exception(
            context,
            "NoModificationAllowedError",
            "Failed to set the 'outerHTML' property on 'Element': This element's parent is of type '#document', which is not an element node.",
        ));
    }
    let node_ids = parse_fragment(&ctx, parent_id, &html);
    ctx.doc
        .borrow_mut()
        .mutate()
        .replace_with_nodes(target_id, &node_ids);
    ctx.state.borrow_mut().detached_nodes.insert(target_id);
    crate::dom::prune_detached_nodes(&ctx);
    crate::state::account_external_bytes(&ctx, html.len());
    Ok(JsValue::undefined())
}
