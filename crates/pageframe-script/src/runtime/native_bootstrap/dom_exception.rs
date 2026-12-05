use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::{PropertyDescriptor, PropertyKey};
use boa_engine::{Context, JsNativeError, JsResult, JsValue, NativeFunction, js_string};

use super::{define_enumerable_data, register_global, wire_constructor_prototype};
use crate::dom::dom_ctx;
use crate::state::DomCtx;

const LEGACY_CODE_CONSTANTS: [(&str, u32); 25] = [
    ("INDEX_SIZE_ERR", 1),
    ("DOMSTRING_SIZE_ERR", 2),
    ("HIERARCHY_REQUEST_ERR", 3),
    ("WRONG_DOCUMENT_ERR", 4),
    ("INVALID_CHARACTER_ERR", 5),
    ("NO_DATA_ALLOWED_ERR", 6),
    ("NO_MODIFICATION_ALLOWED_ERR", 7),
    ("NOT_FOUND_ERR", 8),
    ("NOT_SUPPORTED_ERR", 9),
    ("INUSE_ATTRIBUTE_ERR", 10),
    ("INVALID_STATE_ERR", 11),
    ("SYNTAX_ERR", 12),
    ("INVALID_MODIFICATION_ERR", 13),
    ("NAMESPACE_ERR", 14),
    ("INVALID_ACCESS_ERR", 15),
    ("VALIDATION_ERR", 16),
    ("TYPE_MISMATCH_ERR", 17),
    ("SECURITY_ERR", 18),
    ("NETWORK_ERR", 19),
    ("ABORT_ERR", 20),
    ("URL_MISMATCH_ERR", 21),
    ("QUOTA_EXCEEDED_ERR", 22),
    ("TIMEOUT_ERR", 23),
    ("INVALID_NODE_TYPE_ERR", 24),
    ("DATA_CLONE_ERR", 25),
];

fn dom_exception_code(name: &str) -> u32 {
    match name {
        "IndexSizeError" => 1,
        "HierarchyRequestError" => 3,
        "WrongDocumentError" => 4,
        "InvalidCharacterError" => 5,
        "NoModificationAllowedError" => 7,
        "NotFoundError" => 8,
        "NotSupportedError" => 9,
        "InUseAttributeError" => 10,
        "InvalidStateError" => 11,
        "SyntaxError" => 12,
        "InvalidModificationError" => 13,
        "NamespaceError" => 14,
        "InvalidAccessError" => 15,
        "TypeMismatchError" => 17,
        "SecurityError" => 18,
        "NetworkError" => 19,
        "AbortError" => 20,
        "URLMismatchError" => 21,
        "QuotaExceededError" => 22,
        "TimeoutError" => 23,
        "InvalidNodeTypeError" => 24,
        "DataCloneError" => 25,
        _ => 0,
    }
}

fn dom_exception_ctor(
    new_target: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    if new_target.is_undefined() {
        return Err(JsNativeError::typ()
            .with_message("Class constructor DOMException cannot be invoked without 'new'")
            .into());
    }
    let message = match args.first() {
        Some(value) if !value.is_undefined() => value.to_string(context)?,
        _ => js_string!(""),
    };
    let name = match args.get(1) {
        Some(value) if !value.is_undefined() => value.to_string(context)?,
        _ => js_string!("Error"),
    };
    let fallback_ctor = dom_ctx(context)
        .ok()
        .and_then(|ctx| ctx.state.borrow().dom_exception_ctor.clone());
    let target_ctor = match new_target.as_object() {
        Some(ctor) if ctor.get(js_string!("prototype"), context)?.is_object() => Some(ctor),
        _ => fallback_ctor,
    };
    let error_ctor = context.intrinsics().constructors().error().constructor();
    let instance = error_ctor.construct(&[message.into()], target_ctor.as_ref(), context)?;
    instance.define_property_or_throw(
        PropertyKey::from(js_string!("name")),
        PropertyDescriptor::builder()
            .value(name)
            .writable(true)
            .enumerable(true)
            .configurable(true)
            .build(),
        context,
    )?;
    Ok(instance.into())
}

fn get_code(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let target = this.to_object(context)?;
    let name_value = target.get(js_string!("name"), context)?;
    let code = name_value
        .as_string()
        .map_or(0, |name| dom_exception_code(&name.to_std_string_lossy()));
    Ok(JsValue::from(code))
}

pub(super) fn install(ctx: &DomCtx, context: &mut Context) {
    let error_ctor = context.intrinsics().constructors().error().constructor();
    let error_proto = context.intrinsics().constructors().error().prototype();

    let proto = JsObject::with_null_proto();
    proto.set_prototype(Some(error_proto));

    let ctor: JsObject = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(dom_exception_ctor),
    )
    .name(js_string!("DOMException"))
    .length(0)
    .constructor(true)
    .build()
    .into();
    ctor.set_prototype(Some(error_ctor));

    wire_constructor_prototype(&ctor, &proto, context);

    let code_getter =
        FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(get_code))
            .name(js_string!("get code"))
            .length(0)
            .build();
    proto
        .define_property_or_throw(
            PropertyKey::from(js_string!("code")),
            PropertyDescriptor::builder()
                .get(code_getter)
                .enumerable(false)
                .configurable(true)
                .build(),
            context,
        )
        .expect("DOMException prototype allows defining code getter");

    for (const_name, code) in LEGACY_CODE_CONSTANTS {
        define_enumerable_data(&ctor, const_name, JsValue::from(code), context);
        define_enumerable_data(&proto, const_name, JsValue::from(code), context);
    }

    ctx.state.borrow_mut().dom_exception_ctor = Some(ctor.clone());
    register_global(context, "DOMException", ctor.into());
}
