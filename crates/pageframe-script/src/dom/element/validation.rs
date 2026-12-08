use boa_engine::object::builtins::JsRegExp;
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::{PropertyDescriptor, PropertyKey};
use boa_engine::{
    Context, Finalize, JsData, JsNativeError, JsResult, JsString, JsValue, NativeFunction, Trace,
    js_string,
};
use pageframe_dom::{BaseDocument, ElementData, NodeId, PatternCheck, ValidityFlags, local_name};

use crate::dom::{
    define_accessor, define_method, dom_ctx, js_str, node_wrapper, this_node_id, to_rust_string,
};
use crate::state::DomCtx;

#[derive(Trace, Finalize, JsData)]
struct ValidityRef {
    #[unsafe_ignore_trace]
    node_id: NodeId,
}

const VALIDITY_GETTERS: [(&str, ValidityFlags); 10] = [
    ("valueMissing", ValidityFlags::VALUE_MISSING),
    ("typeMismatch", ValidityFlags::TYPE_MISMATCH),
    ("patternMismatch", ValidityFlags::PATTERN_MISMATCH),
    ("tooLong", ValidityFlags::TOO_LONG),
    ("tooShort", ValidityFlags::TOO_SHORT),
    ("rangeUnderflow", ValidityFlags::RANGE_UNDERFLOW),
    ("rangeOverflow", ValidityFlags::RANGE_OVERFLOW),
    ("stepMismatch", ValidityFlags::STEP_MISMATCH),
    ("badInput", ValidityFlags::BAD_INPUT),
    ("customError", ValidityFlags::CUSTOM_ERROR),
];

pub(super) fn init_control_validation(proto: &JsObject, context: &mut Context) {
    define_accessor(
        proto,
        "willValidate",
        Some(get_will_validate),
        None,
        context,
    );
    define_accessor(proto, "validity", Some(get_validity), None, context);
    define_accessor(
        proto,
        "validationMessage",
        Some(get_validation_message),
        None,
        context,
    );
    define_method(proto, "setCustomValidity", 1, set_custom_validity, context);
    define_method(proto, "checkValidity", 0, check_validity, context);
    define_method(proto, "reportValidity", 0, check_validity, context);
}

pub(super) fn init_form_validation(proto: &JsObject, context: &mut Context) {
    define_method(proto, "checkValidity", 0, form_check_validity, context);
    define_method(proto, "reportValidity", 0, form_check_validity, context);
}

fn validation_target(this: &JsValue, context: &mut Context) -> JsResult<Option<NodeId>> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let has_api = ctx.doc.borrow().has_validation_api(node_id);
    Ok(has_api.then_some(node_id))
}

fn pattern_values(check: &PatternCheck<'_>) -> Vec<String> {
    if check.multiple {
        check
            .value
            .split(',')
            .map(|entry| entry.trim_ascii().to_owned())
            .collect()
    } else {
        vec![check.value.to_owned()]
    }
}

