use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::{JsArray, JsArrayBuffer};
use boa_engine::property::Attribute;
use boa_engine::value::JsValue;
use boa_engine::{Context, JsNativeError, JsResult, JsString};
use pageframe_dom::canvas::{
    Canvas2D, Gradient, GradientKind, ImageSource, Rgba, TextMetrics, with_fonts,
};
use pageframe_dom::canvas::{MAX_AREA, Rect};
use pageframe_dom::local_name;
use pageframe_dom::node::{PixelFormat, RasterImageData, nv12_to_rgba};

use super::ops::{apply, arg, finite, index_size, nums, required};
use super::{GradientData, bytes_value, canvas_of, gradient_object};
use crate::convert::saturate;
use crate::dom::{dom_ctx, dom_exception, node_id_of_value, to_rust_string};

fn text_args(
    args: &[JsValue],
    name: &str,
    context: &mut Context,
) -> JsResult<(String, (f64, f64), Option<f64>)> {
    required(args, 3, name)?;
    let text = to_rust_string(&arg(args, 0), context)?;
    let pos_x = arg(args, 1).to_number(context)?;
    let pos_y = arg(args, 2).to_number(context)?;
    let max = match args.get(3) {
        Some(val) if !val.is_undefined() => Some(val.to_number(context)?),
        _ => None,
    };
    Ok((text, (pos_x, pos_y), max))
}

pub(super) fn fill_text(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (text, at, max) = text_args(args, "fillText", context)?;
    let canvas = canvas_of(this)?;
    let ctx = dom_ctx(context)?;
    let doc = ctx.doc.borrow();
    with_fonts(&doc, |fonts| {
        canvas.borrow_mut().fill_text(fonts, &text, at, max);
    });
    Ok(JsValue::undefined())
}

pub(super) fn stroke_text(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (text, at, max) = text_args(args, "strokeText", context)?;
    let canvas = canvas_of(this)?;
    let ctx = dom_ctx(context)?;
    let doc = ctx.doc.borrow();
    with_fonts(&doc, |fonts| {
        canvas.borrow_mut().stroke_text(fonts, &text, at, max);
    });
    Ok(JsValue::undefined())
}

fn metrics_object(metrics: &TextMetrics, context: &mut Context) -> JsValue {
    let fields = [
        ("width", metrics.width),
        ("actualBoundingBoxLeft", metrics.actual_left),
        ("actualBoundingBoxRight", metrics.actual_right),
        ("actualBoundingBoxAscent", metrics.actual_ascent),
        ("actualBoundingBoxDescent", metrics.actual_descent),
        ("fontBoundingBoxAscent", metrics.font_ascent),
        ("fontBoundingBoxDescent", metrics.font_descent),
        ("emHeightAscent", metrics.em_ascent),
        ("emHeightDescent", metrics.em_descent),
        ("hangingBaseline", metrics.hanging_baseline),
        ("alphabeticBaseline", metrics.alphabetic_baseline),
        ("ideographicBaseline", metrics.ideographic_baseline),
    ];
    let mut init = ObjectInitializer::new(context);
    for (name, value) in fields {
        init.property(JsString::from(name), value, Attribute::all());
    }
    init.build().into()
}

pub(super) fn measure_text(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    required(args, 1, "measureText")?;
    let text = to_rust_string(&arg(args, 0), context)?;
    let canvas = canvas_of(this)?;
    let ctx = dom_ctx(context)?;
    let metrics = {
        let doc = ctx.doc.borrow();
        with_fonts(&doc, |fonts| canvas.borrow().measure_text(fonts, &text))
    };
    let metrics = metrics.unwrap_or_default();
    Ok(metrics_object(&metrics, context))
}

pub(super) fn set_line_dash(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    required(args, 1, "setLineDash")?;
    let Some(object) = arg(args, 0).as_object().filter(|obj| obj.is_array()) else {
        return Err(JsNativeError::typ()
            .with_message("Failed to execute 'setLineDash' on 'CanvasRenderingContext2D': The provided value cannot be converted to a sequence.")
            .into());
    };
    let array = JsArray::from_object(object)?;
    let mut segments = Vec::new();
    for index in 0..array.length(context)?.min(65_536) {
        segments.push(array.get(index, context)?.to_number(context)?);
    }
    apply(this, |canvas| {
        canvas.set_line_dash(&segments);
    })
}

pub(super) fn get_line_dash(
    this: &JsValue,
    _: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let values: Vec<JsValue> = canvas_of(this)?
        .borrow()
        .state()
        .dash
        .iter()
        .copied()
        .map(JsValue::from)
        .collect();
    Ok(JsArray::from_iter(values, context).into())
}

