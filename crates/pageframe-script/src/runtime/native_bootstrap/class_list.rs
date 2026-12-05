use boa_engine::object::builtins::JsArray;
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::{PropertyDescriptor, PropertyKey};
use boa_engine::{
    Context, Finalize, JsData, JsNativeError, JsResult, JsSymbol, JsValue, NativeFunction, Trace,
    js_string,
};
use num_traits::ToPrimitive;
use pageframe_dom::NodeId;

use crate::dom::element::{read_attr, write_attr};
use crate::dom::{NodeRef, define_accessor, define_method, dom_ctx, js_str, to_rust_string};
use crate::state::DomCtx;

#[derive(Trace, Finalize, JsData)]
struct TokenListRef {
    #[unsafe_ignore_trace]
    node_id: NodeId,
}

fn token_list_node_id(this: &JsValue) -> JsResult<NodeId> {
    this.as_object()
        .and_then(|obj| {
            obj.downcast_ref::<TokenListRef>()
                .map(|token_ref| token_ref.node_id)
        })
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("`this` is not a DOMTokenList")
                .into()
        })
}

fn read_classes(ctx: &DomCtx, node_id: NodeId) -> Vec<String> {
    read_attr(ctx, node_id, "class")
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

fn write_classes(context: &mut Context, ctx: &DomCtx, node_id: NodeId, list: &[String]) {
    write_attr(context, ctx, node_id, "class", &list.join(" "));
}

fn add(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = token_list_node_id(this)?;
    let mut list = read_classes(&ctx, node_id);
    let mut changed = false;
    for arg in args {
        let token = to_rust_string(arg, context)?;
        if !list.contains(&token) {
            list.push(token);
            changed = true;
        }
    }
    if changed {
        write_classes(context, &ctx, node_id, &list);
    }
    Ok(JsValue::undefined())
}

fn remove(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = token_list_node_id(this)?;
    let mut removed = Vec::with_capacity(args.len());
    for arg in args {
        removed.push(to_rust_string(arg, context)?);
    }
    let list = read_classes(&ctx, node_id);
    let next: Vec<String> = list
        .iter()
        .filter(|name| !removed.contains(name))
        .cloned()
        .collect();
    if next.len() != list.len() {
        write_classes(context, &ctx, node_id, &next);
    }
    Ok(JsValue::undefined())
}

fn toggle(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = token_list_node_id(this)?;
    let token = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let mut list = read_classes(&ctx, node_id);
    let existing = list.iter().position(|item| item == &token);
    let has = existing.is_some();
    let should_have = match args.get(1) {
        Some(force) if !force.is_undefined() => force.to_boolean(),
        _ => !has,
    };
    if should_have && !has {
        list.push(token);
        write_classes(context, &ctx, node_id, &list);
    } else if !should_have && let Some(pos) = existing {
        list.remove(pos);
        write_classes(context, &ctx, node_id, &list);
    }
    Ok(JsValue::from(should_have))
}

fn replace(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = token_list_node_id(this)?;
    let from = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let to = to_rust_string(args.get(1).unwrap_or(&JsValue::undefined()), context)?;
    let mut list = read_classes(&ctx, node_id);
    let Some(idx) = list.iter().position(|item| item == &from) else {
        return Ok(JsValue::from(false));
    };
    match list.iter().position(|item| item == &to) {
        None => list[idx] = to,
        Some(existing) if existing != idx => {
            list.remove(idx);
        }
        Some(_) => {}
    }
    write_classes(context, &ctx, node_id, &list);
    Ok(JsValue::from(true))
}

fn contains(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = token_list_node_id(this)?;
    let token = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    Ok(JsValue::from(read_classes(&ctx, node_id).contains(&token)))
}

fn item(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = token_list_node_id(this)?;
    let Some(arg) = args.first() else {
        return Ok(JsValue::null());
    };
    let num = arg.to_number(context)?;
    if !num.is_finite() || num < 0.0 || num.fract() != 0.0 {
        return Ok(JsValue::null());
    }
    let Some(idx) = num.to_usize() else {
        return Ok(JsValue::null());
    };
    let list = read_classes(&ctx, node_id);
    Ok(list.get(idx).map_or_else(JsValue::null, |val| js_str(val)))
}

fn get_length(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = token_list_node_id(this)?;
    Ok(JsValue::from(read_classes(&ctx, node_id).len()))
}

fn get_value(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = token_list_node_id(this)?;
    Ok(js_str(
        &read_attr(&ctx, node_id, "class").unwrap_or_default(),
    ))
}

fn set_value(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = token_list_node_id(this)?;
    let value = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    write_attr(context, &ctx, node_id, "class", &value);
    Ok(JsValue::undefined())
}

fn for_each(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = token_list_node_id(this)?;
    let array = JsArray::from_iter(
        read_classes(&ctx, node_id)
            .into_iter()
            .map(|token| js_str(&token)),
        context,
    );
    let array_obj: JsObject = array.into();
    let method = array_obj.get(js_string!("forEach"), context)?;
    let Some(callable) = method.as_object().filter(JsObject::is_callable) else {
        return Ok(JsValue::undefined());
    };
    callable.call(&array_obj.into(), args, context)
}

fn iterator(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = token_list_node_id(this)?;
    let array = JsArray::from_iter(
        read_classes(&ctx, node_id)
            .into_iter()
            .map(|token| js_str(&token)),
        context,
    );
    array.values(context)
}

fn get_class_list(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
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
        if let Some(cached) = &node_ref.class_list {
            return Ok(cached.clone().into());
        }
        node_ref.node_id
    };
    let proto = ctx
        .state
        .borrow()
        .token_list_proto
        .clone()
        .expect("token list prototype is initialized during native bootstrap");
    let list = JsObject::from_proto_and_data(Some(proto), TokenListRef { node_id });
    if let Some(mut node_ref) = object.downcast_mut::<NodeRef>() {
        node_ref.class_list = Some(list.clone());
    }
    Ok(list.into())
}

pub(super) fn install(ctx: &DomCtx, context: &mut Context) {
    let proto = JsObject::with_object_proto(context.intrinsics());
    define_method(&proto, "add", 0, add, context);
    define_method(&proto, "remove", 0, remove, context);
    define_method(&proto, "toggle", 1, toggle, context);
    define_method(&proto, "replace", 2, replace, context);
    define_method(&proto, "contains", 1, contains, context);
    define_method(&proto, "item", 1, item, context);
    define_accessor(&proto, "length", Some(get_length), None, context);
    define_accessor(&proto, "value", Some(get_value), Some(set_value), context);
    define_method(&proto, "toString", 0, get_value, context);
    define_method(&proto, "forEach", 1, for_each, context);

    let iter_fn =
        FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(iterator))
            .name(js_string!("[Symbol.iterator]"))
            .length(0)
            .build();
    proto
        .define_property_or_throw(
            PropertyKey::from(JsSymbol::iterator()),
            PropertyDescriptor::builder()
                .value(iter_fn)
                .writable(true)
                .enumerable(false)
                .configurable(true)
                .build(),
            context,
        )
        .expect("DOMTokenList prototype allows defining iterator symbol method");

    let element_proto = {
        let mut state = ctx.state.borrow_mut();
        state.token_list_proto = Some(proto);
        state.protos().element.clone()
    };
    define_accessor(
        &element_proto,
        "classList",
        Some(get_class_list),
        None,
        context,
    );
}
