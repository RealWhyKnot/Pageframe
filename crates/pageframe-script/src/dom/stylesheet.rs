//! Native helpers backing the CSSOM stylesheet API (`document.styleSheets`,
//! `CSSStyleSheet`, `CSSRuleList`, `CSSRule`, ...).
//!
//! The JS-facing objects are built in the runtime bootstrap script on top of
//! these `__pageframe_sheet_*` functions. Stylesheets are identified by their
//! owner node (`<style>` / `<link>`) and rules by a path of indices through
//! nested rule lists (see `pageframe_dom`'s CSSOM support).

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::object::builtins::JsArray;
use boa_engine::object::{JsObject, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::value::JsValue;
use boa_engine::{Context, Finalize, JsData, JsNativeError, JsResult, JsString, Trace, js_string};
use pageframe_dom::{
    ConstructedSheetId, ConstructedSheetOptions, CssRuleInfo, CssomError, NodeId, StylesheetKey,
};

use super::{dom_ctx, dom_exception, js_str, node_id_of_value, node_wrapper, to_rust_string};
use crate::convert::{saturate, to_f64};
use crate::state::DomCtx;

pub(crate) type ReleasedSheets = Rc<RefCell<Vec<ConstructedSheetId>>>;

#[derive(Trace, JsData)]
struct SheetHandle {
    #[unsafe_ignore_trace]
    id: ConstructedSheetId,
    #[unsafe_ignore_trace]
    released: ReleasedSheets,
}

impl Finalize for SheetHandle {
    fn finalize(&self) {
        if let Ok(mut released) = self.released.try_borrow_mut() {
            released.push(self.id);
        }
    }
}

fn release_dropped_sheets(ctx: &DomCtx) {
    let released = Rc::clone(&ctx.state.borrow().released_sheets);
    let ids = released
        .try_borrow_mut()
        .map_or_default(|mut ids| std::mem::take(&mut *ids));
    if ids.is_empty() {
        return;
    }
    let mut doc = ctx.doc.borrow_mut();
    for id in ids {
        doc.release_constructed_stylesheet(id);
    }
}

pub(crate) fn register(context: &mut Context) {
    let fns: &[(&str, usize, super::NativeFnPtr)] = &[
        ("__pageframe_stylesheet_owner_nodes", 0, owner_nodes),
        ("__pageframe_node_has_stylesheet", 1, node_has_stylesheet),
        (
            "__pageframe_stylesheet_generation",
            0,
            stylesheet_generation,
        ),
        ("__pageframe_sheet_disabled", 1, sheet_disabled),
        ("__pageframe_sheet_set_disabled", 2, sheet_set_disabled),
        ("__pageframe_sheet_rule_count", 2, rule_count),
        ("__pageframe_sheet_rule_info", 2, rule_info),
        ("__pageframe_sheet_insert_rule", 4, insert_rule),
        ("__pageframe_sheet_delete_rule", 3, delete_rule),
        ("__pageframe_sheet_set_selector_text", 3, set_selector_text),
        ("__pageframe_sheet_style_css_text", 2, style_css_text),
        (
            "__pageframe_sheet_style_set_css_text",
            3,
            style_set_css_text,
        ),
        (
            "__pageframe_sheet_style_property_names",
            2,
            style_property_names,
        ),
        ("__pageframe_sheet_style_get", 3, style_get_property),
        ("__pageframe_sheet_style_set", 5, style_set_property),
        ("__pageframe_sheet_style_remove", 3, style_remove_property),
        ("__pageframe_sheet_construct", 3, sheet_construct),
        ("__pageframe_sheet_replace", 2, sheet_replace),
        ("__pageframe_sheet_media", 1, sheet_media),
        ("__pageframe_sheet_base_url", 1, sheet_base_url),
        ("__pageframe_set_adopted_sheets", 1, set_adopted_sheets),
    ];
    for (name, length, body) in fns {
        context
            .register_global_callable(
                JsString::from(*name),
                *length,
                boa_engine::NativeFunction::from_fn_ptr(*body),
            )
            .expect("failed to register CSSOM function");
    }
}

fn arg(args: &[JsValue], index: usize) -> JsValue {
    args.get(index).cloned().unwrap_or_default()
}

fn key_of_value(value: &JsValue) -> Option<StylesheetKey> {
    if let Some(node_id) = node_id_of_value(value) {
        return Some(StylesheetKey::Node(node_id));
    }
    constructed_id_of_value(value).map(StylesheetKey::Constructed)
}

fn constructed_id_of_value(value: &JsValue) -> Option<ConstructedSheetId> {
    value
        .as_object()?
        .downcast_ref::<SheetHandle>()
        .map(|handle| handle.id)
}

fn key_arg(args: &[JsValue], index: usize) -> JsResult<StylesheetKey> {
    key_of_value(&arg(args, index)).ok_or_else(|| {
        JsNativeError::typ()
            .with_message("expected a stylesheet owner")
            .into()
    })
}

fn constructed_arg(args: &[JsValue], index: usize) -> JsResult<ConstructedSheetId> {
    constructed_id_of_value(&arg(args, index)).ok_or_else(|| {
        JsNativeError::typ()
            .with_message("expected a constructed stylesheet")
            .into()
    })
}

/// Read a rule path (a JS array of indices) argument
fn path_arg(args: &[JsValue], index: usize, context: &mut Context) -> JsResult<Vec<usize>> {
    let value = arg(args, index);
    let Some(obj) = value.as_object() else {
        return Ok(Vec::new());
    };
    let array = JsArray::from_object(obj)?;
    let length = array.length(context)?;
    let mut path = Vec::with_capacity(usize::try_from(length).unwrap_or_default());
    for position in 0..length {
        let number = array.get(position, context)?.to_number(context)?;
        path.push(saturate(number));
    }
    Ok(path)
}

fn index_arg(args: &[JsValue], index: usize, context: &mut Context) -> JsResult<usize> {
    Ok(saturate(arg(args, index).to_number(context)?))
}

fn string_arg(args: &[JsValue], index: usize, context: &mut Context) -> JsResult<String> {
    to_rust_string(&arg(args, index), context)
}

fn cssom_error(err: CssomError, context: &mut Context, what: &str) -> boa_engine::JsError {
    dom_exception(context, err.dom_exception_name(), what)
}

fn owner_nodes(_: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let owners: Vec<NodeId> = ctx.doc.borrow().stylesheet_owner_nodes().collect();
    let mut wrappers: Vec<JsValue> = Vec::new();
    for node_id in owners {
        wrappers.push(node_wrapper(&ctx, node_id, context).into());
    }
    Ok(JsArray::from_iter(wrappers, context).into())
}

fn node_has_stylesheet(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let Some(node_id) = node_id_of_value(&arg(args, 0)) else {
        return Ok(JsValue::from(false));
    };
    Ok(JsValue::from(ctx.doc.borrow().node_has_stylesheet(node_id)))
}

fn stylesheet_generation(_: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let generation = ctx.doc.borrow().stylesheet_generation();
    Ok(JsValue::from(to_f64(generation)))
}

fn sheet_disabled(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let Some(key) = key_of_value(&arg(args, 0)) else {
        return Ok(JsValue::from(false));
    };
    Ok(JsValue::from(ctx.doc.borrow().stylesheet_disabled(key)))
}

fn sheet_set_disabled(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let key = key_arg(args, 0)?;
    let disabled = arg(args, 1).to_boolean();
    ctx.doc.borrow_mut().set_stylesheet_disabled(key, disabled);
    Ok(JsValue::undefined())
}

fn rule_count(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let key = key_arg(args, 0)?;
    let path = path_arg(args, 1, context)?;
    let count = ctx.doc.borrow().stylesheet_rule_count(key, &path);
    Ok(match count {
        Some(count) => JsValue::from(to_f64(count)),
        None => JsValue::from(-1),
    })
}

fn rule_info_object(info: &CssRuleInfo, context: &mut Context) -> JsValue {
    let mut attrs = ObjectInitializer::new(context);
    for (name, value) in &info.attributes {
        attrs.property(JsString::from(*name), js_str(value), Attribute::all());
    }
    let attrs = attrs.build();
    ObjectInitializer::new(context)
        .property(
            js_string!("interface"),
            js_str(info.interface),
            Attribute::all(),
        )
        .property(
            js_string!("type"),
            JsValue::from(info.rule_type),
            Attribute::all(),
        )
        .property(
            js_string!("cssText"),
            js_str(&info.css_text),
            Attribute::all(),
        )
        .property(
            js_string!("hasChildRules"),
            JsValue::from(info.has_child_rules),
            Attribute::all(),
        )
        .property(
            js_string!("hasStyle"),
            JsValue::from(info.has_style),
            Attribute::all(),
        )
        .property(js_string!("attrs"), attrs, Attribute::all())
        .build()
        .into()
}

fn rule_info(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let key = key_arg(args, 0)?;
    let path = path_arg(args, 1, context)?;
    let info = ctx.doc.borrow().stylesheet_rule_info(key, &path);
    Ok(match info {
        Some(info) => rule_info_object(&info, context),
        None => JsValue::null(),
    })
}

fn insert_rule(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let key = key_arg(args, 0)?;
    let path = path_arg(args, 1, context)?;
    let rule = string_arg(args, 2, context)?;
    let index = index_arg(args, 3, context)?;
    let result = ctx
        .doc
        .borrow_mut()
        .stylesheet_insert_rule(key, &path, &rule, index);
    match result {
        Ok(index) => Ok(JsValue::from(to_f64(index))),
        Err(err) => Err(cssom_error(
            err,
            context,
            &format!("Failed to insert rule '{rule}'"),
        )),
    }
}

fn delete_rule(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let key = key_arg(args, 0)?;
    let path = path_arg(args, 1, context)?;
    let index = index_arg(args, 2, context)?;
    let result = ctx
        .doc
        .borrow_mut()
        .stylesheet_delete_rule(key, &path, index);
    match result {
        Ok(()) => Ok(JsValue::undefined()),
        Err(err) => Err(cssom_error(
            err,
            context,
            &format!("Failed to delete rule at index {index}"),
        )),
    }
}

fn style_css_text(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let key = key_arg(args, 0)?;
    let path = path_arg(args, 1, context)?;
    let css = ctx
        .doc
        .borrow()
        .stylesheet_rule_style_css_text(key, &path)
        .unwrap_or_default();
    Ok(js_str(&css))
}

fn set_selector_text(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let key = key_arg(args, 0)?;
    let path = path_arg(args, 1, context)?;
    let selectors = string_arg(args, 2, context)?;
    // `selectorText` assignment never throws per CSSOM: invalid selectors (and
    // rules without selectors) leave the rule unchanged
    let _ = ctx
        .doc
        .borrow_mut()
        .stylesheet_rule_set_selector_text(key, &path, &selectors);
    Ok(JsValue::undefined())
}

fn style_set_css_text(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let key = key_arg(args, 0)?;
    let path = path_arg(args, 1, context)?;
    let css = string_arg(args, 2, context)?;
    // Errors (e.g. a rule whose declarations cannot be replaced) are ignored:
    // `cssText` assignment never throws per CSSOM
    let _ = ctx
        .doc
        .borrow_mut()
        .stylesheet_rule_style_set_css_text(key, &path, &css);
    Ok(JsValue::undefined())
}

fn style_property_names(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let key = key_arg(args, 0)?;
    let path = path_arg(args, 1, context)?;
    let names = ctx
        .doc
        .borrow()
        .stylesheet_rule_style_property_names(key, &path)
        .unwrap_or_default();
    let values: Vec<JsValue> = names.iter().map(|name| js_str(name)).collect();
    Ok(JsArray::from_iter(values, context).into())
}

fn style_get_property(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let key = key_arg(args, 0)?;
    let path = path_arg(args, 1, context)?;
    let property = string_arg(args, 2, context)?;
    let (value, important) = ctx
        .doc
        .borrow()
        .stylesheet_rule_style_get_property(key, &path, &property)
        .unwrap_or_default();
    Ok(JsArray::from_iter([js_str(&value), JsValue::from(important)], context).into())
}

fn style_set_property(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let key = key_arg(args, 0)?;
    let path = path_arg(args, 1, context)?;
    let property = string_arg(args, 2, context)?;
    let value = string_arg(args, 3, context)?;
    let important = arg(args, 4).to_boolean();
    // Invalid declarations are ignored per CSSOM; a missing rule is a no-op
    let _ = ctx
        .doc
        .borrow_mut()
        .stylesheet_rule_style_set_property(key, &path, &property, &value, important);
    Ok(JsValue::undefined())
}

fn style_remove_property(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let key = key_arg(args, 0)?;
    let path = path_arg(args, 1, context)?;
    let property = string_arg(args, 2, context)?;
    let removed = ctx
        .doc
        .borrow_mut()
        .stylesheet_rule_style_remove_property(key, &path, &property)
        .unwrap_or_default();
    Ok(js_str(&removed))
}

fn sheet_construct(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let base_url = match arg(args, 0) {
        value if value.is_undefined() || value.is_null() => None,
        value => Some(to_rust_string(&value, context)?),
    };
    let options = ConstructedSheetOptions {
        base_url,
        media: string_arg(args, 1, context)?,
        disabled: arg(args, 2).to_boolean(),
    };
    release_dropped_sheets(&ctx);
    let created = ctx.doc.borrow_mut().create_constructed_stylesheet(&options);
    match created {
        Some(id) => {
            let released = Rc::clone(&ctx.state.borrow().released_sheets);
            let handle =
                JsObject::from_proto_and_data(None::<JsObject>, SheetHandle { id, released });
            Ok(handle.into())
        }
        None => Err(dom_exception(
            context,
            "NotAllowedError",
            "Failed to construct 'CSSStyleSheet': the baseURL is not a valid URL",
        )),
    }
}

fn sheet_replace(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let id = constructed_arg(args, 0)?;
    let css = string_arg(args, 1, context)?;
    let result = ctx
        .doc
        .borrow_mut()
        .replace_constructed_stylesheet(id, &css);
    result.map_err(|err| cssom_error(err, context, "Failed to replace the stylesheet"))?;
    Ok(JsValue::undefined())
}

fn sheet_media(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let id = constructed_arg(args, 0)?;
    let media = ctx.doc.borrow().constructed_stylesheet_media(id);
    Ok(js_str(&media.unwrap_or_default()))
}

fn sheet_base_url(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let id = constructed_arg(args, 0)?;
    let base_url = ctx.doc.borrow().constructed_stylesheet_base_url(id);
    Ok(base_url.map_or_else(JsValue::null, |url| js_str(&url)))
}

fn set_adopted_sheets(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let value = arg(args, 0);
    let Some(obj) = value.as_object() else {
        return Err(JsNativeError::typ()
            .with_message("adoptedStyleSheets must be an array")
            .into());
    };
    let array = JsArray::from_object(obj)?;
    let length = array.length(context)?;
    let mut ids = Vec::with_capacity(usize::try_from(length).unwrap_or_default());
    for position in 0..length {
        let item = array.get(position, context)?;
        ids.push(constructed_id_of_value(&item).ok_or_else(|| {
            JsNativeError::typ().with_message("adoptedStyleSheets entries must be constructed")
        })?);
    }
    let result = ctx.doc.borrow_mut().set_adopted_stylesheets(ids);
    result.map_err(|err| cssom_error(err, context, "Failed to set adoptedStyleSheets"))?;
    release_dropped_sheets(&ctx);
    Ok(JsValue::undefined())
}
