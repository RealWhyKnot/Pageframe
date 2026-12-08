use boa_engine::object::builtins::JsArray;
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::{PropertyDescriptor, PropertyKey};
use boa_engine::{
    Context, Finalize, JsData, JsNativeError, JsResult, JsSymbol, JsValue, NativeFunction, Trace,
    js_string,
};
use num_traits::ToPrimitive;
use pageframe_dom::{ClassTokenEdit, NodeId, is_plain_class_token};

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

fn with_classes<R>(ctx: &DomCtx, node_id: NodeId, read: impl FnOnce(&str) -> R) -> R {
    let doc = ctx.doc.borrow();
    let class = doc
        .get_node(node_id)
        .and_then(|node| node.attr(pageframe_dom::local_name!("class")))
        .unwrap_or_default();
    read(class)
}

fn write_classes(context: &mut Context, ctx: &DomCtx, node_id: NodeId, list: &[&str]) {
    write_attr(context, ctx, node_id, "class", &list.join(" "));
}

fn with_added(class: &str, token: &str) -> Option<String> {
    if class.split_ascii_whitespace().any(|name| name == token) {
        return None;
    }
    let mut next = String::with_capacity(class.len() + token.len() + 1);
    for name in class.split_ascii_whitespace() {
        next.push_str(name);
        next.push(' ');
    }
    next.push_str(token);
    Some(next)
}

fn without(class: &str, token: &str) -> Option<String> {
    if !class.split_ascii_whitespace().any(|name| name == token) {
        return None;
    }
    let mut next = String::with_capacity(class.len());
    for name in class.split_ascii_whitespace().filter(|name| *name != token) {
        if !next.is_empty() {
            next.push(' ');
        }
        next.push_str(name);
    }
    Some(next)
}

fn update_one(
    context: &mut Context,
    ctx: &DomCtx,
    node_id: NodeId,
    edit: impl FnOnce(&str) -> Option<String>,
) {
    if let Some(next) = with_classes(ctx, node_id, edit) {
        write_attr(context, ctx, node_id, "class", &next);
    }
}

fn edit_one(
    context: &mut Context,
    ctx: &DomCtx,
    node_id: NodeId,
    token: &str,
    edit: ClassTokenEdit,
) {
    let change = ctx
        .doc
        .borrow_mut()
        .mutate()
        .edit_class_token(node_id, token, edit);
    if let Some(change) = change {
        crate::dom::mutations::record_attribute(context, ctx, node_id, "class", change.old_value);
    }
}

fn add(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = token_list_node_id(this)?;
    if let [single] = args {
        let token = to_rust_string(single, context)?;
        if is_plain_class_token(&token) {
            edit_one(context, &ctx, node_id, &token, ClassTokenEdit::Add);
        } else {
            update_one(context, &ctx, node_id, |class| with_added(class, &token));
        }
        return Ok(JsValue::undefined());
    }
    let current = read_attr(&ctx, node_id, "class").unwrap_or_default();
    let mut added: Vec<String> = Vec::new();
    for arg in args {
        let token = to_rust_string(arg, context)?;
        if !current.split_ascii_whitespace().any(|name| name == token) && !added.contains(&token) {
            added.push(token);
        }
    }
    if !added.is_empty() {
        let list: Vec<&str> = current
            .split_ascii_whitespace()
            .chain(added.iter().map(String::as_str))
            .collect();
        write_classes(context, &ctx, node_id, &list);
    }
    Ok(JsValue::undefined())
}

fn remove(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = token_list_node_id(this)?;
    if let [single] = args {
        let token = to_rust_string(single, context)?;
        if is_plain_class_token(&token) {
            edit_one(context, &ctx, node_id, &token, ClassTokenEdit::Remove);
        } else {
            update_one(context, &ctx, node_id, |class| without(class, &token));
        }
        return Ok(JsValue::undefined());
    }
    let mut removed = Vec::with_capacity(args.len());
    for arg in args {
        removed.push(to_rust_string(arg, context)?);
    }
    let current = read_attr(&ctx, node_id, "class").unwrap_or_default();
    let is_removed = |name: &str| removed.iter().any(|token| token == name);
    if current.split_ascii_whitespace().any(is_removed) {
        let next: Vec<&str> = current
            .split_ascii_whitespace()
            .filter(|name| !is_removed(name))
            .collect();
        write_classes(context, &ctx, node_id, &next);
    }
    Ok(JsValue::undefined())
}

fn toggle(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = token_list_node_id(this)?;
    let token = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let force = args
        .get(1)
        .filter(|force| !force.is_undefined())
        .map(JsValue::to_boolean);
    if is_plain_class_token(&token) {
        let has = with_classes(&ctx, node_id, |class| {
            class.split_ascii_whitespace().any(|name| name == token)
        });
        let should_have = force.unwrap_or(!has);
        if should_have != has {
            let edit = if should_have {
                ClassTokenEdit::Add
            } else {
                ClassTokenEdit::Remove
            };
            edit_one(context, &ctx, node_id, &token, edit);
        }
        return Ok(JsValue::from(should_have));
    }
    let current = read_attr(&ctx, node_id, "class").unwrap_or_default();
    let existing = current
        .split_ascii_whitespace()
        .position(|name| name == token);
    let has = existing.is_some();
    let should_have = force.unwrap_or(!has);
    if should_have && !has {
        let list: Vec<&str> = current
            .split_ascii_whitespace()
            .chain([token.as_str()])
            .collect();
        write_classes(context, &ctx, node_id, &list);
    } else if !should_have && let Some(pos) = existing {
        let list: Vec<&str> = current
            .split_ascii_whitespace()
            .enumerate()
            .filter(|&(index, _)| index != pos)
            .map(|(_, name)| name)
            .collect();
        write_classes(context, &ctx, node_id, &list);
    }
    Ok(JsValue::from(should_have))
}

fn replace(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = token_list_node_id(this)?;
    let from = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let to = to_rust_string(args.get(1).unwrap_or(&JsValue::undefined()), context)?;
    let current = read_attr(&ctx, node_id, "class").unwrap_or_default();
    let mut list: Vec<&str> = current.split_ascii_whitespace().collect();
    let Some(idx) = list.iter().position(|item| *item == from) else {
        return Ok(JsValue::from(false));
    };
    match list.iter().position(|item| *item == to) {
        None => list[idx] = to.as_str(),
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
    let found = with_classes(&ctx, node_id, |class| {
        class.split_ascii_whitespace().any(|name| name == token)
    });
    Ok(JsValue::from(found))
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
    Ok(with_classes(&ctx, node_id, |class| {
        class
            .split_ascii_whitespace()
            .nth(idx)
            .map_or_else(JsValue::null, js_str)
    }))
}

fn get_length(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = token_list_node_id(this)?;
    let count = with_classes(&ctx, node_id, |class| {
        class.split_ascii_whitespace().count()
    });
    Ok(JsValue::from(count))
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

fn class_array(ctx: &DomCtx, node_id: NodeId, context: &mut Context) -> JsArray {
    let class = read_attr(ctx, node_id, "class").unwrap_or_default();
    JsArray::from_iter(class.split_ascii_whitespace().map(js_str), context)
}

fn for_each(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = token_list_node_id(this)?;
    let array_obj: JsObject = class_array(&ctx, node_id, context).into();
    let method = array_obj.get(js_string!("forEach"), context)?;
    let Some(callable) = method.as_object().filter(JsObject::is_callable) else {
        return Ok(JsValue::undefined());
    };
    callable.call(&array_obj.into(), args, context)
}

fn iterator(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = token_list_node_id(this)?;
    class_array(&ctx, node_id, context).values(context)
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
