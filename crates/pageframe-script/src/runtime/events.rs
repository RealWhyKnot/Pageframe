//! Event dispatch, window listeners, and uncaught exception reporting.

use boa_engine::object::JsObject;
use boa_engine::{Context, JsError, JsResult, JsString, JsValue, js_string};
use pageframe_dom::{BaseDocument, NodeId};
use pageframe_traits::events::{DomEvent, DomEventData, EventState};

use super::ScriptRuntime;
use crate::dom::dispatch::{dispatch_at_window, dispatch_on_window, dispatch_to_chain, event_path};
use crate::dom::event::{EventInit, EventRef, create_event, create_event_for_dom_event};
use crate::dom::event_fields::{BUBBLING_PHASE, set_current_target, set_phase};
use crate::dom::{dom_ctx, js_str, node_wrapper};
use crate::state::{DomCtx, Listener};

/// Report an unhandled JavaScript error: record it in the runtime state for the
/// embedder to collect via
/// [`ScriptDocument::take_js_errors`](crate::ScriptDocument::take_js_errors),
/// then fire an `error` event at the window (the HTML "report an exception"
/// steps) so that `window.onerror` / `addEventListener("error")` handlers
/// observe it.
pub(crate) fn report_js_error(ctx: &DomCtx, context: &mut Context, what: &str, error: &JsError) {
    let (already_dispatching, admitted) = {
        let mut state = ctx.state.borrow_mut();
        state.record_error(format!("Uncaught JS error in {what}: {error}"));
        (
            std::mem::replace(&mut state.dispatching_error_event, true),
            state.js_logs.admit(web_time::Instant::now()),
        )
    };
    if let Some(suppressed) = admitted {
        tracing::error!(suppressed, "Uncaught JS error in {what}: {error}");
    }
    if already_dispatching {
        return;
    }
    dispatch_error_event(ctx, context, error);
    ctx.state.borrow_mut().dispatching_error_event = false;
}

/// Fire an `ErrorEvent`-shaped `error` event at the window for an uncaught
/// exception. Exceptions thrown by the handlers themselves are recorded (via
/// [`report_js_error`]) but do not fire further `error` events.
fn dispatch_error_event(ctx: &DomCtx, context: &mut Context, error: &JsError) {
    let listeners: Vec<Listener> = {
        let mut state = ctx.state.borrow_mut();
        match state.window_listeners.get_mut("error") {
            Some(listeners) => {
                let cloned = listeners.clone();
                listeners.retain(|listener| !listener.once);
                cloned
            }
            None => Vec::new(),
        }
    };
    let global_object = context.global_object();
    let fallback = if listeners.iter().any(|listener| listener.handler) {
        None
    } else {
        crate::dom::listeners::own_data_handler(&global_object, &js_string!("onerror"), context)
    };
    if listeners.is_empty() && fallback.is_none() {
        return;
    }

    let global: JsValue = global_object.into();
    let event_obj = create_event(
        ctx,
        "error",
        EventInit {
            bubbles: false,
            cancelable: true,
        },
        &global,
    );
    set_current_target(&event_obj, &global, context);
    let error_value = error
        .clone()
        .into_opaque(context)
        .unwrap_or_else(|_| js_str(&error.to_string()));
    let message = error_value
        .as_object()
        .and_then(|obj| obj.get(js_string!("message"), context).ok())
        .filter(JsValue::is_string)
        .unwrap_or_else(|| js_str(&error.to_string()));
    crate::dom::define_value(&event_obj, "message", message.clone(), context);
    crate::dom::define_value(&event_obj, "filename", js_str(""), context);
    crate::dom::define_value(&event_obj, "lineno", JsValue::from(0), context);
    crate::dom::define_value(&event_obj, "colno", JsValue::from(0), context);
    crate::dom::define_value(&event_obj, "error", error_value.clone(), context);

    let handler_args = [
        message,
        js_str(""),
        JsValue::from(0),
        JsValue::from(0),
        error_value,
    ];
    let event_args = [event_obj.into()];
    let calls = listeners
        .into_iter()
        .map(|listener| (listener.callback, listener.handler))
        .chain(fallback.map(|handler| (handler, true)));
    for (callback, is_handler) in calls {
        if !callback.is_callable() {
            continue;
        }
        let args: &[JsValue] = if is_handler {
            &handler_args
        } else {
            &event_args
        };
        if let Err(error) = callback.call(&global, args, context) {
            report_js_error(ctx, context, "error event listener", &error);
        }
    }
}

