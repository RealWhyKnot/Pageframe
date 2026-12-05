use std::collections::HashMap;

use boa_engine::object::{FunctionObjectBuilder, JsObject, ObjectInitializer};
use boa_engine::property::{Attribute, PropertyDescriptor, PropertyKey};
use boa_engine::{
    Context, Finalize, JsData, JsNativeError, JsResult, JsString, JsSymbol, JsValue,
    NativeFunction, Trace, js_string,
};

use super::{
    call_report_error, is_prototype_of, register_global, resolve_new_target_proto,
    wire_constructor_prototype,
};
use crate::dom::event::EventRef;
use crate::dom::{define_method, define_value, dom_ctx, dom_exception, js_str, to_rust_string};

#[derive(Clone, Trace, Finalize)]
struct TargetListener {
    callback: JsObject,
    capture: bool,
    once: bool,
    id: u64,
}

#[derive(Default, Trace, Finalize, JsData)]
struct EventTargetData {
    listeners: HashMap<String, Vec<TargetListener>>,
    next_id: u64,
}

struct ListenerOptions {
    capture: bool,
    once: bool,
    signal: Option<JsObject>,
}

fn parse_listener_options(
    arg: Option<&JsValue>,
    context: &mut Context,
) -> JsResult<ListenerOptions> {
    let Some(value) = arg else {
        return Ok(ListenerOptions {
            capture: false,
            once: false,
            signal: None,
        });
    };
    if value.is_boolean() {
        return Ok(ListenerOptions {
            capture: value.to_boolean(),
            once: false,
            signal: None,
        });
    }
    if value.is_null_or_undefined() {
        return Ok(ListenerOptions {
            capture: false,
            once: false,
            signal: None,
        });
    }
    let opts = value.to_object(context)?;
    let capture = opts.get(js_string!("capture"), context)?.to_boolean();
    let once = opts.get(js_string!("once"), context)?.to_boolean();
    let signal_val = opts.get(js_string!("signal"), context)?;
    let signal = if signal_val.is_null_or_undefined() {
        None
    } else {
        signal_val.as_object()
    };
    Ok(ListenerOptions {
        capture,
        once,
        signal,
    })
}

fn remove_target_listener(target: &JsObject, event_type: &str, callback: &JsObject, capture: bool) {
    if let Some(mut data) = target.downcast_mut::<EventTargetData>()
        && let Some(entries) = data.listeners.get_mut(event_type)
    {
        entries.retain(|entry| {
            !(JsObject::equals(&entry.callback, callback) && entry.capture == capture)
        });
    }
}

fn attach_abort_signal(
    signal: &JsObject,
    target: &JsObject,
    event_type: &str,
    callback: &JsObject,
    capture: bool,
    context: &mut Context,
) -> JsResult<()> {
    let add_fn = signal.get(js_string!("addEventListener"), context)?;
    let Some(add_fn) = add_fn.as_object().filter(JsObject::is_callable) else {
        return Ok(());
    };
    let on_abort = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_copy_closure_with_captures(
            |_, _, (target_obj, type_js, cb_obj, cap), context| {
                let remove_fn = target_obj.get(js_string!("removeEventListener"), context)?;
                if let Some(remove_fn) = remove_fn.as_object().filter(JsObject::is_callable) {
                    let opts = ObjectInitializer::new(context)
                        .property(js_string!("capture"), *cap, Attribute::all())
                        .build();
                    let _ = remove_fn.call(
                        &target_obj.clone().into(),
                        &[type_js.clone().into(), cb_obj.clone().into(), opts.into()],
                        context,
                    );
                }
                Ok(JsValue::undefined())
            },
            (
                target.clone(),
                JsString::from(event_type),
                callback.clone(),
                capture,
            ),
        ),
    )
    .length(0)
    .build();
    let once_opts = ObjectInitializer::new(context)
        .property(js_string!("once"), true, Attribute::all())
        .build();
    add_fn.call(
        &signal.clone().into(),
        &[js_str("abort"), on_abort.into(), once_opts.into()],
        context,
    )?;
    Ok(())
}

