use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::{
    Context, JsError, JsNativeError, JsResult, JsString, JsValue, NativeFunction, js_string,
};
use web_time::Duration;

use super::{
    define_enumerable_const, define_readonly_enumerable, event_target, register_global,
    resolve_new_target_proto, wire_constructor_prototype,
};
use crate::dom::event::{EventInit, EventRef, create_event};
use crate::dom::event_fields::{NONE, init_fields};
use crate::dom::{define_method, dom_ctx};
use crate::state::DomCtx;
use crate::timers::TimerArgs;

const EVENT_CONSTANTS: [(&str, i32); 4] = [
    ("NONE", 0),
    ("CAPTURING_PHASE", 1),
    ("AT_TARGET", 2),
    ("BUBBLING_PHASE", 3),
];

#[derive(Clone, Copy, Default)]
pub(crate) struct EventFlags {
    pub bubbles: bool,
    pub cancelable: bool,
    pub composed: bool,
}

pub(crate) fn construct_event_object(
    ctx: &DomCtx,
    event_type: impl Into<JsString>,
    flags: EventFlags,
) -> JsObject {
    let init = EventInit {
        bubbles: flags.bubbles,
        cancelable: flags.cancelable,
    };
    let event = create_event(ctx, event_type, init, &JsValue::null());
    if let Some(state) = event.downcast_ref::<EventRef>() {
        state.cancelable.set(flags.cancelable);
        state.composed.set(flags.composed);
        state.is_trusted.set(false);
        state.event_phase.set(NONE);
    }
    event
}

fn event_ctor(new_target: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    if new_target.is_undefined() {
        return Err(JsNativeError::typ()
            .with_message(
                "Failed to construct 'Event': Please use the 'new' operator, this DOM object constructor cannot be called as a function.",
            )
            .into());
    }
    if args.is_empty() {
        return Err(JsNativeError::typ()
            .with_message("Failed to construct 'Event': 1 argument required, but only 0 present.")
            .into());
    }
    let options = match args.get(1) {
        Some(value) if !value.is_null_or_undefined() => Some(value.to_object(context)?),
        _ => None,
    };
    let event_type = args[0].to_string(context)?;
    let read_flag = |key: JsString, context: &mut Context| -> JsResult<bool> {
        match &options {
            Some(opts) => Ok(opts.get(key, context)?.to_boolean()),
            None => Ok(false),
        }
    };
    let flags = EventFlags {
        bubbles: read_flag(js_string!("bubbles"), context)?,
        cancelable: read_flag(js_string!("cancelable"), context)?,
        composed: read_flag(js_string!("composed"), context)?,
    };
    let ctx = dom_ctx(context)?;
    let event = construct_event_object(&ctx, event_type, flags);
    let fallback_proto = ctx.state.borrow().protos().event.clone();
    let proto = resolve_new_target_proto(new_target, &fallback_proto, context)?;
    event.set_prototype(Some(proto));
    Ok(event.into())
}

fn init_event(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let target = this.to_object(context)?;
    let event_type = args
        .first()
        .unwrap_or(&JsValue::undefined())
        .to_string(context)?;
    let init = EventInit {
        bubbles: args.get(1).is_some_and(JsValue::to_boolean),
        cancelable: args.get(2).is_some_and(JsValue::to_boolean),
    };
    if init_fields(&target, &event_type, init) {
        return Ok(JsValue::undefined());
    }
    define_readonly_enumerable(&target, "type", event_type.into(), context)?;
    define_readonly_enumerable(&target, "bubbles", JsValue::from(init.bubbles), context)?;
    define_readonly_enumerable(
        &target,
        "cancelable",
        JsValue::from(init.cancelable),
        context,
    )?;
    Ok(JsValue::undefined())
}

fn report_error(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let error = args.first().cloned().unwrap_or_default();
    let throw_cb: JsObject = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_copy_closure_with_captures(
            |_, _, err_val, _| Err(JsError::from_opaque(err_val.clone())),
            error,
        ),
    )
    .length(0)
    .build()
    .into();
    let mut state = ctx.state.borrow_mut();
    let now = state.clock.now();
    state.timers.add(
        now,
        Duration::ZERO,
        None,
        throw_cb,
        TimerArgs::Values(Vec::new()),
    );
    Ok(JsValue::undefined())
}

fn install_event(ctx: &DomCtx, context: &mut Context) -> JsObject {
    let event_proto = ctx.state.borrow().protos().event.clone();
    let event_ctor_obj: JsObject =
        FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(event_ctor))
            .name(js_string!("Event"))
            .length(2)
            .constructor(true)
            .build()
            .into();
    wire_constructor_prototype(&event_ctor_obj, &event_proto, context);
    for (const_name, value) in EVENT_CONSTANTS {
        define_enumerable_const(&event_ctor_obj, const_name, JsValue::from(value), context);
        define_enumerable_const(&event_proto, const_name, JsValue::from(value), context);
    }
    define_method(&event_proto, "initEvent", 3, init_event, context);
    register_global(context, "Event", event_ctor_obj.clone().into());
    event_ctor_obj
}

pub(super) fn install(ctx: &DomCtx, context: &mut Context) {
    let event_ctor_obj = install_event(ctx, context);
    let event_target_ctor = event_target::install(context);

    let report_error_fn: JsObject =
        FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(report_error))
            .name(js_string!("reportError"))
            .length(1)
            .build()
            .into();
    register_global(context, "reportError", report_error_fn.into());

    let mut state = ctx.state.borrow_mut();
    state.event_ctor = Some(event_ctor_obj);
    state.event_target_ctor = Some(event_target_ctor);
}