pub(crate) fn fragment_link(doc: &BaseDocument, chain: &[NodeId]) -> Option<String> {
    let href = chain.iter().find_map(|node_id| {
        let element = doc.get_node(*node_id)?.element_data()?;
        let local = &element.name.local;
        if *local != pageframe_dom::local_name!("a") && *local != pageframe_dom::local_name!("area")
        {
            return None;
        }
        element
            .attr(pageframe_dom::local_name!("href"))
            .map(str::to_string)
    })?;
    href.contains('#').then_some(href)
}

impl ScriptRuntime {
    /// Install the `<body onload="...">` attribute (if any) as the window's
    /// `load` event handler, per the HTML spec (event handler attributes on
    /// `<body>` apply to the window). Handlers assigned to `window.onload` by
    /// scripts take precedence.
    pub(crate) fn install_body_onload_attribute(&mut self) {
        let code: Option<String> = {
            let doc = self.ctx.doc.borrow();
            let mut stack = vec![doc.root_node().id];
            let mut code = None;
            while let Some(node_id) = stack.pop() {
                let Some(node) = doc.get_node(node_id) else {
                    continue;
                };
                if let Some(element) = node.element_data()
                    && element.name.local == pageframe_dom::local_name!("body")
                {
                    code = element
                        .attr(pageframe_dom::local_name!("onload"))
                        .map(str::to_string);
                    break;
                }
                stack.extend(node.children.iter().rev().copied());
            }
            code
        };
        let Some(code) = code else { return };

        // Don't override a handler assigned via `window.onload = ...`
        let already_set = self
            .context
            .global_object()
            .get(js_string!("onload"), &mut self.context)
            .ok()
            .and_then(|value| value.as_object())
            .is_some_and(|obj| obj.is_callable());
        if already_set {
            return;
        }

        let script = format!("window.onload = function (event) {{\n{code}\n}};");
        self.eval_internal(&script, "<body onload attribute>");
    }

    /// Dispatch a Pageframe DOM event to JavaScript event listeners registered on
    /// the nodes in `chain` (which is ordered target-first).
    ///
    /// Returns `true` if any listener was invoked.
    pub(crate) fn dispatch_dom_event(
        &mut self,
        chain: &[NodeId],
        event: &DomEvent,
        event_state: &mut EventState,
    ) -> bool {
        let name = event.name();
        let page = self.scrolled_page(event).map(|page| [page]);
        let bubbles = event.bubbles || page.is_some();
        let path;
        let is_captured = self.ctx.state.borrow().captured_events.contains(name);
        let chain: &[NodeId] = match &page {
            Some(page) => page,
            None if is_captured && !bubbles => {
                path = event_path(&self.ctx, event.target).0;
                &path
            }
            None => chain,
        };
        let mut any_called = self.dispatch_event_inner(
            chain,
            name,
            bubbles,
            |ctx, target, context| {
                create_event_for_dom_event(
                    ctx,
                    &event.data,
                    EventInit {
                        bubbles,
                        cancelable: event.cancelable,
                    },
                    target,
                    context,
                )
            },
            event_state,
        );

        // Browsers fire a `change` event after `input` events on checkbox/radio
        // inputs. Pageframe only generates `input` events, so synthesise the `change`
        // event here.
        if matches!(event.data, DomEventData::Input(_))
            && self.target_is_checkbox_or_radio(event.target)
        {
            let mut change_state = EventState::default();
            any_called |= self.dispatch_event_inner(
                chain,
                "change",
                true,
                |ctx, target, _| create_event(ctx, "change", EventInit::BUBBLES, target),
                &mut change_state,
            );
            if change_state.redraw_is_requested() {
                event_state.request_redraw();
            }
        }

        if any_called {
            self.run_jobs("event microtasks");
        }

        if matches!(event.data, DomEventData::Click(_)) && !event_state.is_cancelled() {
            let fragment = {
                let doc = self.ctx.doc.borrow();
                fragment_link(&doc, chain)
            };
            if let Some(href) = fragment {
                let _ = super::bootstrap::ensure_lazy_module(
                    &self.ctx,
                    super::bootstrap::MOD_LOCATION,
                    &mut self.context,
                );
                crate::ipc::call_hook(
                    self,
                    "__pageframe_follow_fragment",
                    &[JsString::from(href).into()],
                );
            }
        }

        any_called
    }

