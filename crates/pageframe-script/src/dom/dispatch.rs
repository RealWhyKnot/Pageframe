use boa_engine::object::JsObject;
use boa_engine::{Context, JsNativeError, JsResult, JsString, JsValue};
use pageframe_dom::NodeId;
use smallvec::SmallVec;

use super::event::EventRef;
use super::event_fields::{
    AT_TARGET, BUBBLING_PHASE, NONE, event_bubbles, event_type, set_current_target, set_phase,
    set_target,
};
use super::listeners::{cancel_if_false, handler_key, own_data_handler, resolve_inline_handler};
use super::{dom_ctx, dom_exception, node_wrapper, this_node_id};
use crate::runtime::events::report_js_error;
use crate::state::{DomCtx, Listener};

pub(crate) fn event_flag(event: &JsObject, read: fn(&EventRef) -> bool) -> bool {
    event
        .downcast_ref::<EventRef>()
        .is_some_and(|event| read(&event))
}

fn take_listeners(listeners: Option<&mut Vec<Listener>>) -> Vec<(JsObject, bool)> {
    match listeners {
        Some(listeners) => {
            let cloned = listeners
                .iter()
                .map(|listener| (listener.callback.clone(), listener.handler))
                .collect();
            listeners.retain(|listener| !listener.once);
            cloned
        }
        None => Vec::new(),
    }
}

fn with_fallback(
    mut callbacks: Vec<(JsObject, bool)>,
    object: &JsObject,
    key: &JsString,
    context: &mut Context,
) -> Vec<(JsObject, bool)> {
    if !callbacks.iter().any(|(_, handler)| *handler)
        && let Some(handler) = own_data_handler(object, key, context)
    {
        callbacks.push((handler, true));
    }
    callbacks.retain(|(callback, _)| callback.is_callable());
    callbacks
}

fn invoke(
    ctx: &DomCtx,
    context: &mut Context,
    (callback, is_handler): (JsObject, bool),
    this: &JsValue,
    event: &JsObject,
) {
    match callback.call(this, &[event.clone().into()], context) {
        Ok(result) if is_handler => cancel_if_false(&result, event, context),
        Ok(_) => {}
        Err(error) => report_js_error(ctx, context, "event listener", &error),
    }
}

pub(crate) fn dispatch_on_window(
    ctx: &DomCtx,
    context: &mut Context,
    name: &str,
    event: &JsObject,
) -> bool {
    let listeners = take_listeners(ctx.state.borrow_mut().window_listeners.get_mut(name));
    let global = context.global_object();
    let callbacks = with_fallback(listeners, &global, &handler_key(name), context);
    if callbacks.is_empty() {
        return false;
    }
    let global: JsValue = global.into();
    set_current_target(event, &global, context);
    for callback in callbacks {
        invoke(ctx, context, callback, &global, event);
        if event_flag(event, |event| event.stopped_immediate.get()) {
            break;
        }
    }
    true
}

pub(crate) fn dispatch_to_chain(
    ctx: &DomCtx,
    context: &mut Context,
    chain: &[NodeId],
    name: &str,
    bubbles: bool,
    event: &JsObject,
) -> bool {
    let mut any_called = false;
    let mut key = None;
    'chain: for (index, &node_id) in chain.iter().enumerate() {
        let listeners = {
            let mut state = ctx.state.borrow_mut();
            take_listeners(
                state
                    .node_listeners
                    .get_mut(&node_id)
                    .and_then(|map| map.get_mut(name)),
            )
        };
        let wrapper = ctx.state.borrow().node_wrappers.get(&node_id).cloned();
        let mut callbacks = match wrapper {
            Some(wrapper) => {
                let key = key.get_or_insert_with(|| handler_key(name));
                with_fallback(listeners, &wrapper, key, context)
            }
            None => listeners,
        };
        if !callbacks.iter().any(|(_, is_handler)| *is_handler)
            && let Some(handler) = resolve_inline_handler(ctx, node_id, name, context)
        {
            callbacks.push((handler, true));
        }
        if callbacks.is_empty() {
            if !bubbles {
                break;
            }
            continue;
        }
        let current_target: JsValue = node_wrapper(ctx, node_id, context).into();
        set_current_target(event, &current_target, context);
        let phase = if index == 0 {
            AT_TARGET
        } else {
            BUBBLING_PHASE
        };
        set_phase(event, phase, context);
        for callback in callbacks {
            any_called = true;
            invoke(ctx, context, callback, &current_target, event);
            if event_flag(event, |event| event.stopped_immediate.get()) {
                break 'chain;
            }
        }
        if !bubbles || event_flag(event, |event| event.stopped.get()) {
            break;
        }
    }
    any_called
}

pub(crate) type EventPath = SmallVec<[NodeId; 16]>;

pub(crate) fn event_path(ctx: &DomCtx, node_id: NodeId) -> (EventPath, bool) {
    let doc = ctx.doc.borrow();
    let root = doc.root_node().id;
    let mut chain = EventPath::new();
    let mut current = Some(node_id);
    while let Some(id) = current {
        chain.push(id);
        current = doc.get_node(id).and_then(|node| node.parent);
    }
    let connected = chain.last() == Some(&root);
    (chain, connected)
}

fn event_arg(args: &[JsValue]) -> JsResult<JsObject> {
    args.first()
        .and_then(JsValue::as_object)
        .filter(|object| object.downcast_ref::<EventRef>().is_some())
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message(
                    "Failed to execute 'dispatchEvent' on 'EventTarget': parameter 1 is not of type 'Event'.",
                )
                .into()
        })
}

fn begin(event: &JsObject, target: &JsValue, context: &mut Context) -> JsResult<(String, bool)> {
    if event_flag(event, |event| event.dispatching.get()) {
        return Err(dom_exception(
            context,
            "InvalidStateError",
            "Failed to execute 'dispatchEvent' on 'EventTarget': The event is already being dispatched.",
        ));
    }
    let name = event_type(event, context)?;
    let bubbles = event_bubbles(event, context)?;
    if let Some(state) = event.downcast_ref::<EventRef>() {
        state.stopped.set(false);
        state.stopped_immediate.set(false);
        state.dispatching.set(true);
    }
    set_target(event, target, context);
    Ok((name, bubbles))
}

fn finish(event: &JsObject, context: &mut Context) -> JsValue {
    set_current_target(event, &JsValue::null(), context);
    set_phase(event, NONE, context);
    if let Some(state) = event.downcast_ref::<EventRef>() {
        state.stopped.set(false);
        state.stopped_immediate.set(false);
        state.dispatching.set(false);
    }
    JsValue::from(!event_flag(event, |event| event.prevented.get()))
}

pub(crate) fn node_dispatch_event(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let event = event_arg(args)?;
    let (name, bubbles) = begin(&event, this, context)?;
    let (chain, connected) = event_path(&ctx, node_id);
    dispatch_to_chain(&ctx, context, &chain, &name, bubbles, &event);
    if connected && bubbles && !event_flag(&event, |event| event.stopped.get()) {
        set_phase(&event, BUBBLING_PHASE, context);
        dispatch_on_window(&ctx, context, &name, &event);
    }
    Ok(finish(&event, context))
}

pub(crate) fn window_dispatch_event(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let event = event_arg(args)?;
    let global: JsValue = context.global_object().into();
    let (name, _) = begin(&event, &global, context)?;
    set_phase(&event, AT_TARGET, context);
    dispatch_on_window(&ctx, context, &name, &event);
    Ok(finish(&event, context))
}
