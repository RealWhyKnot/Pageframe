use boa_engine::object::JsObject;
use boa_engine::object::builtins::JsArray;
use boa_engine::{Context, JsNativeError, JsResult, JsValue, js_string};
use pageframe_dom::{BaseDocument, NodeId, local_name};

use super::attributes::{attr_getter, attr_setter, clear_attr, read_attr, write_attr};
use crate::dom::{
    NativeFnPtr, define_accessor, define_method, define_value, dom_ctx, dom_exception, js_str,
    node_id_of_value, node_or_null, node_wrapper, this_node_id,
};

pub(crate) fn init_control_accessors(proto: &JsObject, context: &mut Context) {
    let accessors: [(&str, NativeFnPtr, NativeFnPtr); 5] = [
        ("name", get_name, set_name),
        ("defaultValue", get_default_value, set_default_value),
        ("defaultChecked", get_default_checked, set_default_checked),
        ("readOnly", get_read_only, set_read_only),
        ("required", get_required, set_required),
    ];
    for (name, getter, setter) in accessors {
        define_accessor(proto, name, Some(getter), Some(setter), context);
    }
    define_accessor(proto, "form", Some(get_form), None, context);
}

pub(crate) fn init_form_proto(proto: &JsObject, context: &mut Context) {
    define_accessor(proto, "elements", Some(get_elements), None, context);
    define_accessor(proto, "length", Some(get_length), None, context);
    define_method(proto, "submit", 0, submit, context);
    define_method(proto, "requestSubmit", 0, request_submit, context);
    define_method(proto, "reset", 0, reset, context);
    define_accessor(
        proto,
        "noValidate",
        Some(get_no_validate),
        Some(set_no_validate),
        context,
    );
    super::validation::init_form_validation(proto, context);
}

fn get_no_validate(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    bool_attr_get("novalidate", this, context)
}

fn set_no_validate(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    bool_attr_set("novalidate", this, args, context)
}

fn get_name(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    attr_getter("name", this, context)
}

fn set_name(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    attr_setter("name", this, args, context)
}

fn is_tag(doc: &BaseDocument, node_id: NodeId, tag: &pageframe_dom::LocalName) -> bool {
    doc.get_node(node_id)
        .is_some_and(|node| node.data.is_element_with_tag_name(tag))
}

fn get_default_value(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let doc = ctx.doc.borrow();
    if is_tag(&doc, node_id, &local_name!("textarea")) {
        let text = doc
            .get_node(node_id)
            .map_or_default(pageframe_dom::Node::text_content);
        return Ok(js_str(&text));
    }
    drop(doc);
    Ok(js_str(
        &read_attr(&ctx, node_id, "value").unwrap_or_default(),
    ))
}

fn set_default_value(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    if is_tag(&ctx.doc.borrow(), node_id, &local_name!("textarea")) {
        return crate::dom::node::set_text_content(this, args, context);
    }
    attr_setter("value", this, args, context)
}

fn bool_attr_get(name: &str, this: &JsValue, context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    Ok(JsValue::from(read_attr(&ctx, node_id, name).is_some()))
}

fn bool_attr_set(
    name: &str,
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    if args.first().is_some_and(JsValue::to_boolean) {
        write_attr(context, &ctx, node_id, name, "");
    } else {
        clear_attr(context, &ctx, node_id, name);
    }
    Ok(JsValue::undefined())
}

fn get_default_checked(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    bool_attr_get("checked", this, context)
}

fn set_default_checked(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    bool_attr_set("checked", this, args, context)
}

fn get_read_only(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    bool_attr_get("readonly", this, context)
}

fn set_read_only(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    bool_attr_set("readonly", this, args, context)
}

fn get_required(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    bool_attr_get("required", this, context)
}

fn set_required(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    bool_attr_set("required", this, args, context)
}

fn get_form(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let owner = {
        let doc = ctx.doc.borrow();
        if !doc.is_listed_element(node_id) {
            return Ok(JsValue::undefined());
        }
        doc.form_owner(node_id)
    };
    Ok(node_or_null(&ctx, owner, context))
}

fn form_id(this: &JsValue, context: &mut Context) -> JsResult<Option<NodeId>> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let is_form = is_tag(&ctx.doc.borrow(), node_id, &local_name!("form"));
    Ok(is_form.then_some(node_id))
}

