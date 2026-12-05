use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::{PropertyDescriptor, PropertyKey};
use boa_engine::value::JsValue;
use boa_engine::{Context, JsNativeError, JsResult, JsString, NativeFunction, Source, js_string};
use pageframe_dom::{BaseDocument, NodeId};

use super::{dom_ctx, node_id_of_value, this_node_id, to_rust_string};
use crate::runtime::events::report_js_error;
use crate::state::{DomCtx, Listener};

#[derive(Clone, Copy)]
pub(crate) struct EventHandlerSpec {
    pub event: &'static str,
    pub prop: &'static str,
    pub getter_name: &'static str,
    pub setter_name: &'static str,
}

macro_rules! on_event {
    ($name:literal) => {
        EventHandlerSpec {
            event: $name,
            prop: concat!("on", $name),
            getter_name: concat!("get on", $name),
            setter_name: concat!("set on", $name),
        }
    };
}

/// Event types for which `on<event>` IDL-style properties are defined on both
/// `Node.prototype` and `window`. Frameworks (e.g. Preact) use `'onclick' in dom`
/// checks to infer the correct casing of event names, so these need to be present.
pub(crate) const SHARED_ON_EVENT_SPECS: &[EventHandlerSpec] = &[
    on_event!("click"),
    on_event!("dblclick"),
    on_event!("contextmenu"),
    on_event!("mousedown"),
    on_event!("mouseup"),
    on_event!("mousemove"),
    on_event!("mouseenter"),
    on_event!("mouseleave"),
    on_event!("mouseover"),
    on_event!("mouseout"),
    on_event!("pointerdown"),
    on_event!("pointerup"),
    on_event!("pointermove"),
    on_event!("pointercancel"),
    on_event!("pointerenter"),
    on_event!("pointerleave"),
    on_event!("pointerover"),
    on_event!("pointerout"),
    on_event!("touchstart"),
    on_event!("touchmove"),
    on_event!("touchend"),
    on_event!("touchcancel"),
    on_event!("keydown"),
    on_event!("keyup"),
    on_event!("keypress"),
    on_event!("input"),
    on_event!("change"),
    on_event!("focus"),
    on_event!("blur"),
    on_event!("focusin"),
    on_event!("focusout"),
    on_event!("submit"),
    on_event!("scroll"),
    on_event!("wheel"),
    on_event!("load"),
    on_event!("error"),
    on_event!("abort"),
    on_event!("close"),
    on_event!("cancel"),
    on_event!("toggle"),
    on_event!("gotpointercapture"),
    on_event!("lostpointercapture"),
    on_event!("loadstart"),
    on_event!("progress"),
    on_event!("suspend"),
    on_event!("emptied"),
    on_event!("stalled"),
    on_event!("loadedmetadata"),
    on_event!("loadeddata"),
    on_event!("canplay"),
    on_event!("canplaythrough"),
    on_event!("playing"),
    on_event!("waiting"),
    on_event!("seeking"),
    on_event!("seeked"),
    on_event!("ended"),
    on_event!("durationchange"),
    on_event!("timeupdate"),
    on_event!("play"),
    on_event!("pause"),
    on_event!("ratechange"),
    on_event!("resize"),
    on_event!("volumechange"),
];

/// Window-only event handler properties (not present on `Node.prototype`).
pub(crate) const WINDOW_ONLY_EVENT_SPECS: &[EventHandlerSpec] = &[
    on_event!("afterprint"),
    on_event!("beforeprint"),
    on_event!("beforeunload"),
    on_event!("hashchange"),
    on_event!("languagechange"),
    on_event!("message"),
    on_event!("messageerror"),
    on_event!("offline"),
    on_event!("online"),
    on_event!("pagehide"),
    on_event!("pageshow"),
    on_event!("popstate"),
    on_event!("rejectionhandled"),
    on_event!("storage"),
    on_event!("unhandledrejection"),
    on_event!("unload"),
];