fn gradient(kind: GradientKind, context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    Ok(gradient_object(&ctx, Gradient::new(kind), context))
}

fn out_of_memory() -> boa_engine::JsError {
    JsNativeError::range()
        .with_message("Out of memory at ImageData creation")
        .into()
}

fn non_finite() -> boa_engine::JsError {
    JsNativeError::typ()
        .with_message("The provided double value is non-finite.")
        .into()
}

pub(super) fn create_linear_gradient(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    required(args, 4, "createLinearGradient")?;
    let [x0, y0, x1, y1] = nums(args, context)?;
    if !finite(&[x0, y0, x1, y1]) {
        return Err(non_finite());
    }
    gradient(GradientKind::Linear { x0, y0, x1, y1 }, context)
}

pub(super) fn create_radial_gradient(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    required(args, 6, "createRadialGradient")?;
    let [x0, y0, r0, x1, y1, r1] = nums(args, context)?;
    if !finite(&[x0, y0, r0, x1, y1, r1]) {
        return Err(non_finite());
    }
    if r0 < 0.0 || r1 < 0.0 {
        let radius = if r0 < 0.0 { r0 } else { r1 };
        return Err(index_size(
            context,
            &format!("The radius provided ({radius}) is negative."),
        ));
    }
    gradient(
        GradientKind::Radial {
            x0,
            y0,
            r0,
            x1,
            y1,
            r1,
        },
        context,
    )
}

pub(super) fn create_conic_gradient(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    required(args, 3, "createConicGradient")?;
    let [angle, pos_x, pos_y] = nums(args, context)?;
    if !finite(&[angle, pos_x, pos_y]) {
        return Err(non_finite());
    }
    gradient(
        GradientKind::Conic {
            angle,
            x: pos_x,
            y: pos_y,
        },
        context,
    )
}

pub(super) fn add_color_stop(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let gradient = this
        .as_object()
        .and_then(|obj| {
            obj.downcast_ref::<GradientData>()
                .map(|data| Rc::clone(&data.gradient))
        })
        .ok_or_else(|| JsNativeError::typ().with_message("not a CanvasGradient"))?;
    if args.len() < 2 {
        return Err(JsNativeError::typ()
            .with_message(
                "Failed to execute 'addColorStop' on 'CanvasGradient': 2 arguments required.",
            )
            .into());
    }
    let offset = arg(args, 0).to_number(context)?;
    if !offset.is_finite() {
        return Err(non_finite());
    }
    if !(0.0..=1.0).contains(&offset) {
        return Err(index_size(
            context,
            &format!("The provided value ({offset}) is outside the range (0.0, 1.0)."),
        ));
    }
    let text = to_rust_string(&arg(args, 1), context)?;
    let Some(color) = Rgba::parse(&text) else {
        return Err(dom_exception(
            context,
            "SyntaxError",
            &format!("The value provided ('{text}') could not be parsed as a color."),
        ));
    };
    gradient.borrow_mut().add_stop(offset, color);
    Ok(JsValue::undefined())
}

enum Pixels {
    Canvas(Rc<RefCell<Canvas2D>>),
    Image(RasterImageData, bool),
}

fn image_source(value: &JsValue, context: &mut Context) -> JsResult<Option<Pixels>> {
    if let Ok(canvas) = canvas_of(value) {
        return Ok(Some(Pixels::Canvas(canvas)));
    }
    let Some(node_id) = node_id_of_value(value) else {
        return Err(JsNativeError::typ()
            .with_message("Failed to execute 'drawImage' on 'CanvasRenderingContext2D': The provided value is not of type '(CanvasImageSource or VideoFrame)'.")
            .into());
    };
    let ctx = dom_ctx(context)?;
    if let Some((_, canvas)) = ctx.state.borrow().canvas.contexts.get(&node_id) {
        return Ok(Some(Pixels::Canvas(Rc::clone(canvas))));
    }
    let doc = ctx.doc.borrow();
    Ok(doc
        .get_node(node_id)
        .and_then(|node| node.element_data())
        .filter(|element| element.name.local != local_name!("canvas"))
        .and_then(|element| {
            let raster = element.raster_image_data()?;
            let known_opaque = element.name.local == local_name!("video")
                && ctx
                    .state
                    .borrow()
                    .media
                    .is_decoded_frame(node_id, raster.data.as_ref());
            Some(Pixels::Image(raster.clone(), known_opaque))
        }))
}

