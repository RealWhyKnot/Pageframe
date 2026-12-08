//! Native CSS namespace, transform parsing, and computed-style bindings.

use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::{PropertyDescriptor, PropertyKey};
use boa_engine::{Context, JsNativeError, JsResult, JsString, JsValue, NativeFunction, js_string};

use pageframe_dom::StylePseudo;

use crate::dom::element::set_inline_property;
use crate::dom::style::{
    NativeStyle, PseudoStyleRef, inline_property_value, native_style, resolved_property_value,
};
use crate::dom::{NodeRef, dom_ctx, node_id_of_value, to_rust_string, wrap_style_object};

pub(super) fn install_style_accessors(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let Some(proto) = args.first().and_then(JsValue::as_object) else {
        return Ok(JsValue::undefined());
    };
    let names = style::properties::NonCustomPropertyId::iter()
        .map(style::properties::NonCustomPropertyId::name)
        .filter(|name| pageframe_dom::css_property_is_supported(name));
    for name in names {
        let camel = camel_case(name);
        let lower_webkit = name.starts_with("-webkit-").then(|| lower_first(&camel));
        let css_float = (name == "float").then_some("cssFloat");
        let aliases = [
            Some(name),
            Some(camel.as_str()),
            lower_webkit.as_deref(),
            css_float,
        ];
        let mut descriptor = None;
        for alias in aliases.into_iter().flatten() {
            let key = PropertyKey::from(JsString::from(alias));
            if proto.has_own_property(key.clone(), context)? {
                continue;
            }
            let shared = descriptor
                .get_or_insert_with(|| style_accessor(name, context))
                .clone();
            proto.define_property_or_throw(key, shared, context)?;
        }
    }
    Ok(JsValue::undefined())
}

fn camel_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut chars = name.chars().peekable();
    while let Some(current) = chars.next() {
        if current == '-'
            && let Some(next) = chars.next_if(char::is_ascii_lowercase)
        {
            out.push(next.to_ascii_uppercase());
        } else {
            out.push(current);
        }
    }
    out
}

fn lower_first(word: &str) -> String {
    let mut out = word.to_owned();
    if let Some(first) = out.get_mut(..1) {
        first.make_ascii_lowercase();
    }
    out
}

fn style_accessor(name: &'static str, context: &mut Context) -> PropertyDescriptor {
    let getter = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_copy_closure(move |this, _, context| {
            style_property_get(this, name, context)
        }),
    )
    .name(js_string!("get"))
    .length(0)
    .build();
    let setter = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_copy_closure(move |this, args, context| {
            style_property_set(this, args, name, context)
        }),
    )
    .name(js_string!("set"))
    .length(1)
    .build();
    PropertyDescriptor::builder()
        .get(getter)
        .set(setter)
        .enumerable(true)
        .configurable(true)
        .build()
}

fn style_property_get(
    this: &JsValue,
    name: &'static str,
    context: &mut Context,
) -> JsResult<JsValue> {
    if let Ok(ctx) = dom_ctx(context)
        && let Some(target) = native_style(this, &ctx)
    {
        let value = match target {
            NativeStyle::Inline(node_id) => inline_property_value(&ctx, node_id, name),
            NativeStyle::Computed(target) => resolved_property_value(&ctx, target, name),
        };
        return Ok(JsString::from(value).into());
    }
    call_style_method(
        this,
        js_string!("getPropertyValue"),
        &[JsString::from(name).into()],
        context,
    )
}

fn style_property_set(
    this: &JsValue,
    args: &[JsValue],
    name: &'static str,
    context: &mut Context,
) -> JsResult<JsValue> {
    let value = args.first().cloned().unwrap_or_default();
    let text = if value.is_null_or_undefined() {
        js_string!("")
    } else if let Some(symbol) = value.as_symbol() {
        symbol.descriptive_string()
    } else {
        value.to_string(context)?
    };
    if let Ok(ctx) = dom_ctx(context)
        && let Some(NativeStyle::Inline(node_id)) = native_style(this, &ctx)
    {
        let text = text.to_std_string_lossy();
        set_inline_property(context, &ctx, node_id, name, &text, false);
        return Ok(JsValue::undefined());
    }
    call_style_method(
        this,
        js_string!("setProperty"),
        &[JsString::from(name).into(), text.into()],
        context,
    )?;
    Ok(JsValue::undefined())
}

fn call_style_method(
    this: &JsValue,
    method: JsString,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let function = this.to_object(context)?.get(method, context)?;
    let Some(function) = function.as_callable() else {
        return Err(JsNativeError::typ()
            .with_message("CSSStyleDeclaration method is not a function")
            .into());
    };
    function.call(this, args, context)
}

pub(super) fn css_property_supported(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let name = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    Ok(JsValue::from(pageframe_dom::css_property_is_supported(
        &name,
    )))
}

/// `__pageframe_parse_transform(string)`: parse a CSS `<transform-list>` into a
/// 4x4 matrix. Returns `[elements, is2D]` (16 column-major elements), or
/// `null` if the string is not a valid transform list.
pub(super) fn parse_transform(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let value = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let Some((elements, is_2d)) = pageframe_dom::parse_transform_matrix(&value) else {
        return Ok(JsValue::null());
    };
    let elements = boa_engine::object::builtins::JsArray::from_iter(
        elements.into_iter().map(JsValue::from),
        context,
    );
    Ok(boa_engine::object::builtins::JsArray::from_iter(
        [elements.into(), JsValue::from(is_2d)],
        context,
    )
    .into())
}