/// Event handler IDL attributes on `<body>` / `<frameset>` elements that are
/// aliases for the corresponding window event handlers, per the HTML spec.
pub(crate) const WINDOW_REFLECTING_BODY_SPECS: &[EventHandlerSpec] = &[
    on_event!("afterprint"),
    on_event!("beforeprint"),
    on_event!("beforeunload"),
    on_event!("blur"),
    on_event!("error"),
    on_event!("focus"),
    on_event!("hashchange"),
    on_event!("languagechange"),
    on_event!("load"),
    on_event!("message"),
    on_event!("messageerror"),
    on_event!("offline"),
    on_event!("online"),
    on_event!("pagehide"),
    on_event!("pageshow"),
    on_event!("popstate"),
    on_event!("rejectionhandled"),
    on_event!("resize"),
    on_event!("scroll"),
    on_event!("storage"),
    on_event!("unhandledrejection"),
    on_event!("unload"),
];

fn listener_options(args: &[JsValue], context: &mut Context) -> JsResult<(bool, bool)> {
    match args.get(2) {
        Some(value) if value.is_object() => {
            let options = value.as_object().expect("checked object");
            Ok((
                options.get(js_string!("capture"), context)?.to_boolean(),
                options.get(js_string!("once"), context)?.to_boolean(),
            ))
        }
        Some(options) => Ok((options.to_boolean(), false)),
        None => Ok((false, false)),
    }
}

pub(crate) fn add_event_listener(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let event_type = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let Some(callback) = args.get(1).and_then(JsValue::as_object) else {
        return Ok(JsValue::undefined());
    };
    if !callback.is_callable() {
        return Ok(JsValue::undefined());
    }
    let (capture, once) = listener_options(args, context)?;
    let mut state = ctx.state.borrow_mut();
    let listeners = state
        .node_listeners
        .entry(node_id)
        .or_default()
        .entry(event_type)
        .or_default();
    let duplicate = listeners.iter().any(|listener| {
        !listener.handler
            && JsObject::equals(&listener.callback, &callback)
            && listener.capture == capture
    });
    if !duplicate {
        listeners.push(Listener {
            callback,
            capture,
            once,
            handler: false,
        });
    }
    Ok(JsValue::undefined())
}

pub(crate) fn remove_event_listener(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let event_type = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let Some(callback) = args.get(1).and_then(JsValue::as_object) else {
        return Ok(JsValue::undefined());
    };
    let (capture, _) = listener_options(args, context)?;
    let mut state = ctx.state.borrow_mut();
    if let Some(listeners) = state
        .node_listeners
        .get_mut(&node_id)
        .and_then(|map| map.get_mut(&event_type))
    {
        listeners.retain(|listener| {
            listener.handler
                || !(JsObject::equals(&listener.callback, &callback) && listener.capture == capture)
        });
    }
    Ok(JsValue::undefined())
}

#[derive(Clone, Copy)]
enum ResolvedOwner {
    Node(NodeId),
    Window,
}

fn resolve_shared_owner(this: &JsValue, context: &Context) -> JsResult<ResolvedOwner> {
    if let Some(node_id) = node_id_of_value(this) {
        return Ok(ResolvedOwner::Node(node_id));
    }
    let is_window = this.is_undefined()
        || this
            .as_object()
            .is_some_and(|obj| JsObject::equals(&obj, &context.global_object()));
    if is_window {
        return Ok(ResolvedOwner::Window);
    }
    Err(JsNativeError::typ()
        .with_message("`this` is not a DOM node")
        .into())
}

fn read_handler(
    ctx: &DomCtx,
    owner: ResolvedOwner,
    name: &'static str,
    context: &mut Context,
) -> JsValue {
    let existing = {
        let state = ctx.state.borrow();
        let map = match owner {
            ResolvedOwner::Window => Some(&state.window_listeners),
            ResolvedOwner::Node(node_id) => state.node_listeners.get(&node_id),
        };
        map.and_then(|map| map.get(name))
            .and_then(|listeners| listeners.iter().find(|listener| listener.handler))
            .map(|listener| listener.callback.clone())
    };
    if let Some(callback) = existing {
        return callback.into();
    }
    if let ResolvedOwner::Node(node_id) = owner
        && let Some(handler) = resolve_inline_handler(ctx, node_id, name, context)
    {
        return handler.into();
    }
    JsValue::null()
}

