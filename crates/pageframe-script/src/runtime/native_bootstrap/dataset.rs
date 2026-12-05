use boa_engine::object::JsObject;
use boa_engine::object::builtins::JsProxy;
use boa_engine::{Context, Finalize, JsData, JsNativeError, JsResult, JsValue, Trace};
use pageframe_dom::NodeId;

use crate::dom::element::{clear_attr, read_attr, write_attr};
use crate::dom::{NodeRef, define_accessor, dom_ctx, js_str, to_rust_string};
use crate::state::DomCtx;

#[derive(Trace, Finalize, JsData)]
struct DatasetRef {
    #[unsafe_ignore_trace]
    node_id: NodeId,
}

fn to_data_attr(prop: &str) -> String {
    let mut attr = String::with_capacity(5 + prop.len());
    attr.push_str("data-");
    for ch in prop.chars() {
        if ch.is_ascii_uppercase() {
            attr.push('-');
            attr.push(ch.to_ascii_lowercase());
        } else {
            attr.push(ch);
        }
    }
    attr
}

fn target_node_id(args: &[JsValue]) -> Option<NodeId> {
    args.first()
        .and_then(JsValue::as_object)
        .and_then(|target| target.downcast_ref::<DatasetRef>().map(|data| data.node_id))
}

fn dataset_get(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let Some(prop) = args.get(1).and_then(JsValue::as_string) else {
        return Ok(JsValue::undefined());
    };
    let Some(node_id) = target_node_id(args) else {
        return Ok(JsValue::undefined());
    };
    let ctx = dom_ctx(context)?;
    let attr = to_data_attr(&prop.to_std_string_lossy());
    Ok(read_attr(&ctx, node_id, &attr).map_or_else(JsValue::undefined, |val| js_str(&val)))
}

fn dataset_set(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    if let Some(prop) = args.get(1).and_then(JsValue::as_string)
        && let Some(node_id) = target_node_id(args)
    {
        let ctx = dom_ctx(context)?;
        let value = to_rust_string(args.get(2).unwrap_or(&JsValue::undefined()), context)?;
        let attr = to_data_attr(&prop.to_std_string_lossy());
        write_attr(context, &ctx, node_id, &attr, &value);
    }
    Ok(JsValue::from(true))
}

fn dataset_has(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let Some(prop) = args.get(1).and_then(JsValue::as_string) else {
        return Ok(JsValue::from(false));
    };
    let Some(node_id) = target_node_id(args) else {
        return Ok(JsValue::from(false));
    };
    let ctx = dom_ctx(context)?;
    let attr = to_data_attr(&prop.to_std_string_lossy());
    Ok(JsValue::from(read_attr(&ctx, node_id, &attr).is_some()))
}

fn dataset_delete(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    if let Some(prop) = args.get(1).and_then(JsValue::as_string)
        && let Some(node_id) = target_node_id(args)
    {
        let ctx = dom_ctx(context)?;
        let attr = to_data_attr(&prop.to_std_string_lossy());
        clear_attr(context, &ctx, node_id, &attr);
    }
    Ok(JsValue::from(true))
}

fn get_dataset(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let Some(object) = this.as_object() else {
        return Err(JsNativeError::typ()
            .with_message("`this` is not a DOM node")
            .into());
    };
    let node_id = {
        let Some(node_ref) = object.downcast_ref::<NodeRef>() else {
            return Err(JsNativeError::typ()
                .with_message("`this` is not a DOM node")
                .into());
        };
        if let Some(cached) = &node_ref.dataset {
            return Ok(cached.clone().into());
        }
        node_ref.node_id
    };
    let target = JsObject::from_proto_and_data(None::<JsObject>, DatasetRef { node_id });
    let proxy: JsObject = JsProxy::builder(target)
        .get(dataset_get)
        .set(dataset_set)
        .has(dataset_has)
        .delete_property(dataset_delete)
        .build(context)?
        .into();
    if let Some(mut node_ref) = object.downcast_mut::<NodeRef>() {
        node_ref.dataset = Some(proxy.clone());
    }
    Ok(proxy.into())
}

pub(super) fn install(ctx: &DomCtx, context: &mut Context) {
    let element_proto = ctx.state.borrow().protos().element.clone();
    define_accessor(&element_proto, "dataset", Some(get_dataset), None, context);
}