/// `CSS.supports()`: the two-argument form checks a property/value declaration,
/// the one-argument form evaluates a `@supports` condition
pub(super) fn css_supports(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let supported = if args.len() >= 2 {
        let property = to_rust_string(&args[0], context)?;
        let value = to_rust_string(&args[1], context)?;
        ctx.doc.borrow().css_declaration_is_valid(&property, &value)
    } else {
        let condition = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
        ctx.doc.borrow().css_supports_condition(&condition)
    };
    Ok(JsValue::from(supported))
}

/// `CSS.registerProperty({ name, syntax = "*", inherits, initialValue })`
/// <https://drafts.css-houdini.org/css-properties-values-api-1/#the-registerproperty-function>
pub(super) fn css_register_property(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    use pageframe_dom::RegisterCustomPropertyResult as Result_;

    let ctx = dom_ctx(context)?;
    let Some(descriptor) = args.first().and_then(JsValue::as_object) else {
        return Err(JsNativeError::typ()
            .with_message("CSS.registerProperty: argument must be a PropertyDefinition dictionary")
            .into());
    };
    let get = |key: &str, context: &mut Context| -> JsResult<Option<String>> {
        let value = descriptor.get(js_string!(key), context)?;
        if value.is_undefined() {
            return Ok(None);
        }
        Ok(Some(to_rust_string(&value, context)?))
    };
    let Some(name) = get("name", context)? else {
        return Err(JsNativeError::typ()
            .with_message("CSS.registerProperty: 'name' is required")
            .into());
    };
    let inherits = descriptor.get(js_string!("inherits"), context)?;
    if inherits.is_undefined() {
        return Err(JsNativeError::typ()
            .with_message("CSS.registerProperty: 'inherits' is required")
            .into());
    }
    let inherits = inherits.to_boolean();
    let syntax = get("syntax", context)?.unwrap_or_else(|| "*".to_string());
    let initial_value = get("initialValue", context)?;

    let result = ctx.doc.borrow_mut().register_custom_property(
        &name,
        &syntax,
        inherits,
        initial_value.as_deref(),
    );
    let error = match result {
        Result_::SuccessfullyRegistered => return Ok(JsValue::undefined()),
        Result_::InvalidName => JsNativeError::syntax().with_message(format!(
            "CSS.registerProperty: '{name}' is not a valid custom property name"
        )),
        Result_::AlreadyRegistered => JsNativeError::error().with_message(format!(
            "CSS.registerProperty: '{name}' is already registered"
        )),
        Result_::InvalidSyntax => JsNativeError::syntax()
            .with_message(format!("CSS.registerProperty: invalid syntax '{syntax}'")),
        Result_::NoInitialValue => JsNativeError::syntax().with_message(
            "CSS.registerProperty: 'initialValue' is required for non-universal syntax",
        ),
        Result_::InvalidInitialValue | Result_::InitialValueNotComputationallyIndependent => {
            JsNativeError::syntax().with_message("CSS.registerProperty: invalid 'initialValue'")
        }
    };
    Err(error.into())
}

pub(super) fn css_escape(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let string = args
        .first()
        .unwrap_or(&JsValue::undefined())
        .to_string(context)?;
    let units: Vec<u16> = string.iter().collect();
    if units.len() == 1 && units[0] == 0x2d {
        return Ok(js_string!("\\-").into());
    }
    let first = units.first().copied().unwrap_or(0);
    let mut out: Vec<u16> = Vec::with_capacity(units.len());
    for (index, &code_unit) in units.iter().enumerate() {
        if code_unit == 0x0000 {
            out.push(0xfffd);
        } else if (0x0001..=0x001f).contains(&code_unit)
            || code_unit == 0x007f
            || (index == 0 && (0x30..=0x39).contains(&code_unit))
            || (index == 1 && (0x30..=0x39).contains(&code_unit) && first == 0x2d)
        {
            out.push(u16::from(b'\\'));
            let hex = format!("{code_unit:x}");
            for byte in hex.bytes() {
                out.push(u16::from(byte));
            }
            out.push(u16::from(b' '));
        } else if code_unit >= 0x0080
            || code_unit == 0x2d
            || code_unit == 0x5f
            || (0x30..=0x39).contains(&code_unit)
            || (0x41..=0x5a).contains(&code_unit)
            || (0x61..=0x7a).contains(&code_unit)
        {
            out.push(code_unit);
        } else {
            out.push(u16::from(b'\\'));
            out.push(code_unit);
        }
    }
    Ok(JsString::from(out.as_slice()).into())
}

pub(super) fn get_computed_style(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let Some(node_id) = args.first().and_then(node_id_of_value) else {
        return Err(boa_engine::JsNativeError::typ()
            .with_message("getComputedStyle: argument is not an Element")
            .into());
    };
    let pseudo_arg = args.get(1).filter(|value| !value.is_null_or_undefined());
    let pseudo = match pseudo_arg {
        Some(value) => Some(to_rust_string(value, context)?),
        None => None,
    };
    let selector = pseudo.as_deref().filter(|text| text.starts_with(':'));
    let proto = ctx.state.borrow().protos().computed_style.clone();
    let obj = match selector {
        None => JsObject::from_proto_and_data(Some(proto), NodeRef::new(node_id)),
        Some(selector) => JsObject::from_proto_and_data(
            Some(proto),
            PseudoStyleRef::new(node_id, StylePseudo::parse(selector)),
        ),
    };
    Ok(wrap_style_object(obj, context))
}
