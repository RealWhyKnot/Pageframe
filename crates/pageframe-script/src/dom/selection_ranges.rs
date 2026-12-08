use boa_engine::object::JsObject;
use boa_engine::{Context, JsNativeError, JsResult, JsString, JsValue};

use super::range::{is_range, range_between};
use super::selection::{
    Point, Selection, not_selection, remove_all_ranges, selection_object, set_base_and_extent,
};
use super::{define_accessor, define_method, dom_ctx, dom_exception, node_wrapper};

const RANGE_KEYS: [&str; 4] = ["startContainer", "startOffset", "endContainer", "endOffset"];

pub(super) fn init_selection_ranges(selection: &JsObject, context: &mut Context) {
    define_accessor(selection, "rangeCount", Some(range_count), None, context);
    define_method(selection, "getRangeAt", 1, get_range_at, context);
    define_method(selection, "addRange", 1, add_range, context);
    define_method(selection, "removeRange", 1, remove_range, context);
}

fn script_points(object: &JsObject, context: &mut Context) -> JsResult<Option<[Point; 2]>> {
    let ctx = dom_ctx(context)?;
    let data = object
        .downcast_ref::<Selection>()
        .ok_or_else(not_selection)?;
    Ok(data.script_points(&ctx.doc.borrow()))
}

fn stored_range(object: &JsObject) -> JsResult<Option<JsObject>> {
    let data = object
        .downcast_ref::<Selection>()
        .ok_or_else(not_selection)?;
    let range = data.range.borrow().clone();
    Ok(range)
}

fn store_range(object: &JsObject, range: Option<JsObject>) -> JsResult<()> {
    let data = object
        .downcast_ref::<Selection>()
        .ok_or_else(not_selection)?;
    *data.range.borrow_mut() = range;
    Ok(())
}

fn offset_value(offset: usize) -> JsValue {
    JsValue::from(u32::try_from(offset).unwrap_or(u32::MAX))
}

fn range_arg(args: &[JsValue], method: &str, context: &mut Context) -> JsResult<JsObject> {
    let value = args.first().cloned().unwrap_or_default();
    match value.as_object() {
        Some(range) if is_range(&value, context)? => Ok(range),
        _ => Err(JsNativeError::typ()
            .with_message(format!(
                "Failed to execute '{method}' on 'Selection': parameter 1 is not of type 'Range'."
            ))
            .into()),
    }
}

fn range_count(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let object = selection_object(this)?;
    let has_range = script_points(&object, context)?.is_some();
    Ok(JsValue::from(i32::from(has_range)))
}

fn get_range_at(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let object = selection_object(this)?;
    let index = args.first().cloned().unwrap_or_default().to_u32(context)?;
    let points = script_points(&object, context)?;
    let Some([(anchor, anchor_offset), (focus, focus_offset)]) = points.filter(|_| index == 0)
    else {
        return Err(dom_exception(
            context,
            "IndexSizeError",
            &format!(
                "Failed to execute 'getRangeAt' on 'Selection': {index} is not a valid index."
            ),
        ));
    };
    if let Some(range) = stored_range(&object)? {
        return Ok(range.into());
    }
    let ctx = dom_ctx(context)?;
    let boundary = [
        node_wrapper(&ctx, anchor, context).into(),
        offset_value(anchor_offset),
        node_wrapper(&ctx, focus, context).into(),
        offset_value(focus_offset),
    ];
    let range = range_between(&boundary, context)?;
    store_range(&object, range.as_object())?;
    Ok(range)
}

fn add_range(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let object = selection_object(this)?;
    let range = range_arg(args, "addRange", context)?;
    if script_points(&object, context)?.is_some() {
        return Ok(JsValue::undefined());
    }
    let mut boundary = Vec::with_capacity(RANGE_KEYS.len());
    for key in RANGE_KEYS {
        boundary.push(range.get(JsString::from(key), context)?);
    }
    set_base_and_extent(this, &boundary, context)?;
    if script_points(&object, context)?.is_some() {
        store_range(&object, Some(range))?;
    }
    Ok(JsValue::undefined())
}

fn remove_range(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let object = selection_object(this)?;
    let range = range_arg(args, "removeRange", context)?;
    let selected = script_points(&object, context)?.is_some()
        && stored_range(&object)?.is_some_and(|stored| JsObject::equals(&stored, &range));
    if !selected {
        return Err(dom_exception(
            context,
            "NotFoundError",
            "Failed to execute 'removeRange' on 'Selection': The given range isn't in document.",
        ));
    }
    remove_all_ranges(this, &[], context)
}
