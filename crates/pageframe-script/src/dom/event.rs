//! JS `Event` objects dispatched to script event listeners.

use std::cell::{Cell, RefCell};

use boa_engine::object::JsObject;
use boa_engine::value::JsValue;
use boa_engine::{Context, Finalize, JsData, JsResult, JsString, Trace};
use boa_gc::GcRefCell;
use keyboard_types::{Location, Modifiers};
use pageframe_traits::events::{
    DomEventData, MouseEventButton, PageframeFocusEvent, PageframeKeyEvent, PageframePointerEvent,
    PageframeWheelDelta,
};

use super::{define_accessor, define_method, define_value, js_str, node_wrapper, to_rust_string};
use crate::convert::to_f64;
use crate::state::DomCtx;

/// Native data attached to JS `Event` objects. Tracks the flags set by
/// `preventDefault` / `stopPropagation` so they can be read back after dispatch.
#[derive(Trace, Finalize, JsData)]
pub(crate) struct EventRef {
    #[unsafe_ignore_trace]
    pub prevented: Cell<bool>,
    #[unsafe_ignore_trace]
    pub stopped: Cell<bool>,
    #[unsafe_ignore_trace]
    pub stopped_immediate: Cell<bool>,
    #[unsafe_ignore_trace]
    pub cancelable: Cell<bool>,
    #[unsafe_ignore_trace]
    pub dispatching: Cell<bool>,
    #[unsafe_ignore_trace]
    pub event_type: RefCell<JsString>,
    #[unsafe_ignore_trace]
    pub bubbles: Cell<bool>,
    #[unsafe_ignore_trace]
    pub cancelable_attr: Cell<bool>,
    #[unsafe_ignore_trace]
    pub composed: Cell<bool>,
    #[unsafe_ignore_trace]
    pub is_trusted: Cell<bool>,
    #[unsafe_ignore_trace]
    pub event_phase: Cell<u8>,
    #[unsafe_ignore_trace]
    pub time_stamp: Cell<f64>,
    pub target: GcRefCell<JsValue>,
    pub current_target: GcRefCell<JsValue>,
}

impl EventRef {
    fn new(event_type: JsString, init: EventInit, target: &JsValue, time_stamp: f64) -> Self {
        Self {
            prevented: Cell::new(false),
            stopped: Cell::new(false),
            stopped_immediate: Cell::new(false),
            cancelable: Cell::new(true),
            dispatching: Cell::new(false),
            event_type: RefCell::new(event_type),
            bubbles: Cell::new(init.bubbles),
            cancelable_attr: Cell::new(init.cancelable),
            composed: Cell::new(false),
            is_trusted: Cell::new(true),
            event_phase: Cell::new(super::event_fields::AT_TARGET),
            time_stamp: Cell::new(time_stamp),
            target: GcRefCell::new(target.clone()),
            current_target: GcRefCell::new(JsValue::null()),
        }
    }
}

pub(crate) fn init_event_proto(proto: &JsObject, context: &mut Context) {
    super::event_fields::init_event_field_accessors(proto, context);
    define_method(
        proto,
        "preventDefault",
        0,
        |this, _, _| Ok(prevent_default(this)),
        context,
    );
    define_method(
        proto,
        "stopPropagation",
        0,
        |this, _, _| Ok(stop_propagation(this)),
        context,
    );
    define_method(proto, "composedPath", 0, composed_path, context);
    define_accessor(
        proto,
        "cancelBubble",
        Some(|this, _, _| Ok(cancel_bubble(this))),
        Some(|this, args, _| Ok(set_cancel_bubble(this, args))),
        context,
    );
    define_accessor(
        proto,
        "returnValue",
        Some(|this, _, _| Ok(return_value(this))),
        Some(|this, args, _| Ok(set_return_value(this, args))),
        context,
    );
    define_method(
        proto,
        "stopImmediatePropagation",
        0,
        |this, _, _| Ok(stop_immediate_propagation(this)),
        context,
    );
    define_accessor(
        proto,
        "defaultPrevented",
        Some(|this, _, _| Ok(default_prevented(this))),
        None,
        context,
    );
    // `Event.getModifierState(key)`. React's synthetic keyboard/mouse events
    // call `nativeEvent.getModifierState(...)`; without it, dispatching a
    // key/mouse event into React throws "not a callable function". Reads back
    // the event's own `ctrlKey`/`shiftKey`/`altKey`/`metaKey` fields.
    define_method(proto, "getModifierState", 1, get_modifier_state, context);
}

