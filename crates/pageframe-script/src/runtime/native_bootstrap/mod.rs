use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::{Attribute, PropertyDescriptor, PropertyKey};
use boa_engine::{
    Context, JsError, JsNativeError, JsResult, JsString, JsValue, NativeFunction, js_string,
};

use crate::dom::js_str;
use crate::state::DomCtx;

mod class_list;
mod dataset;
mod dom_exception;
mod element_interfaces;
mod event_target;
pub(crate) mod events;
mod interfaces;
pub(crate) mod ipc;
pub(crate) mod lazy;
mod lazy_proto;
mod lazy_tables;

pub(super) fn install(ctx: &DomCtx, context: &mut Context) {
    events::install(ctx, context);
    dom_exception::install(ctx, context);
    interfaces::install(ctx, context);
    class_list::install(ctx, context);
    dataset::install(ctx, context);
    element_interfaces::install(ctx, context);
    ipc::install(context);
    lazy::install(ctx, context);
}

pub(super) fn register_global(context: &mut Context, name: &str, value: JsValue) {
    context
        .register_global_property(
            JsString::from(name),
            value,
            Attribute::WRITABLE.union(Attribute::CONFIGURABLE),
        )
        .expect("global property registration succeeds on extensible global object");
}

fn illegal_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Err(JsNativeError::typ()
        .with_message("Illegal constructor")
        .into())
}

pub(super) fn wire_constructor_prototype(ctor: &JsObject, proto: &JsObject, context: &mut Context) {
    ctor.define_property_or_throw(
        PropertyKey::from(js_string!("prototype")),
        PropertyDescriptor::builder()
            .value(proto.clone())
            .writable(true)
            .enumerable(false)
            .configurable(false)
            .build(),
        context,
    )
    .expect("fresh constructor allows defining prototype property");
    proto
        .define_property_or_throw(
            PropertyKey::from(js_string!("constructor")),
            PropertyDescriptor::builder()
                .value(ctor.clone())
                .writable(true)
                .enumerable(false)
                .configurable(true)
                .build(),
            context,
        )
        .expect("fresh prototype allows defining constructor property");
}

pub(super) fn make_illegal_constructor(
    name: &str,
    proto: &JsObject,
    context: &mut Context,
) -> JsObject {
    let iface: JsObject = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(illegal_constructor),
    )
    .name(JsString::from(name))
    .length(0)
    .constructor(true)
    .build()
    .into();
    wire_constructor_prototype(&iface, proto, context);
    iface
}

pub(super) fn define_enumerable_const(
    target: &JsObject,
    name: &str,
    value: JsValue,
    context: &mut Context,
) {
    target
        .define_property_or_throw(
            PropertyKey::from(JsString::from(name)),
            PropertyDescriptor::builder()
                .value(value)
                .writable(false)
                .enumerable(true)
                .configurable(false)
                .build(),
            context,
        )
        .expect("bootstrap target object allows defining constant property");
}

pub(super) fn define_enumerable_data(
    target: &JsObject,
    name: &str,
    value: JsValue,
    context: &mut Context,
) {
    target
        .define_property_or_throw(
            PropertyKey::from(JsString::from(name)),
            PropertyDescriptor::builder()
                .value(value)
                .writable(true)
                .enumerable(true)
                .configurable(true)
                .build(),
            context,
        )
        .expect("bootstrap target object allows defining data property");
}

pub(super) fn define_readonly_enumerable(
    target: &JsObject,
    name: &str,
    value: JsValue,
    context: &mut Context,
) -> JsResult<()> {
    target.define_property_or_throw(
        PropertyKey::from(JsString::from(name)),
        PropertyDescriptor::builder()
            .value(value)
            .writable(false)
            .enumerable(true)
            .configurable(true)
            .build(),
        context,
    )?;
    Ok(())
}

pub(super) fn is_prototype_of(proto: &JsObject, candidate: &JsObject) -> bool {
    let mut current = candidate.prototype();
    while let Some(next) = current {
        if JsObject::equals(&next, proto) {
            return true;
        }
        current = next.prototype();
    }
    false
}

pub(super) fn resolve_new_target_proto(
    new_target: &JsValue,
    default_proto: &JsObject,
    context: &mut Context,
) -> JsResult<JsObject> {
    if let Some(ctor) = new_target.as_object()
        && let Some(proto) = ctor.get(js_string!("prototype"), context)?.as_object()
    {
        return Ok(proto);
    }
    Ok(default_proto.clone())
}

pub(super) fn call_report_error(error: &JsError, context: &mut Context) {
    let Ok(report_fn) = context
        .global_object()
        .get(js_string!("reportError"), context)
    else {
        return;
    };
    let Some(report_fn) = report_fn.as_object().filter(JsObject::is_callable) else {
        return;
    };
    let opaque = error
        .clone()
        .into_opaque(context)
        .unwrap_or_else(|_| js_str(&error.to_string()));
    let _ = report_fn.call(&JsValue::undefined(), &[opaque], context);
}