fn add_event_listener(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let Some(callback) = args.get(1).and_then(JsValue::as_object) else {
        return Ok(JsValue::undefined());
    };
    let Some(target) = this.as_object() else {
        return Ok(JsValue::undefined());
    };
    if target.downcast_ref::<EventTargetData>().is_none() {
        return Ok(JsValue::undefined());
    }
    let options = parse_listener_options(args.get(2), context)?;
    if let Some(ref signal) = options.signal
        && signal.get(js_string!("aborted"), context)?.to_boolean()
    {
        return Ok(JsValue::undefined());
    }
    let event_type = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let added = {
        let Some(mut data) = target.downcast_mut::<EventTargetData>() else {
            return Ok(JsValue::undefined());
        };
        let next_id = data.next_id.wrapping_add(1).max(1);
        let entries = data.listeners.entry(event_type.clone()).or_default();
        if entries.iter().any(|entry| {
            JsObject::equals(&entry.callback, &callback) && entry.capture == options.capture
        }) {
            false
        } else {
            entries.push(TargetListener {
                callback: callback.clone(),
                capture: options.capture,
                once: options.once,
                id: next_id,
            });
            data.next_id = next_id;
            true
        }
    };
    if added && let Some(signal) = options.signal {
        attach_abort_signal(
            &signal,
            &target,
            &event_type,
            &callback,
            options.capture,
            context,
        )?;
    }
    Ok(JsValue::undefined())
}

fn remove_event_listener(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let Some(target) = this.as_object() else {
        return Ok(JsValue::undefined());
    };
    if target.downcast_ref::<EventTargetData>().is_none() {
        return Ok(JsValue::undefined());
    }
    let options = parse_listener_options(args.get(2), context)?;
    let event_type = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let Some(callback) = args.get(1).and_then(JsValue::as_object) else {
        return Ok(JsValue::undefined());
    };
    remove_target_listener(&target, &event_type, &callback, options.capture);
    Ok(JsValue::undefined())
}

fn listener_is_still_registered(target: &JsObject, event_type: &str, listener_id: u64) -> bool {
    target
        .downcast_ref::<EventTargetData>()
        .and_then(|data| {
            data.listeners
                .get(event_type)
                .map(|entries| entries.iter().any(|entry| entry.id == listener_id))
        })
        .unwrap_or(false)
}

fn invoke_target_listener(
    this: &JsValue,
    callback: &JsObject,
    event_value: &JsValue,
    context: &mut Context,
) {
    let outcome = if callback.is_callable() {
        callback.call(this, std::slice::from_ref(event_value), context)
    } else {
        match callback.get(js_string!("handleEvent"), context) {
            Ok(handler) => match handler.as_object().filter(JsObject::is_callable) {
                Some(handle_fn) => handle_fn.call(
                    &callback.clone().into(),
                    std::slice::from_ref(event_value),
                    context,
                ),
                None => Ok(JsValue::undefined()),
            },
            Err(err) => Err(err),
        }
    };
    if let Err(err) = outcome {
        call_report_error(&err, context);
    }
}

fn collect_dispatch_entries(
    target_obj: Option<&JsObject>,
    event_type: &str,
    context: &mut Context,
) -> JsResult<Vec<TargetListener>> {
    let mut entries = target_obj
        .and_then(|obj| {
            obj.downcast_ref::<EventTargetData>()
                .and_then(|data| data.listeners.get(event_type).cloned())
        })
        .unwrap_or_default();
    if let Some(obj) = target_obj {
        let on_prop = JsString::from(format!("on{event_type}"));
        if let Some(handler) = obj
            .get(on_prop, context)?
            .as_object()
            .filter(JsObject::is_callable)
        {
            entries.push(TargetListener {
                callback: handler,
                capture: false,
                once: false,
                id: 0,
            });
        }
    }
    Ok(entries)
}