    fn target_is_checkbox_or_radio(&self, node_id: NodeId) -> bool {
        let doc = self.ctx.doc.borrow();
        doc.get_node(node_id)
            .and_then(|node| node.element_data())
            .is_some_and(|element| {
                element.name.local == pageframe_dom::local_name!("input")
                    && matches!(element.input_type().as_deref(), Some("checkbox" | "radio"))
            })
    }

    fn scrolled_page(&self, event: &DomEvent) -> Option<NodeId> {
        if !matches!(
            event.data,
            DomEventData::Scroll(_) | DomEventData::ScrollEnd(_)
        ) {
            return None;
        }
        let doc = self.ctx.doc.borrow();
        let is_page = doc.try_root_element()?.id == event.target;
        is_page.then(|| doc.root_node().id)
    }

    /// Dispatch an event named `name` along `chain`, using `make_event` to lazily
    /// construct the JS event object. Returns `true` if any listener was invoked.
    fn dispatch_event_inner(
        &mut self,
        chain: &[NodeId],
        name: &str,
        bubbles: bool,
        make_event: impl FnOnce(&DomCtx, &JsValue, &mut Context) -> JsObject,
        event_state: &mut EventState,
    ) -> bool {
        let ctx = self.ctx.clone();
        let context = &mut self.context;
        let on_name = JsString::from(format!("on{name}"));

        // Fast path: bail if no listener of this type could possibly be registered
        let may_have_listeners = {
            let state = ctx.state.borrow();
            let registry_hit = chain.iter().any(|node_id| {
                state
                    .node_listeners
                    .get(node_id)
                    .and_then(|map| map.get(name))
                    .is_some_and(|listeners| !listeners.is_empty())
            }) || state
                .window_listeners
                .get(name)
                .is_some_and(|listeners| !listeners.is_empty());
            // `on<event>` handlers can only exist on nodes that script has touched
            // (i.e. nodes with a cached wrapper)
            let wrapper_hit = chain
                .iter()
                .any(|node_id| state.node_wrappers.contains_key(node_id));
            registry_hit || wrapper_hit
        };
        let inline_attr_hit = !may_have_listeners && {
            let doc = ctx.doc.borrow();
            chain
                .iter()
                .any(|node_id| crate::dom::listeners::has_inline_attr(&doc, *node_id, name))
        };
        let window_handler = !may_have_listeners
            && !inline_attr_hit
            && context
                .global_object()
                .get(on_name, context)
                .is_ok_and(|handler| handler.is_callable());
        if !may_have_listeners && !inline_attr_hit && !window_handler {
            return false;
        }

        let target: JsValue = node_wrapper(&ctx, chain[0], context).into();
        let event_obj = make_event(&ctx, &target, context);

        // `window.event`: the event being dispatched is readable from the global
        // object for the duration of the dispatch, for listeners written against
        // the old IE-style API (`window.event.keyCode`) rather than the argument.
        let window = context.global_object();
        let previous_event = window
            .get(JsString::from("event"), context)
            .unwrap_or(JsValue::undefined());
        crate::dom::define_value(&window, "event", event_obj.clone().into(), context);
        let event_ref = |event_obj: &JsObject, read_fn: &dyn Fn(&EventRef) -> bool| -> bool {
            event_obj
                .downcast_ref::<EventRef>()
                .is_some_and(|event| read_fn(&event))
        };

        let mut any_called = dispatch_to_chain(&ctx, context, chain, name, bubbles, &event_obj);
        if bubbles && !event_ref(&event_obj, &|event| event.stopped.get()) {
            set_phase(&event_obj, BUBBLING_PHASE, context);
            any_called |= dispatch_on_window(&ctx, context, name, &event_obj);
        }

        let restore_event = |context: &mut Context| {
            let window = context.global_object();
            crate::dom::define_value(&window, "event", previous_event.clone(), context);
        };

        set_current_target(&event_obj, &JsValue::null(), context);
        restore_event(context);

        // Feed `preventDefault` / `stopPropagation` back into Pageframe
        if event_ref(&event_obj, &|event| event.prevented.get()) {
            event_state.prevent_default();
        }
        if event_ref(&event_obj, &|event| event.stopped.get()) {
            event_state.stop_propagation();
        }
        if any_called {
            event_state.request_redraw();
        }

        any_called
    }

