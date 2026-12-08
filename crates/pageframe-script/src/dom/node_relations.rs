use boa_engine::object::JsObject;
use boa_engine::{Context, JsNativeError, JsResult, JsValue};
use pageframe_dom::node::NodeData;
use pageframe_dom::{BaseDocument, NodeId};

use super::{define_method, dom_ctx, node_id_of_value, node_wrapper, this_node_id};
use crate::state::DomCtx;

const POSITION_DISCONNECTED: u16 = 0x01;
const POSITION_PRECEDING: u16 = 0x02;
const POSITION_FOLLOWING: u16 = 0x04;
const POSITION_CONTAINS: u16 = 0x08;
const POSITION_CONTAINED_BY: u16 = 0x10;
const POSITION_IMPLEMENTATION_SPECIFIC: u16 = 0x20;

pub(crate) fn init_node_relations(proto: &JsObject, context: &mut Context) {
    define_method(
        proto,
        "compareDocumentPosition",
        1,
        compare_document_position,
        context,
    );
    define_method(proto, "isSameNode", 1, is_same_node, context);
    define_method(proto, "isEqualNode", 1, is_equal_node, context);
    define_method(proto, "getRootNode", 0, get_root_node, context);
    define_method(proto, "normalize", 0, normalize, context);
}

fn ancestor_chain(doc: &BaseDocument, node_id: NodeId) -> Vec<NodeId> {
    let mut chain = vec![node_id];
    let mut current = doc.get_node(node_id).and_then(|node| node.parent);
    while let Some(parent_id) = current {
        chain.push(parent_id);
        current = doc.get_node(parent_id).and_then(|node| node.parent);
    }
    chain.reverse();
    chain
}

fn document_position(doc: &BaseDocument, reference_id: NodeId, other_id: NodeId) -> u16 {
    if reference_id == other_id {
        return 0;
    }
    let reference_chain = ancestor_chain(doc, reference_id);
    let other_chain = ancestor_chain(doc, other_id);
    if reference_chain.first() != other_chain.first() {
        let direction = if other_id < reference_id {
            POSITION_PRECEDING
        } else {
            POSITION_FOLLOWING
        };
        return POSITION_DISCONNECTED | POSITION_IMPLEMENTATION_SPECIFIC | direction;
    }
    let common = reference_chain
        .iter()
        .zip(&other_chain)
        .take_while(|(left, right)| left == right)
        .count();
    if common == other_chain.len() {
        return POSITION_CONTAINS | POSITION_PRECEDING;
    }
    if common == reference_chain.len() {
        return POSITION_CONTAINED_BY | POSITION_FOLLOWING;
    }
    let Some(parent) = common
        .checked_sub(1)
        .and_then(|index| reference_chain.get(index))
        .and_then(|&parent_id| doc.get_node(parent_id))
    else {
        return POSITION_DISCONNECTED;
    };
    let reference_index = parent.index_of_child(reference_chain[common]);
    let other_index = parent.index_of_child(other_chain[common]);
    if other_index < reference_index {
        POSITION_PRECEDING
    } else {
        POSITION_FOLLOWING
    }
}

fn required_node_arg(args: &[JsValue], method: &str) -> JsResult<NodeId> {
    args.first().and_then(node_id_of_value).ok_or_else(|| {
        JsNativeError::typ()
            .with_message(format!(
                "Failed to execute '{method}' on 'Node': parameter 1 is not of type 'Node'."
            ))
            .into()
    })
}

fn compare_document_position(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let reference_id = this_node_id(this)?;
    let other_id = required_node_arg(args, "compareDocumentPosition")?;
    let position = document_position(&ctx.doc.borrow(), reference_id, other_id);
    Ok(JsValue::from(i32::from(position)))
}

fn is_same_node(this: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let node_id = this_node_id(this)?;
    let other = args.first().and_then(node_id_of_value);
    Ok(JsValue::from(other == Some(node_id)))
}

fn nodes_equal(doc: &BaseDocument, left_id: NodeId, right_id: NodeId) -> bool {
    let (Some(left), Some(right)) = (doc.get_node(left_id), doc.get_node(right_id)) else {
        return false;
    };
    let same_data = match (&left.data, &right.data) {
        (NodeData::Document(_), NodeData::Document(_)) => true,
        (
            NodeData::Element(left_data) | NodeData::AnonymousBlock(left_data),
            NodeData::Element(right_data) | NodeData::AnonymousBlock(right_data),
        ) => {
            left_data.name == right_data.name
                && left_data.attrs().len() == right_data.attrs().len()
                && left_data.attrs().iter().all(|attr| {
                    right_data
                        .attrs()
                        .iter()
                        .any(|other| other.name == attr.name && other.value == attr.value)
                })
        }
        (NodeData::Text(left_text), NodeData::Text(right_text)) => {
            left_text.content == right_text.content
        }
        (
            NodeData::Comment {
                contents: left_text,
            },
            NodeData::Comment {
                contents: right_text,
            },
        ) => left_text == right_text,
        _ => false,
    };
    same_data
        && left.children.len() == right.children.len()
        && left
            .children
            .iter()
            .zip(&right.children)
            .all(|(&left_child, &right_child)| nodes_equal(doc, left_child, right_child))
}

fn is_equal_node(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let Some(other_id) = args.first().and_then(node_id_of_value) else {
        return Ok(JsValue::from(false));
    };
    Ok(JsValue::from(nodes_equal(
        &ctx.doc.borrow(),
        node_id,
        other_id,
    )))
}

fn get_root_node(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let root_id = ancestor_chain(&ctx.doc.borrow(), node_id)
        .first()
        .copied()
        .unwrap_or(node_id);
    if root_id == node_id {
        return Ok(this.clone());
    }
    Ok(node_wrapper(&ctx, root_id, context).into())
}

fn text_of(doc: &BaseDocument, node_id: NodeId) -> Option<&str> {
    match &doc.get_node(node_id)?.data {
        NodeData::Text(text) => Some(&text.content),
        _ => None,
    }
}

fn normalize_children(ctx: &DomCtx, parent_id: NodeId, removed: &mut Vec<NodeId>) {
    let child_ids: Vec<NodeId> = ctx
        .doc
        .borrow()
        .get_node(parent_id)
        .map_or_default(|node| node.children.to_vec());
    let mut index = 0;
    while let Some(&child_id) = child_ids.get(index) {
        index += 1;
        let first_text = text_of(&ctx.doc.borrow(), child_id).map(str::to_owned);
        let Some(first_text) = first_text else {
            normalize_children(ctx, child_id, removed);
            continue;
        };
        let mut merged = first_text;
        let mut run = Vec::new();
        while let Some(&next_id) = child_ids.get(index) {
            let next_text = text_of(&ctx.doc.borrow(), next_id).map(str::to_owned);
            let Some(next_text) = next_text else {
                break;
            };
            merged.push_str(&next_text);
            run.push(next_id);
            index += 1;
        }
        let mut doc = ctx.doc.borrow_mut();
        let mut mutator = doc.mutate();
        if merged.is_empty() {
            run.push(child_id);
        } else if !run.is_empty() {
            mutator.set_node_text(child_id, &merged);
        }
        for node_id in run {
            mutator.remove_node(node_id);
            removed.push(node_id);
        }
    }
}

fn normalize(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let mut removed = Vec::new();
    normalize_children(&ctx, node_id, &mut removed);
    if !removed.is_empty() {
        let mut state = ctx.state.borrow_mut();
        state.detached_nodes.extend(removed);
    }
    super::prune_detached_nodes(&ctx);
    Ok(JsValue::undefined())
}