fn write_handler(ctx: &DomCtx, owner: ResolvedOwner, name: &'static str, value: Option<JsObject>) {
    let mut state = ctx.state.borrow_mut();
    let is_some = value.is_some();
    let map = match owner {
        ResolvedOwner::Window => &mut state.window_listeners,
        ResolvedOwner::Node(node_id) => state.node_listeners.entry(node_id).or_default(),
    };
    let listeners = map.entry(name.to_string()).or_default();
    let slot = listeners.iter_mut().find(|listener| listener.handler);
    match (slot, value) {
        (Some(slot), Some(callback)) => slot.callback = callback,
        (None, Some(callback)) => listeners.push(Listener {
            callback,
            capture: false,
            once: false,
            handler: true,
        }),
        (_, None) => listeners.retain(|listener| !listener.handler),
    }
    if let ResolvedOwner::Node(node_id) = owner {
        if is_some {
            if let Some(cleared) = state.cleared_inline_handlers.get_mut(&node_id) {
                cleared.remove(name);
                if cleared.is_empty() {
                    state.cleared_inline_handlers.remove(&node_id);
                }
            }
        } else {
            state
                .cleared_inline_handlers
                .entry(node_id)
                .or_default()
                .insert(name.to_string());
        }
    }
}

/// Clear any cached handler and inline-suppression marker for `(node_id, event_name)`
/// when the corresponding `on<event>` HTML attribute is added, updated, or removed.
pub(crate) fn invalidate_inline_handler(ctx: &DomCtx, node_id: NodeId, event_name: &str) {
    let mut state = ctx.state.borrow_mut();
    if let Some(listeners) = state
        .node_listeners
        .get_mut(&node_id)
        .and_then(|map| map.get_mut(event_name))
    {
        listeners.retain(|listener| !listener.handler);
    }
    if let Some(cleared) = state.cleared_inline_handlers.get_mut(&node_id) {
        cleared.remove(event_name);
        if cleared.is_empty() {
            state.cleared_inline_handlers.remove(&node_id);
        }
    }
}

/// Install shared `on<event>` accessors on both `node_proto` and `window`,
/// creating each getter/setter pair only once to minimize startup GC objects.
pub(crate) fn install_shared_handler_accessors(
    node_proto: &JsObject,
    window: &JsObject,
    context: &mut Context,
) {
    for spec in SHARED_ON_EVENT_SPECS {
        let name = spec.event;
        let getter = FunctionObjectBuilder::new(
            context.realm(),
            NativeFunction::from_copy_closure(move |this, _, context| {
                let ctx = dom_ctx(context)?;
                let owner = resolve_shared_owner(this, context)?;
                Ok(read_handler(&ctx, owner, name, context))
            }),
        )
        .name(JsString::from(spec.getter_name))
        .length(0)
        .build();
        let setter = FunctionObjectBuilder::new(
            context.realm(),
            NativeFunction::from_copy_closure(move |this, args, context| {
                let ctx = dom_ctx(context)?;
                let owner = resolve_shared_owner(this, context)?;
                let value = args
                    .first()
                    .and_then(JsValue::as_object)
                    .filter(JsObject::is_callable);
                write_handler(&ctx, owner, name, value);
                Ok(JsValue::undefined())
            }),
        )
        .name(JsString::from(spec.setter_name))
        .length(1)
        .build();
        let key = PropertyKey::from(JsString::from(spec.prop));
        let descriptor = PropertyDescriptor::builder()
            .get(getter)
            .set(setter)
            .enumerable(true)
            .configurable(true)
            .build();
        node_proto
            .define_property_or_throw(key.clone(), descriptor.clone(), context)
            .expect("failed to define node event handler accessor");
        window
            .define_property_or_throw(key, descriptor, context)
            .expect("failed to define window event handler accessor");
    }

    for spec in WINDOW_ONLY_EVENT_SPECS {
        let name = spec.event;
        let getter = FunctionObjectBuilder::new(
            context.realm(),
            NativeFunction::from_copy_closure(move |_, _, context| {
                let ctx = dom_ctx(context)?;
                Ok(read_handler(&ctx, ResolvedOwner::Window, name, context))
            }),
        )
        .name(JsString::from(spec.getter_name))
        .length(0)
        .build();
        let setter = FunctionObjectBuilder::new(
            context.realm(),
            NativeFunction::from_copy_closure(move |_, args, context| {
                let ctx = dom_ctx(context)?;
                let value = args
                    .first()
                    .and_then(JsValue::as_object)
                    .filter(JsObject::is_callable);
                write_handler(&ctx, ResolvedOwner::Window, name, value);
                Ok(JsValue::undefined())
            }),
        )
        .name(JsString::from(spec.setter_name))
        .length(1)
        .build();
        window
            .define_property_or_throw(
                PropertyKey::from(JsString::from(spec.prop)),
                PropertyDescriptor::builder()
                    .get(getter)
                    .set(setter)
                    .enumerable(true)
                    .configurable(true)
                    .build(),
                context,
            )
            .expect("failed to define window event handler accessor");
    }
}

