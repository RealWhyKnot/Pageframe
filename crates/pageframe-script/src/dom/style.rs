//! A minimal `CSSStyleDeclaration` binding (`element.style`).

use boa_engine::object::JsObject;
use boa_engine::value::JsValue;
use boa_engine::{Context, Finalize, JsData, JsNativeError, JsResult, Trace};
use pageframe_dom::{NodeId, StylePseudo};

use super::element::{remove_inline_property, set_inline_property, write_inline_style};
use super::{
    define_accessor, define_method, dom_ctx, js_str, node_id_of_value, this_node_id, to_rust_string,
};
use crate::convert::saturate;
use crate::state::DomCtx;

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
    define_accessor(proto, "length", Some(get_resolved_length), None, context);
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

#[derive(Trace, Finalize, JsData)]
pub(crate) struct PseudoStyleRef {
    #[unsafe_ignore_trace]
    node_id: NodeId,
    #[unsafe_ignore_trace]
    pseudo: Option<StylePseudo>,
}

impl PseudoStyleRef {
    pub(crate) const fn new(node_id: NodeId, pseudo: Option<StylePseudo>) -> Self {
        Self { node_id, pseudo }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ComputedTarget {
    Element(NodeId),
    Pseudo(NodeId, StylePseudo),
    Empty,
}

fn computed_target(this: &JsValue) -> JsResult<ComputedTarget> {
    if let Some(node_id) = node_id_of_value(this) {
        return Ok(ComputedTarget::Element(node_id));
    }
    let pseudo_ref = this.as_object().and_then(|obj| {
        obj.downcast_ref::<PseudoStyleRef>()
            .map(|style_ref| (style_ref.node_id, style_ref.pseudo))
    });
    match pseudo_ref {
        Some((node_id, Some(pseudo))) => Ok(ComputedTarget::Pseudo(node_id, pseudo)),
        Some((_, None)) => Ok(ComputedTarget::Empty),
        None => Err(JsNativeError::typ()
            .with_message("`this` is not a CSSStyleDeclaration")
            .into()),
    }
}

fn get_resolved_length(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let count = match computed_target(this)? {
        ComputedTarget::Empty => 0,
        ComputedTarget::Element(_) | ComputedTarget::Pseudo(..) => {
            pageframe_dom::resolved_style_property_names().len()
        }
    };
    Ok(JsValue::from(u32::try_from(count).unwrap_or(u32::MAX)))
}

fn get_resolved_item(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    if matches!(computed_target(this)?, ComputedTarget::Empty) {
        return Ok(js_str(""));
    }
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
    let target = computed_target(this)?;
    let name = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    Ok(js_str(&resolved_property_value(&ctx, target, &name)))
}

pub(crate) fn resolved_property_value(ctx: &DomCtx, target: ComputedTarget, name: &str) -> String {
    if matches!(target, ComputedTarget::Empty) {
        return String::new();
    }
    let name = name.trim().to_ascii_lowercase();
    let mut doc = ctx.doc.borrow_mut();
    // Resolved values of layout-dependent properties are used values, so make
    // sure style and layout are up to date before reading.
    doc.resolve(0.0);
    match target {
        ComputedTarget::Element(node_id) => doc.resolved_style_value(node_id, &name),
        ComputedTarget::Pseudo(node_id, pseudo) => {
            doc.resolved_pseudo_style_value(node_id, pseudo, &name)
        }
        ComputedTarget::Empty => String::new(),
    }
}

fn current_style_attr(doc: &pageframe_dom::BaseDocument, node_id: NodeId) -> Option<&str> {
    doc.get_node(node_id)
        .and_then(|node| node.attr(pageframe_dom::local_name!("style")))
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
    let style = {
        let doc = ctx.doc.borrow();
        let style = doc.parse_inline_style(&raw);
        if current_style_attr(&doc, node_id) == Some(style.css()) {
            return Ok(JsValue::undefined());
        }
        style
    };
    write_inline_style(context, &ctx, node_id, style);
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
    set_inline_property(context, &ctx, node_id, &name, &value, important);
    Ok(JsValue::undefined())
}

fn remove_property(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let name = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let removed_value = remove_inline_property(context, &ctx, node_id, &name);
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
    Ok(js_str(&inline_property_value(&ctx, node_id, &name)))
}

pub(crate) fn inline_property_value(ctx: &DomCtx, node_id: NodeId, name: &str) -> String {
    let doc = ctx.doc.borrow();
    let Some(element) = doc
        .get_node(node_id)
        .and_then(pageframe_dom::Node::element_data)
    else {
        return String::new();
    };
    if let Some(block) = &element.style_attribute {
        let Ok(property_id) = style::properties::PropertyId::parse_enabled_for_all_content(name)
        else {
            return String::new();
        };
        let mut out = String::new();
        let _ = block
            .read_with(&doc.guard().read())
            .property_value_to_css(&property_id, &mut out);
        out
    } else if let Some(style_attr) = element.attr(pageframe_dom::local_name!("style")) {
        doc.style_attr_get_property(style_attr, name)
    } else {
        String::new()
    }
}

pub(crate) enum NativeStyle {
    Inline(NodeId),
    Computed(ComputedTarget),
}

pub(crate) fn native_style(this: &JsValue, ctx: &DomCtx) -> Option<NativeStyle> {
    let proto = this.as_object()?.prototype()?;
    let (is_inline, is_computed) = {
        let state = ctx.state.borrow();
        let protos = state.protos();
        (
            JsObject::equals(&proto, &protos.style),
            JsObject::equals(&proto, &protos.computed_style),
        )
    };
    if is_inline {
        node_id_of_value(this).map(NativeStyle::Inline)
    } else if is_computed {
        computed_target(this).ok().map(NativeStyle::Computed)
    } else {
        None
    }
}