fn pattern_mismatch(pattern: &str, values: &[String], context: &mut Context) -> JsResult<bool> {
    let source = js_str(&format!("^(?:{pattern})$"));
    let Some(regexp) = ["v", "u"]
        .into_iter()
        .find_map(|flags| JsRegExp::new(source.clone(), js_str(flags), context).ok())
    else {
        return Ok(false);
    };
    for value in values {
        if !regexp.test(js_str(value), context)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn element_flags(node_id: NodeId, context: &mut Context) -> JsResult<ValidityFlags> {
    let ctx = dom_ctx(context)?;
    let (mut flags, pattern) = {
        let doc = ctx.doc.borrow();
        let pattern = doc
            .pattern_check(node_id)
            .map(|check| (check.pattern.to_owned(), pattern_values(&check)));
        (doc.validity_flags(node_id), pattern)
    };
    if let Some((pattern, values)) = pattern
        && pattern_mismatch(&pattern, &values, context)?
    {
        flags |= ValidityFlags::PATTERN_MISMATCH;
    }
    Ok(flags)
}

fn validity_proto(ctx: &DomCtx, context: &mut Context) -> JsObject {
    let cached = ctx.state.borrow().validity_state_proto.clone();
    if let Some(proto) = cached {
        return proto;
    }
    let proto = JsObject::with_object_proto(context.intrinsics());
    for (name, flag) in VALIDITY_GETTERS {
        define_flag_getter(&proto, name, Some(flag), context);
    }
    define_flag_getter(&proto, "valid", None, context);
    proto
        .define_property_or_throw(
            PropertyKey::from(boa_engine::JsSymbol::to_string_tag()),
            PropertyDescriptor::builder()
                .value(js_string!("ValidityState"))
                .writable(false)
                .enumerable(false)
                .configurable(true)
                .build(),
            context,
        )
        .expect("ValidityState prototype allows defining its tag");
    ctx.state.borrow_mut().validity_state_proto = Some(proto.clone());
    proto
}

fn define_flag_getter(
    proto: &JsObject,
    name: &str,
    flag: Option<ValidityFlags>,
    context: &mut Context,
) {
    let getter = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_copy_closure(move |this, _, context| {
            let node_id = this
                .as_object()
                .and_then(|object| {
                    object
                        .downcast_ref::<ValidityRef>()
                        .map(|data| data.node_id)
                })
                .ok_or_else(|| JsNativeError::typ().with_message("Illegal invocation"))?;
            let flags = element_flags(node_id, context)?;
            Ok(JsValue::from(
                flag.map_or(flags.is_empty(), |flag| flags.intersects(flag)),
            ))
        }),
    )
    .name(JsString::from(format!("get {name}")))
    .length(0)
    .build();
    proto
        .define_property_or_throw(
            PropertyKey::from(JsString::from(name)),
            PropertyDescriptor::builder()
                .get(getter)
                .enumerable(true)
                .configurable(true)
                .build(),
            context,
        )
        .expect("ValidityState prototype allows defining getters");
}

fn get_validity(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let Some(node_id) = validation_target(this, context)? else {
        return Ok(JsValue::undefined());
    };
    let ctx = dom_ctx(context)?;
    let proto = validity_proto(&ctx, context);
    Ok(JsObject::from_proto_and_data(Some(proto), ValidityRef { node_id }).into())
}

fn get_will_validate(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let Some(node_id) = validation_target(this, context)? else {
        return Ok(JsValue::undefined());
    };
    let ctx = dom_ctx(context)?;
    Ok(JsValue::from(ctx.doc.borrow().will_validate(node_id)))
}

fn get_validation_message(
    this: &JsValue,
    _: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let Some(node_id) = validation_target(this, context)? else {
        return Ok(JsValue::undefined());
    };
    let ctx = dom_ctx(context)?;
    let will_validate = ctx.doc.borrow().will_validate(node_id);
    if !will_validate {
        return Ok(js_str(""));
    }
    let flags = element_flags(node_id, context)?;
    let message = {
        let doc = ctx.doc.borrow();
        if flags.contains(ValidityFlags::CUSTOM_ERROR) {
            doc.custom_validity(node_id).to_owned()
        } else {
            doc.get_node(node_id)
                .and_then(pageframe_dom::Node::element_data)
                .map_or_default(|element| standard_message(element, flags))
        }
    };
    Ok(js_str(&message))
}

fn characters(count: usize) -> String {
    if count == 1 {
        "1 character".to_owned()
    } else {
        format!("{count} characters")
    }
}

fn value_missing_message(element: &ElementData) -> &'static str {
    if element.name.local == local_name!("select") {
        return "Please select an item in the list.";
    }
    match element.input_type().as_deref() {
        Some("checkbox") => "Please check this box if you want to proceed.",
        Some("radio") => "Please select one of these options.",
        Some("file") => "Please select a file.",
        _ => "Please fill out this field.",
    }
}

