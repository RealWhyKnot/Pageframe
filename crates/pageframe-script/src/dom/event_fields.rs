use boa_engine::object::JsObject;
use boa_engine::{Context, JsResult, JsString, JsValue, js_string};

use super::event::{EventInit, EventRef};
use super::{NativeFnPtr, define_accessor, define_value};

pub(crate) const NONE: u8 = 0;
pub(crate) const AT_TARGET: u8 = 2;
pub(crate) const CAPTURING_PHASE: u8 = 1;
pub(crate) const BUBBLING_PHASE: u8 = 3;

const GETTERS: [(&str, NativeFnPtr); 10] = [
    ("type", |this, _, _| Ok(read(this, event_type_value))),
    ("target", |this, _, _| Ok(read(this, target_value))),
    ("srcElement", |this, _, _| Ok(read(this, target_value))),
    ("currentTarget", |this, _, _| {
        Ok(read(this, |state| state.current_target.borrow().clone()))
    }),
    ("eventPhase", |this, _, _| {
        Ok(read(this, |state| JsValue::from(state.event_phase.get())))
    }),
    ("bubbles", |this, _, _| {
        Ok(read(this, |state| JsValue::from(state.bubbles.get())))
    }),
    ("cancelable", |this, _, _| {
        Ok(read(this, |state| {
            JsValue::from(state.cancelable_attr.get())
        }))
    }),
    ("composed", |this, _, _| {
        Ok(read(this, |state| JsValue::from(state.composed.get())))
    }),
    ("isTrusted", |this, _, _| {
        Ok(read(this, |state| JsValue::from(state.is_trusted.get())))
    }),
    ("timeStamp", |this, _, _| {
        Ok(read(this, |state| JsValue::from(state.time_stamp.get())))
    }),
];

pub(crate) fn init_event_field_accessors(proto: &JsObject, context: &mut Context) {
    for (name, getter) in GETTERS {
        define_accessor(proto, name, Some(getter), None, context);
    }
}

fn read(this: &JsValue, read_fn: impl FnOnce(&EventRef) -> JsValue) -> JsValue {
    this.as_object()
        .and_then(|obj| obj.downcast_ref::<EventRef>().map(|state| read_fn(&state)))
        .unwrap_or_default()
}

fn event_type_value(state: &EventRef) -> JsValue {
    JsValue::from(state.event_type.borrow().clone())
}

fn target_value(state: &EventRef) -> JsValue {
    state.target.borrow().clone()
}

pub(crate) fn set_target(event: &JsObject, target: &JsValue, context: &mut Context) {
    if let Some(state) = event.downcast_ref::<EventRef>() {
        *state.target.borrow_mut() = target.clone();
        return;
    }
    define_value(event, "target", target.clone(), context);
    define_value(event, "srcElement", target.clone(), context);
}

pub(crate) fn set_current_target(event: &JsObject, target: &JsValue, context: &mut Context) {
    if let Some(state) = event.downcast_ref::<EventRef>() {
        *state.current_target.borrow_mut() = target.clone();
        return;
    }
    define_value(event, "currentTarget", target.clone(), context);
}

pub(crate) fn set_phase(event: &JsObject, phase: u8, context: &mut Context) {
    if let Some(state) = event.downcast_ref::<EventRef>() {
        state.event_phase.set(phase);
        return;
    }
    define_value(event, "eventPhase", JsValue::from(phase), context);
}

pub(crate) fn set_composed(event: &JsObject, composed: bool) {
    if let Some(state) = event.downcast_ref::<EventRef>() {
        state.composed.set(composed);
    }
}

pub(crate) fn event_type(event: &JsObject, context: &mut Context) -> JsResult<String> {
    if let Some(state) = event.downcast_ref::<EventRef>() {
        return Ok(state.event_type.borrow().to_std_string_lossy());
    }
    Ok(event
        .get(js_string!("type"), context)?
        .to_string(context)?
        .to_std_string_lossy())
}

pub(crate) fn event_bubbles(event: &JsObject, context: &mut Context) -> JsResult<bool> {
    if let Some(state) = event.downcast_ref::<EventRef>() {
        return Ok(state.bubbles.get());
    }
    Ok(event.get(js_string!("bubbles"), context)?.to_boolean())
}

pub(crate) fn init_fields(event: &JsObject, event_type: &JsString, init: EventInit) -> bool {
    let Some(state) = event.downcast_ref::<EventRef>() else {
        return false;
    };
    *state.event_type.borrow_mut() = event_type.clone();
    state.bubbles.set(init.bubbles);
    state.cancelable_attr.set(init.cancelable);
    state.cancelable.set(init.cancelable);
    true
}
