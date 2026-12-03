use std::rc::Rc;

use boa_engine::object::JsObject;
use boa_engine::property::{PropertyDescriptor, PropertyKey};
use boa_engine::value::JsValue;
use boa_engine::{Context, JsResult, JsString};
use pageframe_dom::canvas::{
    Canvas2D, DrawState, FontSpec, Paint, Rgba, SmoothingQuality, TextAlign, TextBaseline,
};
use pageframe_dom::canvas::{Cap, Join};

use super::{GradientData, canvas_of, wrap_gradient};
use crate::dom::{NativeFnPtr, define_accessor, dom_ctx, js_str, to_rust_string};

const TEXT_ALIGNS: [(&str, TextAlign); 5] = [
    ("start", TextAlign::Start),
    ("end", TextAlign::End),
    ("left", TextAlign::Left),
    ("right", TextAlign::Right),
    ("center", TextAlign::Center),
];

const TEXT_BASELINES: [(&str, TextBaseline); 6] = [
    ("top", TextBaseline::Top),
    ("hanging", TextBaseline::Hanging),
    ("middle", TextBaseline::Middle),
    ("alphabetic", TextBaseline::Alphabetic),
    ("ideographic", TextBaseline::Ideographic),
    ("bottom", TextBaseline::Bottom),
];

const CAPS: [(&str, Cap); 3] = [
    ("butt", Cap::Butt),
    ("round", Cap::Round),
    ("square", Cap::Square),
];

const JOINS: [(&str, Join); 3] = [
    ("round", Join::Round),
    ("bevel", Join::Bevel),
    ("miter", Join::Miter),
];

const QUALITIES: [(&str, SmoothingQuality); 3] = [
    ("low", SmoothingQuality::Low),
    ("medium", SmoothingQuality::Medium),
    ("high", SmoothingQuality::High),
];

const FIXED: [(&str, &str); 7] = [
    ("direction", "inherit"),
    ("filter", "none"),
    ("letterSpacing", "0px"),
    ("wordSpacing", "0px"),
    ("fontKerning", "auto"),
    ("fontStretch", "normal"),
    ("fontVariantCaps", "normal"),
];

pub(super) fn init_accessors(proto: &JsObject, context: &mut Context) {
    let table: [(&str, NativeFnPtr, NativeFnPtr); 18] = [
        ("fillStyle", get_fill, set_fill),
        ("strokeStyle", get_stroke, set_stroke),
        ("globalAlpha", get_alpha, set_alpha),
        ("globalCompositeOperation", get_composite, set_composite),
        ("lineWidth", get_line_width, set_line_width),
        ("lineCap", get_line_cap, set_line_cap),
        ("lineJoin", get_line_join, set_line_join),
        ("miterLimit", get_miter, set_miter),
        ("lineDashOffset", get_dash_offset, set_dash_offset),
        ("font", get_font, set_font),
        ("textAlign", get_text_align, set_text_align),
        ("textBaseline", get_text_baseline, set_text_baseline),
        ("shadowColor", get_shadow_color, set_shadow_color),
        ("shadowBlur", get_shadow_blur, set_shadow_blur),
        ("shadowOffsetX", get_shadow_x, set_shadow_x),
        ("shadowOffsetY", get_shadow_y, set_shadow_y),
        ("imageSmoothingEnabled", get_smoothing, set_smoothing),
        ("imageSmoothingQuality", get_quality, set_quality),
    ];
    for (name, getter, setter) in table {
        define_accessor(proto, name, Some(getter), Some(setter), context);
    }
    for (name, value) in FIXED {
        let descriptor = PropertyDescriptor::builder()
            .value(js_str(value))
            .writable(true)
            .enumerable(true)
            .configurable(true)
            .build();
        let key = PropertyKey::from(JsString::from(name));
        let _ = proto.define_property_or_throw(key, descriptor, context);
    }
}

fn read<R>(this: &JsValue, read_fn: impl FnOnce(&DrawState) -> R) -> JsResult<R> {
    let canvas = canvas_of(this)?;
    let canvas = canvas.borrow();
    Ok(read_fn(canvas.state()))
}

fn write(this: &JsValue, write_fn: impl FnOnce(&mut Canvas2D)) -> JsResult<JsValue> {
    let canvas = canvas_of(this)?;
    write_fn(&mut canvas.borrow_mut());
    Ok(JsValue::undefined())
}

fn number(args: &[JsValue], context: &mut Context) -> JsResult<f64> {
    args.first().cloned().unwrap_or_default().to_number(context)
}

fn string(args: &[JsValue], context: &mut Context) -> JsResult<String> {
    to_rust_string(&args.first().cloned().unwrap_or_default(), context)
}