fn standard_message(element: &ElementData, flags: ValidityFlags) -> String {
    let attr = |name: pageframe_dom::LocalName| element.attr(name).unwrap_or_default().trim_ascii();
    let length = element
        .text_input_data()
        .map_or(0, |input| input.value().encode_utf16().count());
    if flags.contains(ValidityFlags::VALUE_MISSING) {
        return value_missing_message(element).to_owned();
    }
    if flags.contains(ValidityFlags::TYPE_MISMATCH) {
        return if element.input_type().as_deref() == Some("url") {
            "Please enter a URL.".to_owned()
        } else {
            "Please enter an email address.".to_owned()
        };
    }
    if flags.contains(ValidityFlags::BAD_INPUT) {
        return "Please enter a number.".to_owned();
    }
    if flags.contains(ValidityFlags::PATTERN_MISMATCH) {
        return "Please match the requested format.".to_owned();
    }
    if flags.contains(ValidityFlags::TOO_LONG) {
        return format!(
            "Please shorten this text to {} or less (you are currently using {}).",
            characters(attr(local_name!("maxlength")).parse().unwrap_or_default()),
            characters(length),
        );
    }
    if flags.contains(ValidityFlags::TOO_SHORT) {
        return format!(
            "Please lengthen this text to {} or more (you are currently using {}).",
            characters(attr(local_name!("minlength")).parse().unwrap_or_default()),
            characters(length),
        );
    }
    if flags.contains(ValidityFlags::RANGE_UNDERFLOW) {
        return format!(
            "Value must be greater than or equal to {}.",
            attr(local_name!("min"))
        );
    }
    if flags.contains(ValidityFlags::RANGE_OVERFLOW) {
        return format!(
            "Value must be less than or equal to {}.",
            attr(local_name!("max"))
        );
    }
    if flags.contains(ValidityFlags::STEP_MISMATCH) {
        return "Please enter a valid value.".to_owned();
    }
    String::new()
}

fn set_custom_validity(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let Some(message) = args.first() else {
        return Err(JsNativeError::typ()
            .with_message(
                "Failed to execute 'setCustomValidity': 1 argument required, but only 0 present.",
            )
            .into());
    };
    let message = to_rust_string(message, context)?;
    if let Some(node_id) = validation_target(this, context)? {
        let ctx = dom_ctx(context)?;
        ctx.doc.borrow_mut().set_custom_validity(node_id, &message);
    }
    Ok(JsValue::undefined())
}

fn fire_invalid(target: &JsValue, context: &mut Context) -> JsResult<()> {
    let init = JsObject::with_object_proto(context.intrinsics());
    init.create_data_property_or_throw(js_string!("cancelable"), true, context)?;
    let event = super::form_api::construct_event("Event", "invalid", init, context)?;
    super::form_api::dispatch(target, event, context)?;
    Ok(())
}

fn check_node(target: &JsValue, node_id: NodeId, context: &mut Context) -> JsResult<bool> {
    let ctx = dom_ctx(context)?;
    let will_validate = ctx.doc.borrow().will_validate(node_id);
    if !will_validate || element_flags(node_id, context)?.is_empty() {
        return Ok(true);
    }
    fire_invalid(target, context)?;
    Ok(false)
}

fn check_validity(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let Some(node_id) = validation_target(this, context)? else {
        return Ok(JsValue::undefined());
    };
    Ok(JsValue::from(check_node(this, node_id, context)?))
}

fn is_form(doc: &BaseDocument, node_id: NodeId) -> bool {
    doc.get_node(node_id)
        .is_some_and(|node| node.data.is_element_with_tag_name(&local_name!("form")))
}

pub(super) fn form_is_valid(form: NodeId, context: &mut Context) -> JsResult<bool> {
    let ctx = dom_ctx(context)?;
    let controls = ctx.doc.borrow().form_controls(form);
    let mut valid = true;
    for control in controls {
        let wrapper = JsValue::from(node_wrapper(&ctx, control, context));
        valid &= check_node(&wrapper, control, context)?;
    }
    Ok(valid)
}

fn form_check_validity(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let form = this_node_id(this)?;
    if !is_form(&ctx.doc.borrow(), form) {
        return Ok(JsValue::undefined());
    }
    Ok(JsValue::from(form_is_valid(form, context)?))
}