fn get_modifier_state(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let key = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let prop = match key.as_str() {
        "Control" => "ctrlKey",
        "Shift" => "shiftKey",
        "Alt" => "altKey",
        "Meta" => "metaKey",
        _ => return Ok(JsValue::from(false)),
    };
    let state = this
        .as_object()
        .and_then(|obj| obj.get(boa_engine::JsString::from(prop), context).ok())
        .as_ref()
        .is_some_and(JsValue::to_boolean);
    Ok(JsValue::from(state))
}

fn event_ref<T>(this: &JsValue, read_fn: impl FnOnce(&EventRef) -> T) -> Option<T> {
    this.as_object()
        .and_then(|obj| obj.downcast_ref::<EventRef>().map(|event| read_fn(&event)))
}

fn prevent_default(this: &JsValue) -> JsValue {
    event_ref(this, |event| {
        if event.cancelable.get() {
            event.prevented.set(true);
        }
    });
    JsValue::undefined()
}

fn cancel_bubble(this: &JsValue) -> JsValue {
    JsValue::from(event_ref(this, |event| event.stopped.get()).unwrap_or(false))
}

fn set_cancel_bubble(this: &JsValue, args: &[JsValue]) -> JsValue {
    if args.first().is_some_and(JsValue::to_boolean) {
        event_ref(this, |event| event.stopped.set(true));
    }
    JsValue::undefined()
}

fn return_value(this: &JsValue) -> JsValue {
    JsValue::from(!event_ref(this, |event| event.prevented.get()).unwrap_or(false))
}

fn set_return_value(this: &JsValue, args: &[JsValue]) -> JsValue {
    if !args.first().is_some_and(JsValue::to_boolean) {
        prevent_default(this);
    }
    JsValue::undefined()
}

fn composed_path(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    use boa_engine::object::builtins::JsArray;
    let Some(event) = this.as_object() else {
        return Ok(JsArray::new(context)?.into());
    };
    let current = event.get(boa_engine::js_string!("currentTarget"), context)?;
    let target = event.get(boa_engine::js_string!("target"), context)?;
    if current.is_null_or_undefined() {
        return Ok(JsArray::new(context)?.into());
    }
    let ctx = super::dom_ctx(context)?;
    let mut path: Vec<JsValue> = Vec::new();
    match super::node_id_of_value(&target) {
        Some(node_id) => {
            let (chain, connected) = super::dispatch::event_path(&ctx, node_id);
            for id in chain {
                path.push(super::node_wrapper(&ctx, id, context).into());
            }
            if connected {
                path.push(context.global_object().into());
            }
        }
        None => path.push(target),
    }
    Ok(JsArray::from_iter(path, context).into())
}

pub(crate) fn adopt_interface(event: &JsObject, name: &str, context: &mut Context) {
    let proto = context
        .global_object()
        .get(boa_engine::JsString::from(name), context)
        .ok()
        .and_then(|iface| iface.as_object())
        .and_then(|iface| iface.get(boa_engine::js_string!("prototype"), context).ok())
        .and_then(|proto| proto.as_object());
    if let Some(proto) = proto {
        event.set_prototype(Some(proto));
    }
}

fn stop_propagation(this: &JsValue) -> JsValue {
    event_ref(this, |event| event.stopped.set(true));
    JsValue::undefined()
}

fn stop_immediate_propagation(this: &JsValue) -> JsValue {
    event_ref(this, |event| {
        event.stopped.set(true);
        event.stopped_immediate.set(true);
    });
    JsValue::undefined()
}

fn default_prevented(this: &JsValue) -> JsValue {
    JsValue::from(event_ref(this, |event| event.prevented.get()).unwrap_or(false))
}