/// Returns `true` if `node_id` is an element with an inline `on<name>` HTML attribute.
pub(crate) fn has_inline_attr(doc: &BaseDocument, node_id: NodeId, name: &str) -> bool {
    doc.get_node(node_id)
        .and_then(pageframe_dom::Node::element_data)
        .is_some_and(|element| {
            element
                .attrs()
                .iter()
                .any(|attr| attr.name.local.strip_prefix("on") == Some(name))
        })
}

/// Compile and cache an element's inline `on<name>="..."` HTML attribute,
/// returning `None` if no attribute exists, compilation failed, or the slot
/// was explicitly cleared via `element.on<name> = null`.
pub(crate) fn resolve_inline_handler(
    ctx: &DomCtx,
    node_id: NodeId,
    name: &str,
    context: &mut Context,
) -> Option<JsObject> {
    let is_cleared = ctx
        .state
        .borrow()
        .cleared_inline_handlers
        .get(&node_id)
        .is_some_and(|cleared| cleared.contains(name));
    if is_cleared {
        return None;
    }
    let handler = compile_inline_attr(ctx, node_id, name, context)?;
    let mut state = ctx.state.borrow_mut();
    let listeners = state
        .node_listeners
        .entry(node_id)
        .or_default()
        .entry(name.to_string())
        .or_default();
    if let Some(existing) = listeners.iter().find(|listener| listener.handler) {
        return Some(existing.callback.clone());
    }
    listeners.push(Listener {
        callback: handler.clone(),
        capture: false,
        once: false,
        handler: true,
    });
    Some(handler)
}

/// Compile an element's inline `on<name>="..."` HTML attribute into a callable
/// function `function (event) { ... }`, if present.
fn compile_inline_attr(
    ctx: &DomCtx,
    node_id: NodeId,
    name: &str,
    context: &mut Context,
) -> Option<JsObject> {
    let code = {
        let doc = ctx.doc.borrow();
        let element = doc.get_node(node_id)?.element_data()?;
        element
            .attrs()
            .iter()
            .find(|attr| attr.name.local.strip_prefix("on") == Some(name))
            .map(|attr| attr.value.clone())
    }?;
    let source = format!("(function (event) {{\n{code}\n}})");
    match context.eval(Source::from_bytes(&source)) {
        Ok(value) => value.as_object().filter(JsObject::is_callable),
        Err(error) => {
            report_js_error(ctx, context, "inline event handler", &error);
            None
        }
    }
}

pub(crate) fn own_data_handler(
    object: &JsObject,
    name: &str,
    context: &mut Context,
) -> Option<JsObject> {
    let key = JsString::from(format!("on{name}"));
    if !object.has_own_property(key.clone(), context).ok()? {
        return None;
    }
    let constructor = context.intrinsics().constructors().object().constructor();
    let describe = constructor
        .get(js_string!("getOwnPropertyDescriptor"), context)
        .ok()?
        .as_object()
        .filter(JsObject::is_callable)?;
    let descriptor = describe
        .call(
            &constructor.into(),
            &[object.clone().into(), key.into()],
            context,
        )
        .ok()?
        .as_object()?;
    if !descriptor
        .has_own_property(js_string!("value"), context)
        .ok()?
    {
        return None;
    }
    descriptor
        .get(js_string!("value"), context)
        .ok()?
        .as_object()
        .filter(JsObject::is_callable)
}

pub(crate) fn cancel_if_false(result: &JsValue, event: &JsObject, context: &mut Context) {
    if result.as_boolean() != Some(false) {
        return;
    }
    let Ok(prevent) = event.get(js_string!("preventDefault"), context) else {
        return;
    };
    if let Some(prevent) = prevent.as_object().filter(JsObject::is_callable) {
        let _ = prevent.call(&event.clone().into(), &[], context);
    }
}