fn draw_rects(args: &[JsValue], size: (f64, f64), context: &mut Context) -> JsResult<(Rect, Rect)> {
    let full = Rect::new(0.0, 0.0, size.0, size.1);
    match args.len() {
        0..=2 => Err(JsNativeError::typ()
            .with_message("Failed to execute 'drawImage' on 'CanvasRenderingContext2D': 3 arguments required.")
            .into()),
        3 | 4 => {
            let [dx, dy] = nums(&args[1..], context)?;
            Ok((full, Rect::new(dx, dy, dx + size.0, dy + size.1)))
        }
        5..=8 => {
            let [dx, dy, dw, dh] = nums(&args[1..], context)?;
            Ok((full, Rect::new(dx, dy, dx + dw, dy + dh)))
        }
        _ => {
            let [sx, sy, sw, sh, dx, dy, dw, dh] = nums(&args[1..], context)?;
            Ok((
                Rect::new(sx, sy, sx + sw, sy + sh),
                Rect::new(dx, dy, dx + dw, dy + dh),
            ))
        }
    }
}

fn draw_canvas_image(
    target: &mut Canvas2D,
    image: &ImageSource<'_>,
    src: Rect,
    dst: Rect,
    opaque: bool,
) {
    if opaque {
        target.draw_opaque_image(image, src, dst);
    } else {
        target.draw_image(image, src, dst);
    }
}

