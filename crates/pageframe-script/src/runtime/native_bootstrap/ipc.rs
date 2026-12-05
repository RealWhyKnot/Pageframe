use std::collections::HashMap;

use boa_engine::object::builtins::JsPromise;
use boa_engine::object::{FunctionObjectBuilder, IntegrityLevel, JsObject, ObjectInitializer};
use boa_engine::{Context, JsNativeError, JsResult, JsString, JsValue, NativeFunction, js_string};

use super::{call_report_error, register_global};
use crate::dom::{dom_ctx, js_str, to_rust_string};
use crate::ipc::{IpcMessage, next_invoke_id};
use crate::state::DomCtx;

pub(crate) struct IpcListener {
    pub(crate) id: u64,
    pub(crate) callback: JsObject,
}

#[derive(Default)]
pub(crate) struct IpcState {
    pub(crate) pending: HashMap<u64, (JsObject, JsObject)>,
    pub(crate) channels: HashMap<String, Vec<IpcListener>>,
    pub(crate) next_listener_id: u64,
}

fn json_stringify(value: &JsValue, context: &mut Context) -> JsResult<JsValue> {
    let json_obj = context.intrinsics().objects().json();
    let stringify = json_obj.get(js_string!("stringify"), context)?;
    let Some(stringify_fn) = stringify.as_object().filter(JsObject::is_callable) else {
        return Err(JsNativeError::typ()
            .with_message("JSON.stringify is not callable")
            .into());
    };
    stringify_fn.call(&json_obj.into(), std::slice::from_ref(value), context)
}

fn json_parse(text: &str, context: &mut Context) -> JsResult<JsValue> {
    if text.is_empty() {
        return Ok(JsValue::undefined());
    }
    let json_obj = context.intrinsics().objects().json();
    let parse = json_obj.get(js_string!("parse"), context)?;
    let Some(parse_fn) = parse.as_object().filter(JsObject::is_callable) else {
        return Err(JsNativeError::typ()
            .with_message("JSON.parse is not callable")
            .into());
    };
    parse_fn.call(&json_obj.into(), &[js_str(text)], context)
}

fn ipc_invoke(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let payload = match args.get(1) {
        Some(value) if !value.is_undefined() => value.clone(),
        _ => JsValue::null(),
    };
    let json_val = match json_stringify(&payload, context) {
        Ok(val) => val,
        Err(err) if err.as_engine().is_none() => return Ok(JsPromise::reject(err, context)?.into()),
        Err(err) => return Err(err),
    };
    let json_text = to_rust_string(&json_val, context)?;
    let channel = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let ctx = dom_ctx(context)?;
    let id = next_invoke_id();
    let (promise, resolvers) = JsPromise::new_pending(context);
    {
        let mut state = ctx.state.borrow_mut();
        state.ipc_outbound.push(IpcMessage::Invoke {
            id,
            channel,
            payload: json_text,
        });
        state.ipc.pending.insert(
            id,
            (
                JsObject::from(resolvers.resolve),
                JsObject::from(resolvers.reject),
            ),
        );
    }
    Ok(promise.into())
}

fn ipc_on(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let Some(listener) = args
        .get(1)
        .and_then(JsValue::as_object)
        .filter(JsObject::is_callable)
    else {
        return Err(JsNativeError::typ()
            .with_message("ipc.on: listener must be a function")
            .into());
    };
    let channel = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let ctx = dom_ctx(context)?;
    let entry_id = {
        let mut state = ctx.state.borrow_mut();
        state.ipc.next_listener_id = state.ipc.next_listener_id.wrapping_add(1).max(1);
        let id = state.ipc.next_listener_id;
        state
            .ipc
            .channels
            .entry(channel.clone())
            .or_default()
            .push(IpcListener {
                id,
                callback: listener,
            });
        id
    };
    let unsubscribe = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_copy_closure_with_captures(
            |_, _, (channel_js, id), context| {
                let ctx = dom_ctx(context)?;
                let channel_name = channel_js.to_std_string_lossy();
                let mut state = ctx.state.borrow_mut();
                if let Some(list) = state.ipc.channels.get_mut(&channel_name) {
                    list.retain(|entry| entry.id != *id);
                    if list.is_empty() {
                        state.ipc.channels.remove(&channel_name);
                    }
                }
                Ok(JsValue::undefined())
            },
            (JsString::from(channel), entry_id),
        ),
    )
    .length(0)
    .build();
    Ok(unsubscribe.into())
}

fn ipc_post_message(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let text = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    ctx.state
        .borrow_mut()
        .ipc_outbound
        .push(IpcMessage::Post(text));
    Ok(JsValue::undefined())
}

pub(crate) fn settle_ipc(
    ctx: &DomCtx,
    id: u64,
    result: Result<&str, &str>,
    context: &mut Context,
) -> JsResult<()> {
    let entry = ctx.state.borrow_mut().ipc.pending.remove(&id);
    let Some((resolve, reject)) = entry else {
        return Ok(());
    };
    match result {
        Err(message) => {
            let err_val: JsValue = JsNativeError::error()
                .with_message(message.to_owned())
                .into_opaque(context)
                .into();
            reject.call(&JsValue::undefined(), &[err_val], context)?;
        }
        Ok(json) => match json_parse(json, context) {
            Ok(parsed) => {
                resolve.call(&JsValue::undefined(), &[parsed], context)?;
            }
            Err(err) => {
                let err_val = err
                    .clone()
                    .into_opaque(context)
                    .unwrap_or_else(|_| js_str(&err.to_string()));
                reject.call(&JsValue::undefined(), &[err_val], context)?;
            }
        },
    }
    Ok(())
}

pub(crate) fn emit_ipc(
    ctx: &DomCtx,
    channel: &str,
    json: &str,
    context: &mut Context,
) -> JsResult<()> {
    let snapshot: Vec<(u64, JsObject)> = {
        let state = ctx.state.borrow();
        match state.ipc.channels.get(channel) {
            Some(list) if !list.is_empty() => list
                .iter()
                .map(|entry| (entry.id, entry.callback.clone()))
                .collect(),
            _ => return Ok(()),
        }
    };
    let payload = json_parse(json, context)?;
    let global: JsValue = context.global_object().into();
    for (entry_id, listener) in snapshot {
        let still_registered = ctx
            .state
            .borrow()
            .ipc
            .channels
            .get(channel)
            .is_some_and(|list| list.iter().any(|entry| entry.id == entry_id));
        if !still_registered {
            continue;
        }
        if let Err(err) = listener.call(&global, std::slice::from_ref(&payload), context) {
            call_report_error(&err, context);
        }
    }
    Ok(())
}

pub(super) fn install(context: &mut Context) {
    let ipc_obj = ObjectInitializer::new(context)
        .function(
            NativeFunction::from_fn_ptr(ipc_invoke),
            js_string!("invoke"),
            2,
        )
        .function(NativeFunction::from_fn_ptr(ipc_on), js_string!("on"), 2)
        .function(
            NativeFunction::from_fn_ptr(ipc_post_message),
            js_string!("postMessage"),
            1,
        )
        .build();
    ipc_obj
        .set_integrity_level(IntegrityLevel::Frozen, context)
        .expect("fresh ipc namespace object can always be frozen");
    register_global(context, "ipc", ipc_obj.into());
}