#[derive(Clone, Copy)]
pub(crate) struct EventInit {
    pub(crate) bubbles: bool,
    pub(crate) cancelable: bool,
}

impl EventInit {
    pub(crate) const BUBBLES: Self = Self {
        bubbles: true,
        cancelable: false,
    };
    pub(crate) const PLAIN: Self = Self {
        bubbles: false,
        cancelable: false,
    };
}

pub(crate) fn create_event(
    ctx: &DomCtx,
    event_type: impl Into<JsString>,
    init: EventInit,
    target: &JsValue,
) -> JsObject {
    let (proto, time_stamp) = {
        let state = ctx.state.borrow();
        (state.protos().event.clone(), state.high_res_now())
    };
    let data = EventRef::new(event_type.into(), init, target, time_stamp);
    JsObject::from_proto_and_data(Some(proto), data)
}

pub(super) fn add_modifiers(event: &JsObject, mods: Modifiers, context: &mut Context) {
    define_value(
        event,
        "ctrlKey",
        JsValue::from(mods.contains(Modifiers::CONTROL)),
        context,
    );
    define_value(
        event,
        "shiftKey",
        JsValue::from(mods.contains(Modifiers::SHIFT)),
        context,
    );
    define_value(
        event,
        "altKey",
        JsValue::from(mods.contains(Modifiers::ALT)),
        context,
    );
    define_value(
        event,
        "metaKey",
        JsValue::from(mods.contains(Modifiers::META)),
        context,
    );
}

fn add_pointer_fields(event: &JsObject, data: &PageframePointerEvent, context: &mut Context) {
    define_value(
        event,
        "clientX",
        JsValue::from(f64::from(data.client_x())),
        context,
    );
    define_value(
        event,
        "clientY",
        JsValue::from(f64::from(data.client_y())),
        context,
    );
    define_value(
        event,
        "x",
        JsValue::from(f64::from(data.client_x())),
        context,
    );
    define_value(
        event,
        "y",
        JsValue::from(f64::from(data.client_y())),
        context,
    );
    define_value(
        event,
        "pageX",
        JsValue::from(f64::from(data.page_x())),
        context,
    );
    define_value(
        event,
        "pageY",
        JsValue::from(f64::from(data.page_y())),
        context,
    );
    define_value(
        event,
        "screenX",
        JsValue::from(f64::from(data.screen_x())),
        context,
    );
    define_value(
        event,
        "screenY",
        JsValue::from(f64::from(data.screen_y())),
        context,
    );
    define_value(
        event,
        "offsetX",
        JsValue::from(f64::from(data.element_x())),
        context,
    );
    define_value(
        event,
        "offsetY",
        JsValue::from(f64::from(data.element_y())),
        context,
    );
    define_value(
        event,
        "button",
        JsValue::from(button_number(data.button)),
        context,
    );
    define_value(
        event,
        "buttons",
        JsValue::from(data.buttons.bits()),
        context,
    );
    define_value(event, "detail", JsValue::from(1), context);
    add_modifiers(event, data.mods, context);
}

fn button_number(button: MouseEventButton) -> u8 {
    match button {
        MouseEventButton::Main => 0,
        MouseEventButton::Auxiliary => 1,
        MouseEventButton::Secondary => 2,
        MouseEventButton::Fourth => 3,
        MouseEventButton::Fifth => 4,
    }
}

fn location_number(location: Location) -> u32 {
    match location {
        Location::Standard => 0,
        Location::Left => 1,
        Location::Right => 2,
        Location::Numpad => 3,
    }
}

fn add_key_fields(event: &JsObject, data: &PageframeKeyEvent, context: &mut Context) {
    define_value(event, "key", js_str(&data.key.to_string()), context);
    define_value(event, "code", js_str(&data.code.to_string()), context);
    define_value(
        event,
        "location",
        JsValue::from(location_number(data.location)),
        context,
    );
    define_value(
        event,
        "repeat",
        JsValue::from(data.is_auto_repeating),
        context,
    );
    define_value(
        event,
        "isComposing",
        JsValue::from(data.is_composing),
        context,
    );
    add_modifiers(event, data.modifiers, context);
}