    /// Dispatch a simple event (e.g. `DOMContentLoaded`) targeting the document node
    pub(crate) fn dispatch_document_event(&mut self, name: &str) -> bool {
        let root_id = self.ctx.doc.borrow().root_node().id;
        let mut event_state = EventState::default();
        let ran = self.dispatch_event_inner(
            &[root_id],
            name,
            true,
            |ctx, target, _| create_event(ctx, name, EventInit::BUBBLES, target),
            &mut event_state,
        );
        if ran {
            self.run_jobs("event microtasks");
        }
        ran
    }

    /// Dispatch a simple event (e.g. `load`) targeting the window
    pub(crate) fn dispatch_window_event(&mut self, name: &str) -> bool {
        let ctx = self.ctx.clone();
        let context = &mut self.context;
        let global: JsValue = context.global_object().into();
        let event_obj = create_event(&ctx, name, EventInit::PLAIN, &global);
        let any_called = dispatch_at_window(&ctx, context, name, &event_obj);
        if any_called {
            self.run_jobs("event microtasks");
        }
        any_called
    }
}

pub(super) fn window_add_event_listener(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let event_type =
        crate::dom::to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let Some(callback) = args
        .get(1)
        .and_then(JsValue::as_object)
        .filter(JsObject::is_callable)
    else {
        return Ok(JsValue::undefined());
    };

    let (capture, once) = crate::dom::listeners::listener_options(args, context)?;
    let mut state = ctx.state.borrow_mut();
    if capture && !state.captured_events.contains(&event_type) {
        state.captured_events.insert(event_type.clone());
    }
    let listeners = state.window_listeners.entry(event_type).or_default();
    if !listeners.iter().any(|listener| {
        !listener.handler
            && JsObject::equals(&listener.callback, &callback)
            && listener.capture == capture
    }) {
        listeners.push(Listener {
            callback,
            capture,
            once,
            handler: false,
        });
    }
    Ok(JsValue::undefined())
}

pub(super) fn window_remove_event_listener(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let event_type =
        crate::dom::to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let Some(callback) = args.get(1).and_then(JsValue::as_object) else {
        return Ok(JsValue::undefined());
    };
    let (capture, _) = crate::dom::listeners::listener_options(args, context)?;

    let mut state = ctx.state.borrow_mut();
    if let Some(listeners) = state.window_listeners.get_mut(&event_type) {
        listeners.retain(|listener| {
            listener.handler
                || !(JsObject::equals(&listener.callback, &callback) && listener.capture == capture)
        });
    }
    Ok(JsValue::undefined())
}
