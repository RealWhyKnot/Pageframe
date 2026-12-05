//! A minimal `CSSStyleDeclaration` binding (`element.style`).

use boa_engine::object::JsObject;
use boa_engine::value::JsValue;
use boa_engine::{Context, JsResult};
use pageframe_dom::NodeId;

use super::{define_accessor, define_method, dom_ctx, js_str, this_node_id, to_rust_string};
use crate::convert::saturate;

pub(crate) fn init_style_proto(proto: &JsObject, context: &mut Context) {
    define_accessor(
        proto,
        "cssText",
        Some(get_css_text),
        Some(set_css_text),
        context,
    );
    define_method(proto, "setProperty", 2, set_property, context);
    define_method(proto, "removeProperty", 1, remove_property, context);
    define_method(proto, "getPropertyValue", 1, get_property_value, context);
}

/// The prototype for the read-only `CSSStyleDeclaration`s returned by
/// `getComputedStyle()`. Property reads return *resolved* values.
pub(crate) fn init_computed_style_proto(proto: &JsObject, context: &mut Context) {
    define_accessor(
        proto,
        "cssText",
        Some(|_, _, _| Ok(js_str(""))),
        None,
        context,
    );
    define_accessor(
        proto,
        "length",
        Some(|_, _, _| {
            Ok(JsValue::from(
                u32::try_from(pageframe_dom::resolved_style_property_names().len())
                    .unwrap_or(u32::MAX),
            ))
        }),
        None,
        context,
    );
    define_method(proto, "item", 1, get_resolved_item, context);
    define_method(
        proto,
        "setProperty",
        2,
        |_, _, _| Ok(JsValue::undefined()),
        context,
    );
    define_method(
        proto,
        "removeProperty",
        1,
        |_, _, _| Ok(JsValue::undefined()),
        context,
    );
    define_method(
        proto,
        "getPropertyValue",
        1,
        get_resolved_property_value,
        context,
    );
}

fn get_resolved_item(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let index = args
        .first()
        .unwrap_or(&JsValue::undefined())
        .to_number(context)?;
    let names = pageframe_dom::resolved_style_property_names();
    let name = if index >= 0.0 {
        names.get(saturate::<usize>(index)).copied()
    } else {
        None
    };
    let name = name.unwrap_or("");
    Ok(js_str(name))
}

fn get_resolved_property_value(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let name = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?
        .trim()
        .to_ascii_lowercase();

    let mut doc = ctx.doc.borrow_mut();
    // Resolved values of layout-dependent properties are used values, so make
    // sure style and layout are up to date before reading.
    doc.resolve(0.0);
    let value = doc.resolved_style_value(node_id, &name);
    Ok(js_str(&value))
}

/// Read the node's `style` attribute (`None` if unset)
fn read_style_attr(ctx: &crate::state::DomCtx, node_id: NodeId) -> Option<String> {
    ctx.doc
        .borrow()
        .get_node(node_id)
        .and_then(|node| node.attr(pageframe_dom::local_name!("style")))
        .map(str::to_string)
}

fn write_style_attr(
    context: &mut Context,
    ctx: &crate::state::DomCtx,
    node_id: NodeId,
    style_attr: &str,
) {
    super::element::write_attr(context, ctx, node_id, "style", style_attr);
}

fn get_css_text(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let css = {
        let doc = ctx.doc.borrow();
        let Some(element) = doc
            .get_node(node_id)
            .and_then(pageframe_dom::Node::element_data)
        else {
            return Ok(js_str(""));
        };
        if let Some(block) = &element.style_attribute {
            let mut out = String::new();
            {
                let guard = doc.guard().read();
                let _ = block.read_with(&guard).to_css(&mut out);
            }
            out
        } else if let Some(style_attr) = element.attr(pageframe_dom::local_name!("style")) {
            doc.style_attr_serialize(style_attr)
        } else {
            String::new()
        }
    };
    Ok(js_str(&css))
}

pub(crate) fn set_css_text(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let raw = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let css = if raw.trim().is_empty() {
        String::new()
    } else {
        // Parse and re-serialize so that the stored attribute is canonical and
        // invalid declarations are dropped
        ctx.doc.borrow().style_attr_serialize(&raw)
    };
    if read_style_attr(&ctx, node_id).as_deref() != Some(css.as_str()) {
        write_style_attr(context, &ctx, node_id, &css);
    }
    Ok(JsValue::undefined())
}

fn set_property(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let name = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    // Both arguments are `[LegacyNullToEmptyString]` in the WebIDL
    let value = match args.get(1) {
        Some(val) if !val.is_null() => to_rust_string(val, context)?,
        _ => String::new(),
    };
    let priority = match args.get(2) {
        Some(val) if !val.is_null() => to_rust_string(val, context)?,
        _ => String::new(),
    };
    let important = priority.eq_ignore_ascii_case("important");

    let existing = read_style_attr(&ctx, node_id);
    let style_attr = existing.as_deref().unwrap_or("");
    if style_attr.is_empty() && value.trim().is_empty() {
        return Ok(JsValue::undefined());
    }
    let new_style_attr = ctx
        .doc
        .borrow()
        .style_attr_set_property(style_attr, &name, &value, important);
    // `None` means the declaration was invalid: ignore it (per CSSOM).
    // Skip no-op writes when the serialized style attribute did not change.
    if let Some(new_style_attr) = new_style_attr
        && existing.as_deref() != Some(new_style_attr.as_str())
        && !(existing.is_none() && new_style_attr.is_empty())
    {
        write_style_attr(context, &ctx, node_id, &new_style_attr);
    }
    Ok(JsValue::undefined())
}

fn remove_property(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let name = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;

    let existing = read_style_attr(&ctx, node_id);
    let style_attr = existing.as_deref().unwrap_or("");
    if style_attr.is_empty() {
        return Ok(js_str(""));
    }
    let removed = ctx
        .doc
        .borrow()
        .style_attr_remove_property(style_attr, &name);
    let Some((new_style_attr, removed_value)) = removed else {
        return Ok(js_str(""));
    };
    if existing.as_deref() != Some(new_style_attr.as_str()) {
        write_style_attr(context, &ctx, node_id, &new_style_attr);
    }
    Ok(js_str(&removed_value))
}

fn get_property_value(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let name = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;

    let value = {
        let doc = ctx.doc.borrow();
        let Some(element) = doc
            .get_node(node_id)
            .and_then(pageframe_dom::Node::element_data)
        else {
            return Ok(js_str(""));
        };
        if let Some(block) = &element.style_attribute {
            let Ok(property_id) =
                style::properties::PropertyId::parse_enabled_for_all_content(&name)
            else {
                return Ok(js_str(""));
            };
            let mut out = String::new();
            {
                let guard = doc.guard().read();
                let _ = block
                    .read_with(&guard)
                    .property_value_to_css(&property_id, &mut out);
            }
            out
        } else if let Some(style_attr) = element.attr(pageframe_dom::local_name!("style")) {
            doc.style_attr_get_property(style_attr, &name)
        } else {
            String::new()
        }
    };
    Ok(js_str(&value))
}