/// Create a JS event object for a Pageframe [`DomEventData`], populating
/// type-specific fields (mouse coordinates, key names, etc)
pub(crate) fn create_event_for_dom_event(
    ctx: &DomCtx,
    data: &DomEventData,
    init: EventInit,
    target: &JsValue,
    context: &mut Context,
) -> JsObject {
    let event = create_event(ctx, data.name(), init, target);
    let iface = interface_name(data);
    if iface != "Event" {
        let _ = crate::runtime::bootstrap::ensure_lazy_module(
            ctx,
            crate::runtime::bootstrap::MOD_EVENTS_EXT,
            context,
        );
    }
    adopt_interface(&event, iface, context);
    if let Some(pointer) = pointer_event_data(data) {
        add_pointer_identity(&event, pointer, context);
    }

    match data {
        DomEventData::PointerMove(pointer)
        | DomEventData::PointerDown(pointer)
        | DomEventData::PointerUp(pointer)
        | DomEventData::PointerCancel(pointer)
        | DomEventData::PointerEnter(pointer)
        | DomEventData::PointerLeave(pointer)
        | DomEventData::PointerOver(pointer)
        | DomEventData::PointerOut(pointer)
        | DomEventData::MouseMove(pointer)
        | DomEventData::MouseDown(pointer)
        | DomEventData::MouseUp(pointer)
        | DomEventData::MouseEnter(pointer)
        | DomEventData::MouseLeave(pointer)
        | DomEventData::MouseOver(pointer)
        | DomEventData::MouseOut(pointer)
        | DomEventData::TouchStart(pointer)
        | DomEventData::TouchMove(pointer)
        | DomEventData::TouchEnd(pointer)
        | DomEventData::TouchCancel(pointer)
        | DomEventData::Click(pointer)
        | DomEventData::ContextMenu(pointer)
        | DomEventData::DoubleClick(pointer) => {
            add_pointer_fields(&event, pointer, context);
        }

        DomEventData::KeyPress(key) | DomEventData::KeyDown(key) | DomEventData::KeyUp(key) => {
            add_key_fields(&event, key, context);
        }

        DomEventData::Focus(focus)
        | DomEventData::Blur(focus)
        | DomEventData::FocusIn(focus)
        | DomEventData::FocusOut(focus) => {
            if let Some(related) = related_target(ctx, focus, context) {
                define_value(&event, "relatedTarget", related, context);
            }
            super::event_fields::set_composed(&event, true);
        }

        DomEventData::Wheel(wheel) => {
            let (delta_x, delta_y, delta_mode) = match wheel.delta {
                PageframeWheelDelta::Lines(dx, dy) => (dx, dy, 1),
                PageframeWheelDelta::Pixels(dx, dy) => (dx, dy, 0),
            };
            define_value(&event, "deltaX", JsValue::from(delta_x), context);
            define_value(&event, "deltaY", JsValue::from(delta_y), context);
            define_value(&event, "deltaZ", JsValue::from(0.0), context);
            define_value(&event, "deltaMode", JsValue::from(delta_mode), context);
            add_modifiers(&event, wheel.mods, context);
        }

        DomEventData::Input(input) => {
            define_value(&event, "data", js_str(&input.value), context);
            define_value(&event, "inputType", js_str("insertText"), context);
            super::event_fields::set_composed(&event, true);
        }

        DomEventData::BeforeToggle(toggle) | DomEventData::Toggle(toggle) => {
            define_value(
                &event,
                "oldState",
                js_str(toggle.old_state.as_str()),
                context,
            );
            define_value(
                &event,
                "newState",
                js_str(toggle.new_state.as_str()),
                context,
            );
        }

        DomEventData::DragEnter(drag)
        | DomEventData::DragOver(drag)
        | DomEventData::DragLeave(drag)
        | DomEventData::Drop(drag) => {
            super::drag::add_drag_fields(ctx, &event, drag, context);
        }

        _ => {}
    }

    event
}