fn get_elements(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let Some(form) = form_id(this, context)? else {
        return Ok(JsValue::undefined());
    };
    let controls = ctx.doc.borrow().form_controls(form);
    let mut named = Vec::new();
    let mut wrappers = Vec::with_capacity(controls.len());
    for &control in &controls {
        for attr in ["id", "name"] {
            if let Some(key) = read_attr(&ctx, control, attr).filter(|key| !key.is_empty()) {
                named.push((key, control));
            }
        }
        wrappers.push(JsValue::from(node_wrapper(&ctx, control, context)));
    }
    let collection = JsArray::from_iter(wrappers, context);
    let collection_obj: JsObject = collection.into();
    for (key, control) in named {
        let key_value = boa_engine::JsString::from(key.as_str());
        if key.parse::<u32>().is_ok() || collection_obj.has_property(key_value, context)? {
            continue;
        }
        let wrapper = node_wrapper(&ctx, control, context);
        define_value(&collection_obj, &key, wrapper.into(), context);
    }
    Ok(collection_obj.into())
}

fn get_length(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let Some(form) = form_id(this, context)? else {
        return Ok(JsValue::undefined());
    };
    let count = ctx.doc.borrow().form_controls(form).len();
    Ok(JsValue::from(crate::convert::to_f64(count)))
}

fn submit(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let Some(form) = form_id(this, context)? else {
        return Ok(JsValue::undefined());
    };
    submit_if_connected(&ctx.doc.borrow(), form, form);
    Ok(JsValue::undefined())
}

fn submit_if_connected(doc: &BaseDocument, form: NodeId, submitter: NodeId) {
    if doc
        .get_node(form)
        .is_some_and(|node| node.flags.is_in_document())
    {
        doc.submit_form(form, submitter);
    }
}

fn is_submit_button(doc: &BaseDocument, node_id: NodeId) -> bool {
    let Some(element) = doc.get_node(node_id).and_then(|node| node.element_data()) else {
        return false;
    };
    let kind = element
        .attr(local_name!("type"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    match element.name.local {
        local_name!("button") => kind != "reset" && kind != "button",
        local_name!("input") => kind == "submit" || kind == "image",
        _ => false,
    }
}

fn request_submit(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let Some(form) = form_id(this, context)? else {
        return Ok(JsValue::undefined());
    };
    let submitter_value = args
        .first()
        .filter(|value| !value.is_null_or_undefined())
        .cloned();
    let submitter = match &submitter_value {
        Some(value) => {
            let node_id = node_id_of_value(value)
                .filter(|&id| is_submit_button(&ctx.doc.borrow(), id))
                .ok_or_else(|| {
                    JsNativeError::typ()
                        .with_message("The specified element is not a submit button.")
                })?;
            if ctx.doc.borrow().form_owner(node_id) != Some(form) {
                return Err(dom_exception(
                    context,
                    "NotFoundError",
                    "The specified element is not owned by this form element.",
                ));
            }
            Some(node_id)
        }
        None => None,
    };
    let no_validate = read_attr(&ctx, form, "novalidate").is_some()
        || submitter.is_some_and(|id| read_attr(&ctx, id, "formnovalidate").is_some());
    if !no_validate && !super::validation::form_is_valid(form, context)? {
        return Ok(JsValue::undefined());
    }
    let init = event_init(submitter_value.unwrap_or_else(JsValue::null), context)?;
    let event = construct_event("SubmitEvent", "submit", init, context)?;
    if dispatch(this, event, context)? {
        submit_if_connected(&ctx.doc.borrow(), form, submitter.unwrap_or(form));
    }
    Ok(JsValue::undefined())
}

fn reset(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let Some(form) = form_id(this, context)? else {
        return Ok(JsValue::undefined());
    };
    let init = event_init(JsValue::undefined(), context)?;
    let event = construct_event("Event", "reset", init, context)?;
    if dispatch(this, event, context)? {
        ctx.doc.borrow_mut().reset_form(form);
    }
    Ok(JsValue::undefined())
}

fn event_init(submitter: JsValue, context: &mut Context) -> JsResult<JsObject> {
    let init = JsObject::with_object_proto(context.intrinsics());
    init.create_data_property_or_throw(js_string!("bubbles"), true, context)?;
    init.create_data_property_or_throw(js_string!("cancelable"), true, context)?;
    if !submitter.is_undefined() {
        init.create_data_property_or_throw(js_string!("submitter"), submitter, context)?;
    }
    Ok(init)
}

pub(super) fn construct_event(
    constructor_name: &str,
    event_type: &str,
    init: JsObject,
    context: &mut Context,
) -> JsResult<JsValue> {
    let constructor = context
        .global_object()
        .get(boa_engine::JsString::from(constructor_name), context)?
        .as_object()
        .filter(JsObject::is_constructor)
        .ok_or_else(|| {
            JsNativeError::typ().with_message(format!("{constructor_name} is not available"))
        })?;
    let event = constructor.construct(&[js_str(event_type), init.into()], None, context)?;
    Ok(event.into())
}

pub(super) fn dispatch(target: &JsValue, event: JsValue, context: &mut Context) -> JsResult<bool> {
    let result = crate::dom::dispatch::node_dispatch_event(target, &[event], context)?;
    Ok(result.to_boolean())
}