pub(super) fn draw_image(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let target = canvas_of(this)?;
    let Some(source) = image_source(&arg(args, 0), context)? else {
        draw_rects(args, (0.0, 0.0), context)?;
        return Ok(JsValue::undefined());
    };
    match source {
        Pixels::Canvas(src) => {
            let size = {
                let canvas = src.borrow();
                (f64::from(canvas.width()), f64::from(canvas.height()))
            };
            let (src_rect, dst_rect) = draw_rects(args, size, context)?;
            if Rc::ptr_eq(&src, &target) {
                let (width, height, pixels, opaque) = {
                    let canvas = src.borrow();
                    (
                        canvas.width(),
                        canvas.height(),
                        canvas.premultiplied_pixels().to_vec(),
                        canvas.is_known_opaque(),
                    )
                };
                let image = ImageSource {
                    width,
                    height,
                    premultiplied: &pixels,
                };
                draw_canvas_image(&mut target.borrow_mut(), &image, src_rect, dst_rect, opaque);
            } else {
                let src_ref = src.borrow();
                let image = ImageSource {
                    width: src_ref.width(),
                    height: src_ref.height(),
                    premultiplied: src_ref.premultiplied_pixels(),
                };
                draw_canvas_image(
                    &mut target.borrow_mut(),
                    &image,
                    src_rect,
                    dst_rect,
                    src_ref.is_known_opaque(),
                );
            }
        }
        Pixels::Image(raster, known_opaque) => {
            let size = (f64::from(raster.width), f64::from(raster.height));
            let (src_rect, dst_rect) = draw_rects(args, size, context)?;
            let pixels = raster.data.as_ref();
            let opaque = known_opaque
                || raster.opaque
                || matches!(raster.format, PixelFormat::Nv12(_))
                || (raster.format == PixelFormat::Rgba8
                    && pixels.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
            if raster.format == PixelFormat::Bgra8 && opaque {
                let image = ImageSource {
                    width: raster.width,
                    height: raster.height,
                    premultiplied: pixels,
                };
                target
                    .borrow_mut()
                    .draw_opaque_bgra_image(&image, src_rect, dst_rect);
            } else {
                let data = match raster.format {
                    PixelFormat::Rgba8 if opaque => Cow::Borrowed(pixels),
                    PixelFormat::Rgba8 => Cow::Owned(ImageSource::premultiply(pixels)),
                    PixelFormat::Bgra8 => Cow::Owned(ImageSource::from_bgra(pixels, false)),
                    PixelFormat::Nv12(color) => {
                        Cow::Owned(nv12_to_rgba(pixels, raster.width, raster.height, color))
                    }
                };
                let image = ImageSource {
                    width: raster.width,
                    height: raster.height,
                    premultiplied: &data,
                };
                draw_canvas_image(&mut target.borrow_mut(), &image, src_rect, dst_rect, opaque);
            }
        }
    }
    Ok(JsValue::undefined())
}

pub(super) fn context_attributes(context: &mut Context) -> JsValue {
    let mut init = ObjectInitializer::new(context);
    init.property(JsString::from("alpha"), true, Attribute::all());
    init.property(
        JsString::from("colorSpace"),
        JsString::from("srgb"),
        Attribute::all(),
    );
    init.property(JsString::from("desynchronized"), false, Attribute::all());
    init.property(
        JsString::from("willReadFrequently"),
        false,
        Attribute::all(),
    );
    init.build().into()
}

pub(super) fn read_pixels(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let canvas = canvas_of(&arg(args, 0))?;
    let [left, top, width, height] = nums(&args[1.min(args.len())..], context)?;
    let (width, height) = (saturate::<u32>(width), saturate::<u32>(height));
    if u64::from(width) * u64::from(height) > MAX_AREA {
        return Err(out_of_memory());
    }
    let bytes = canvas
        .borrow()
        .get_image_data(saturate(left), saturate(top), width, height);
    Ok(bytes_value(&bytes, context))
}

pub(super) fn write_pixels(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let canvas = canvas_of(&arg(args, 0))?;
    let buffer = arg(args, 1)
        .as_object()
        .and_then(|object| JsArrayBuffer::from_object(object).ok())
        .ok_or_else(|| JsNativeError::typ().with_message("expected ArrayBuffer"))?;
    let rest = &args[2.min(args.len())..];
    let [
        width,
        height,
        left,
        top,
        dirty_x,
        dirty_y,
        dirty_width,
        dirty_height,
    ] = nums(rest, context)?;
    let data = buffer.data().map_or_default(|bytes| bytes.to_vec());
    let dirty = Rect::new(
        dirty_x,
        dirty_y,
        dirty_x + dirty_width,
        dirty_y + dirty_height,
    );
    let size = (saturate::<u32>(width), saturate::<u32>(height));
    canvas
        .borrow_mut()
        .put_image_data(&data, size, (saturate(left), saturate(top)), dirty);
    Ok(JsValue::undefined())
}

#[cfg(test)]
mod tests {
    use pageframe_dom::DocumentConfig;

    use crate::ScriptDocument;

    #[test]
    fn draw_image_canvas_zero_clone_self_draw_and_clip_paths() {
        let mut doc =
            ScriptDocument::from_html("<!doctype html><body></body>", DocumentConfig::default());
        doc.eval(
            r##"
const src = new OffscreenCanvas(4, 4);
const sctx = src.getContext("2d");
sctx.fillStyle = "#ff0000";
sctx.fillRect(0, 0, 4, 4);

const alphaSrc = new OffscreenCanvas(4, 4);
const actx = alphaSrc.getContext("2d");
actx.fillStyle = "rgba(0, 0, 255, 0.5)";
actx.fillRect(1, 1, 2, 2);

const dst = new OffscreenCanvas(8, 4);
const dctx = dst.getContext("2d");
dctx.save();
dctx.beginPath();
dctx.rect(1, 1, 5, 2);
dctx.clip();
dctx.drawImage(src, 0, 0);
dctx.drawImage(alphaSrc, 0, 0);
dctx.restore();
dctx.drawImage(dst, 4, 0);

const px = (x, y) => {
    const d = dctx.getImageData(x, y, 1, 1).data;
    return [d[0], d[1], d[2], d[3]].join(",");
};
__pageframe_send_message([px(0, 0), px(1, 1), px(2, 1), px(3, 1), px(5, 1), px(6, 1), px(7, 1)].join("|"));
"##,
        );
        assert_eq!(doc.take_js_errors(), Vec::<String>::new());
        let out = doc.take_messages().join("");
        let parts: Vec<&str> = out.split('|').collect();
        assert_eq!(parts[0], "0,0,0,0");
        assert_eq!(parts[1], "127,0,128,255");
        assert_eq!(parts[2], "127,0,128,255");
        assert_eq!(parts[3], "255,0,0,255");
        assert_eq!(parts[4], "127,0,128,255");
        assert_eq!(parts[5], "127,0,128,255");
        assert_eq!(parts[6], "255,0,0,255");
    }

    #[test]
    fn draw_image_reads_opaque_bgra_video_frame() {
        use pageframe_dom::Document as _;
        use pageframe_dom::node::PixelFormat;
        use std::sync::Arc;

        let mut doc = ScriptDocument::from_html(
            "<!doctype html><body><video id='v'></video><canvas id='c' width='2' height='2'></canvas></body>",
            DocumentConfig::default(),
        );
        let video_id = doc.inner().query_selector("#v").unwrap().unwrap();
        let bgra = vec![40, 120, 220, 0, 10, 50, 200, 0, 0, 255, 0, 0, 255, 0, 0, 0];
        pageframe_dom::media::present_frame(
            &mut doc.inner_mut(),
            video_id,
            2,
            2,
            Arc::new(bgra),
            PixelFormat::Bgra8,
            true,
        );
        doc.eval(
            r#"
const v = document.getElementById("v");
const c = document.getElementById("c");
const ctx = c.getContext("2d");
ctx.drawImage(v, 0, 0);
const d = ctx.getImageData(0, 0, 2, 2).data;
__pageframe_send_message([...d].join(","));
"#,
        );
        assert_eq!(doc.take_js_errors(), Vec::<String>::new());
        assert_eq!(
            doc.take_messages().join(""),
            "220,120,40,255,200,50,10,255,0,255,0,255,0,0,255,255"
        );
    }
}
