use boa_engine::object::builtins::JsArray;
use boa_engine::{Context, JsNativeError, JsResult, JsString, JsValue, NativeFunction};
use pageframe_dom::{BaseDocument, BoundingRect, NodeId};

use super::{call_js_helper, dom_ctx, node_id_of_value, this_node_id};
use crate::convert::saturate;
use crate::runtime::bootstrap::{MOD_RANGE, ensure_lazy_module};

pub(crate) fn register(context: &mut Context) {
    context
        .register_global_callable(
            JsString::from("__pageframe_text_range_rects"),
            3,
            NativeFunction::from_fn_ptr(text_range_rects),
        )
        .expect("failed to register Range function");
}

pub(crate) fn create_range(
    this: &JsValue,
    _: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    this_node_id(this)?;
    ensure_lazy_module(&ctx, MOD_RANGE, context)?;
    call_js_helper("__pageframe_create_range", &[], context)
}

pub(super) fn range_between(points: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    ensure_lazy_module(&ctx, MOD_RANGE, context)?;
    call_js_helper("__pageframe_range_between", points, context)
}

pub(super) fn is_range(value: &JsValue, context: &mut Context) -> JsResult<bool> {
    let ctx = dom_ctx(context)?;
    ensure_lazy_module(&ctx, MOD_RANGE, context)?;
    let verdict = call_js_helper("__pageframe_is_range", std::slice::from_ref(value), context)?;
    Ok(verdict.to_boolean())
}

fn offset_arg(args: &[JsValue], index: usize, context: &mut Context) -> JsResult<usize> {
    let value = args.get(index).cloned().unwrap_or_default();
    Ok(saturate(value.to_number(context)?))
}

fn text_range_rects(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = args
        .first()
        .and_then(node_id_of_value)
        .ok_or_else(|| JsNativeError::typ().with_message("expected a Text node"))?;
    let start = offset_arg(args, 1, context)?;
    let end = offset_arg(args, 2, context)?;
    ctx.doc.borrow_mut().resolve(0.0);
    let rects = text_rects(&ctx.doc.borrow(), node_id, start, end);
    let numbers = rects
        .iter()
        .flat_map(|rect| [rect.x, rect.y, rect.width, rect.height])
        .map(JsValue::from);
    Ok(JsArray::from_iter(numbers, context).into())
}

fn text_rects(doc: &BaseDocument, node_id: NodeId, start: usize, end: usize) -> Vec<BoundingRect> {
    let from = super::selection::rendered_point(doc, (node_id, start));
    let to = super::selection::rendered_point(doc, (node_id, end));
    match (from, to) {
        (Some((root, from_byte)), Some((end_root, to_byte))) if root == end_root => {
            doc.inline_text_range_client_rects(root, from_byte, to_byte)
        }
        _ => Vec::new(),
    }
}