fn name_of<T: PartialEq + Copy>(table: &[(&'static str, T)], value: T) -> JsValue {
    js_str(
        table
            .iter()
            .find(|(_, entry)| *entry == value)
            .map_or("", |(entry_name, _)| entry_name),
    )
}

fn lookup<T: Copy>(table: &[(&str, T)], name: &str) -> Option<T> {
    table
        .iter()
        .find(|(entry_name, _)| *entry_name == name)
        .map(|(_, entry)| *entry)
}

fn paint_value(paint: &Paint, context: &mut Context) -> JsResult<JsValue> {
    Ok(match paint {
        Paint::Color(color) => js_str(&color.serialize()),
        Paint::Gradient(gradient) => {
            let ctx = dom_ctx(context)?;
            wrap_gradient(&ctx, Rc::clone(gradient), context)
        }
    })
}

fn paint_arg(args: &[JsValue], context: &mut Context) -> JsResult<Option<Paint>> {
    let value = args.first().cloned().unwrap_or_default();
    if let Some(object) = value.as_object()
        && let Some(data) = object.downcast_ref::<GradientData>()
    {
        return Ok(Some(Paint::Gradient(Rc::clone(&data.gradient))));
    }
    let text = to_rust_string(&value, context)?;
    Ok(Rgba::parse(&text).map(Paint::Color))
}

fn get_fill(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let paint = read(this, |state| state.fill.clone())?;
    paint_value(&paint, context)
}

fn set_fill(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let paint = paint_arg(args, context)?;
    write(this, |canvas| {
        if let Some(paint) = paint {
            canvas.state_mut().fill = paint;
        }
    })
}

fn get_stroke(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let paint = read(this, |state| state.stroke.clone())?;
    paint_value(&paint, context)
}

fn set_stroke(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let paint = paint_arg(args, context)?;
    write(this, |canvas| {
        if let Some(paint) = paint {
            canvas.state_mut().stroke = paint;
        }
    })
}

fn set_number(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
    valid: fn(f64) -> bool,
    apply: fn(&mut DrawState, f64),
) -> JsResult<JsValue> {
    let value = number(args, context)?;
    write(this, |canvas| {
        if value.is_finite() && valid(value) {
            apply(canvas.state_mut(), value);
        }
    })
}

fn get_alpha(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    read(this, |state| JsValue::from(state.global_alpha))
}

fn set_alpha(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    set_number(
        this,
        args,
        context,
        |val| (0.0..=1.0).contains(&val),
        |state, val| state.global_alpha = val,
    )
}

fn get_composite(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    read(this, |state| js_str(state.composite_name))
}

fn set_composite(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let name = string(args, context)?;
    write(this, |canvas| {
        canvas.set_composite(&name);
    })
}

fn get_line_width(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    read(this, |state| JsValue::from(state.line_width))
}

fn set_line_width(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    set_number(
        this,
        args,
        context,
        |val| val > 0.0,
        |state, val| state.line_width = val,
    )
}

fn get_line_cap(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    read(this, |state| name_of(&CAPS, state.line_cap))
}

fn set_line_cap(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let value = lookup(&CAPS, &string(args, context)?);
    write(this, |canvas| {
        if let Some(cap) = value {
            canvas.state_mut().line_cap = cap;
        }
    })
}

fn get_line_join(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    read(this, |state| name_of(&JOINS, state.line_join))
}

fn set_line_join(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let value = lookup(&JOINS, &string(args, context)?);
    write(this, |canvas| {
        if let Some(join) = value {
            canvas.state_mut().line_join = join;
        }
    })
}

fn get_miter(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    read(this, |state| JsValue::from(state.miter_limit))
}

fn set_miter(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    set_number(
        this,
        args,
        context,
        |val| val > 0.0,
        |state, val| state.miter_limit = val,
    )
}

fn get_dash_offset(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    read(this, |state| JsValue::from(state.dash_offset))
}

fn set_dash_offset(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    set_number(
        this,
        args,
        context,
        |_| true,
        |state, val| state.dash_offset = val,
    )
}

fn get_font(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    read(this, |state| js_str(&state.font.serialize()))
}

fn set_font(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let spec = FontSpec::parse(&string(args, context)?);
    write(this, |canvas| {
        if let Some(spec) = spec {
            canvas.state_mut().font = spec;
        }
    })
}

fn get_text_align(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    read(this, |state| name_of(&TEXT_ALIGNS, state.text_align))
}

fn set_text_align(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let value = lookup(&TEXT_ALIGNS, &string(args, context)?);
    write(this, |canvas| {
        if let Some(align) = value {
            canvas.state_mut().text_align = align;
        }
    })
}

fn get_text_baseline(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    read(this, |state| name_of(&TEXT_BASELINES, state.text_baseline))
}

fn set_text_baseline(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let value = lookup(&TEXT_BASELINES, &string(args, context)?);
    write(this, |canvas| {
        if let Some(baseline) = value {
            canvas.state_mut().text_baseline = baseline;
        }
    })
}

fn get_shadow_color(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    read(this, |state| js_str(&state.shadow_color.serialize()))
}

fn set_shadow_color(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let color = Rgba::parse(&string(args, context)?);
    write(this, |canvas| {
        if let Some(color) = color {
            canvas.state_mut().shadow_color = color;
        }
    })
}

fn get_shadow_blur(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    read(this, |state| JsValue::from(state.shadow_blur))
}

fn set_shadow_blur(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    set_number(
        this,
        args,
        context,
        |val| val >= 0.0,
        |state, val| state.shadow_blur = val,
    )
}

fn get_shadow_x(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    read(this, |state| JsValue::from(state.shadow_offset_x))
}

fn set_shadow_x(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    set_number(
        this,
        args,
        context,
        |_| true,
        |state, val| state.shadow_offset_x = val,
    )
}

fn get_shadow_y(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    read(this, |state| JsValue::from(state.shadow_offset_y))
}

fn set_shadow_y(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    set_number(
        this,
        args,
        context,
        |_| true,
        |state, val| state.shadow_offset_y = val,
    )
}

fn get_smoothing(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    read(this, |state| JsValue::from(state.image_smoothing))
}

fn set_smoothing(this: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let value = args.first().is_some_and(JsValue::to_boolean);
    write(this, |canvas| canvas.state_mut().image_smoothing = value)
}

fn get_quality(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    read(this, |state| name_of(&QUALITIES, state.smoothing_quality))
}

fn set_quality(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let value = lookup(&QUALITIES, &string(args, context)?);
    write(this, |canvas| {
        if let Some(quality) = value {
            canvas.state_mut().smoothing_quality = quality;
        }
    })
}