fn dispatch_event(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let event_proto = ctx.state.borrow().protos().event.clone();
    let Some(event_obj) = args
        .first()
        .and_then(JsValue::as_object)
        .filter(|obj| is_prototype_of(&event_proto, obj))
    else {
        return Err(JsNativeError::typ()
            .with_message(
                "Failed to execute 'dispatchEvent' on 'EventTarget': parameter 1 is not of type 'Event'.",
            )
            .into());
    };
    if event_obj
        .downcast_ref::<EventRef>()
        .is_some_and(|state| state.dispatching.get())
    {
        return Err(dom_exception(
            context,
            "InvalidStateError",
            "Failed to execute 'dispatchEvent' on 'EventTarget': The event is already being dispatched.",
        ));
    }

    define_value(&event_obj, "target", this.clone(), context);
    define_value(&event_obj, "srcElement", this.clone(), context);
    define_value(&event_obj, "currentTarget", this.clone(), context);
    define_value(&event_obj, "eventPhase", JsValue::from(2), context);

    let event_type = to_rust_string(&event_obj.get(js_string!("type"), context)?, context)?;
    let target_obj = this.as_object();
    let entries = collect_dispatch_entries(target_obj.as_ref(), &event_type, context)?;

    if let Some(state) = event_obj.downcast_ref::<EventRef>() {
        state.stopped.set(false);
        state.stopped_immediate.set(false);
        state.dispatching.set(true);
    }

    let event_value: JsValue = event_obj.clone().into();
    for entry in entries {
        if entry.id != 0
            && let Some(ref obj) = target_obj
            && !listener_is_still_registered(obj, &event_type, entry.id)
        {
            continue;
        }
        if entry.once
            && let Some(ref obj) = target_obj
        {
            remove_target_listener(obj, &event_type, &entry.callback, entry.capture);
        }
        invoke_target_listener(this, &entry.callback, &event_value, context);
        if event_obj
            .downcast_ref::<EventRef>()
            .is_some_and(|state| state.stopped_immediate.get())
        {
            break;
        }
    }

    define_value(&event_obj, "currentTarget", JsValue::null(), context);
    define_value(&event_obj, "eventPhase", JsValue::from(0), context);
    let prevented = event_obj.downcast_ref::<EventRef>().is_some_and(|state| {
        state.stopped.set(false);
        state.stopped_immediate.set(false);
        state.dispatching.set(false);
        state.prevented.get()
    });
    Ok(JsValue::from(!prevented))
}

fn build_has_instance(
    event_target_ctor: JsObject,
    target_proto: JsObject,
    context: &mut Context,
) -> JsObject {
    FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_copy_closure_with_captures(
            |this, args, (ctor, proto), context| {
                let Some(value) = args.first() else {
                    return Ok(JsValue::from(false));
                };
                let Some(obj) = value.as_object() else {
                    return Ok(JsValue::from(false));
                };
                let Some(this_obj) = this.as_object() else {
                    return Ok(JsValue::from(false));
                };
                if JsObject::equals(&this_obj, ctor) {
                    if is_prototype_of(proto, &obj)
                        || JsObject::equals(&obj, &context.global_object())
                    {
                        return Ok(JsValue::from(true));
                    }
                    let node_ctor = context.global_object().get(js_string!("Node"), context)?;
                    if node_ctor.is_callable() {
                        return value.instance_of(&node_ctor, context).map(JsValue::from);
                    }
                    return Ok(JsValue::from(false));
                }
                let sub_proto = this_obj.get(js_string!("prototype"), context)?;
                let Some(sub_proto) = sub_proto.as_object() else {
                    return Ok(JsValue::from(false));
                };
                Ok(JsValue::from(is_prototype_of(&sub_proto, &obj)))
            },
            (event_target_ctor, target_proto),
        ),
    )
    .name(js_string!("[Symbol.hasInstance]"))
    .length(1)
    .build()
    .into()
}

pub(super) fn install(context: &mut Context) -> JsObject {
    let event_target_proto = JsObject::with_object_proto(context.intrinsics());
    define_method(
        &event_target_proto,
        "addEventListener",
        2,
        add_event_listener,
        context,
    );
    define_method(
        &event_target_proto,
        "removeEventListener",
        2,
        remove_event_listener,
        context,
    );
    define_method(
        &event_target_proto,
        "dispatchEvent",
        1,
        dispatch_event,
        context,
    );

    let event_target_ctor: JsObject = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_copy_closure_with_captures(
            |new_target, _, default_proto, context| {
                if new_target.is_undefined() {
                    return Err(JsNativeError::typ()
                        .with_message(
                            "Class constructor EventTarget cannot be invoked without 'new'",
                        )
                        .into());
                }
                let proto = resolve_new_target_proto(new_target, default_proto, context)?;
                Ok(JsObject::from_proto_and_data(Some(proto), EventTargetData::default()).into())
            },
            event_target_proto.clone(),
        ),
    )
    .name(js_string!("EventTarget"))
    .length(0)
    .constructor(true)
    .build()
    .into();
    wire_constructor_prototype(&event_target_ctor, &event_target_proto, context);

    let has_instance = build_has_instance(event_target_ctor.clone(), event_target_proto, context);
    event_target_ctor
        .define_property_or_throw(
            PropertyKey::from(JsSymbol::has_instance()),
            PropertyDescriptor::builder()
                .value(has_instance)
                .writable(true)
                .enumerable(false)
                .configurable(true)
                .build(),
            context,
        )
        .expect("EventTarget constructor allows defining hasInstance symbol");

    register_global(context, "EventTarget", event_target_ctor.clone().into());
    event_target_ctor
}