fn interface_name(data: &DomEventData) -> &'static str {
    match data {
        DomEventData::PointerMove(_)
        | DomEventData::PointerDown(_)
        | DomEventData::PointerUp(_)
        | DomEventData::PointerCancel(_)
        | DomEventData::PointerEnter(_)
        | DomEventData::PointerLeave(_)
        | DomEventData::PointerOver(_)
        | DomEventData::PointerOut(_)
        | DomEventData::Click(_)
        | DomEventData::ContextMenu(_) => "PointerEvent",
        DomEventData::MouseMove(_)
        | DomEventData::MouseDown(_)
        | DomEventData::MouseUp(_)
        | DomEventData::MouseEnter(_)
        | DomEventData::MouseLeave(_)
        | DomEventData::MouseOver(_)
        | DomEventData::MouseOut(_)
        | DomEventData::DoubleClick(_) => "MouseEvent",
        DomEventData::TouchStart(_)
        | DomEventData::TouchMove(_)
        | DomEventData::TouchEnd(_)
        | DomEventData::TouchCancel(_) => "TouchEvent",
        DomEventData::Wheel(_) => "WheelEvent",
        DomEventData::KeyPress(_) | DomEventData::KeyDown(_) | DomEventData::KeyUp(_) => {
            "KeyboardEvent"
        }
        DomEventData::Input(_) => "InputEvent",
        DomEventData::Ime(_) => "CompositionEvent",
        DomEventData::Focus(_)
        | DomEventData::Blur(_)
        | DomEventData::FocusIn(_)
        | DomEventData::FocusOut(_) => "FocusEvent",
        DomEventData::BeforeToggle(_) | DomEventData::Toggle(_) => "ToggleEvent",
        DomEventData::DragEnter(_)
        | DomEventData::DragOver(_)
        | DomEventData::DragLeave(_)
        | DomEventData::Drop(_) => "DragEvent",
        DomEventData::Scroll(_)
        | DomEventData::ScrollEnd(_)
        | DomEventData::Change(_)
        | DomEventData::Cancel
        | DomEventData::Close
        | DomEventData::AppleStandardKeybinding(_) => "Event",
    }
}

fn related_target(
    ctx: &DomCtx,
    focus: &PageframeFocusEvent,
    context: &mut Context,
) -> Option<JsValue> {
    let id = focus.related_target?;
    ctx.doc.borrow().get_node(id)?;
    Some(node_wrapper(ctx, id, context).into())
}

fn pointer_event_data(data: &DomEventData) -> Option<&PageframePointerEvent> {
    match data {
        DomEventData::PointerMove(pointer)
        | DomEventData::PointerDown(pointer)
        | DomEventData::PointerUp(pointer)
        | DomEventData::PointerCancel(pointer)
        | DomEventData::PointerEnter(pointer)
        | DomEventData::PointerLeave(pointer)
        | DomEventData::PointerOver(pointer)
        | DomEventData::PointerOut(pointer)
        | DomEventData::Click(pointer)
        | DomEventData::ContextMenu(pointer) => Some(pointer),
        _ => None,
    }
}

fn add_pointer_identity(event: &JsObject, data: &PageframePointerEvent, context: &mut Context) {
    use pageframe_traits::events::PageframePointerId;
    let (id, kind) = match data.id {
        PageframePointerId::Mouse => (1.0, "mouse"),
        PageframePointerId::Pen => (2.0, "pen"),
        PageframePointerId::Finger(finger) => (to_f64(finger) + 3.0, "touch"),
    };
    define_value(event, "pointerId", JsValue::from(id), context);
    define_value(event, "pointerType", js_str(kind), context);
    define_value(event, "isPrimary", JsValue::from(data.is_primary), context);
    define_value(event, "width", JsValue::from(1), context);
    define_value(event, "height", JsValue::from(1), context);
    define_value(
        event,
        "pressure",
        JsValue::from(data.details.pressure),
        context,
    );
    define_value(
        event,
        "tiltX",
        JsValue::from(i32::from(data.details.tilt_x)),
        context,
    );
    define_value(
        event,
        "tiltY",
        JsValue::from(i32::from(data.details.tilt_y)),
        context,
    );
    define_value(
        event,
        "twist",
        JsValue::from(u32::from(data.details.twist)),
        context,
    );
}
