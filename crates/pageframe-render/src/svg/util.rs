// Copyright 2023 the Vello Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use crate::{Paint, PaintScene};
use kurbo::{Affine, BezPath, Point, Rect, Stroke};
use peniko::color::{self, DynamicColor};
use peniko::{BlendMode, Blob, Color, Compose, Fill, ImageBrush, ImageData, Mix};

pub(super) fn to_affine(ts: &usvg::Transform) -> Affine {
    let usvg::Transform {
        sx,
        kx,
        ky,
        sy,
        tx,
        ty,
    } = ts;
    Affine::new([sx, ky, kx, sy, tx, ty].map(|&val| f64::from(val)))
}

pub(super) fn to_stroke(stroke: &usvg::Stroke) -> Stroke {
    let mut conv_stroke = Stroke::new(f64::from(stroke.width().get()))
        .with_caps(match stroke.linecap() {
            usvg::LineCap::Butt => kurbo::Cap::Butt,
            usvg::LineCap::Round => kurbo::Cap::Round,
            usvg::LineCap::Square => kurbo::Cap::Square,
        })
        .with_join(match stroke.linejoin() {
            usvg::LineJoin::Miter | usvg::LineJoin::MiterClip => kurbo::Join::Miter,
            usvg::LineJoin::Round => kurbo::Join::Round,
            usvg::LineJoin::Bevel => kurbo::Join::Bevel,
        })
        .with_miter_limit(f64::from(stroke.miterlimit().get()));
    if let Some(dash_array) = stroke.dasharray() {
        conv_stroke = conv_stroke.with_dashes(
            f64::from(stroke.dashoffset()),
            dash_array.iter().map(|&val| f64::from(val)),
        );
    }
    conv_stroke
}

pub(super) const fn to_fill(rule: usvg::FillRule) -> Fill {
    match rule {
        usvg::FillRule::NonZero => Fill::NonZero,
        usvg::FillRule::EvenOdd => Fill::EvenOdd,
    }
}

pub(super) fn stroked_outline(outline: &BezPath, style: &Stroke) -> BezPath {
    kurbo::stroke(
        outline.elements().iter().copied(),
        style,
        &kurbo::StrokeOpts::default(),
        0.05,
    )
}

pub(super) fn to_blend(blend_mode: usvg::BlendMode) -> BlendMode {
    let mix = match blend_mode {
        usvg::BlendMode::Normal => Mix::Normal,
        usvg::BlendMode::Multiply => Mix::Multiply,
        usvg::BlendMode::Screen => Mix::Screen,
        usvg::BlendMode::Overlay => Mix::Overlay,
        usvg::BlendMode::Darken => Mix::Darken,
        usvg::BlendMode::Lighten => Mix::Lighten,
        usvg::BlendMode::ColorDodge => Mix::ColorDodge,
        usvg::BlendMode::ColorBurn => Mix::ColorBurn,
        usvg::BlendMode::HardLight => Mix::HardLight,
        usvg::BlendMode::SoftLight => Mix::SoftLight,
        usvg::BlendMode::Difference => Mix::Difference,
        usvg::BlendMode::Exclusion => Mix::Exclusion,
        usvg::BlendMode::Hue => Mix::Hue,
        usvg::BlendMode::Saturation => Mix::Saturation,
        usvg::BlendMode::Color => Mix::Color,
        usvg::BlendMode::Luminosity => Mix::Luminosity,
        usvg::BlendMode::PlusLighter => {
            return BlendMode::new(Mix::Normal, Compose::PlusLighter);
        }
    };
    BlendMode::new(mix, Compose::SrcOver)
}

pub(super) fn to_bez_path(path: &usvg::Path) -> BezPath {
    let mut local_path = BezPath::new();
    let mut just_closed = false;
    let mut most_recent_initial = (0.0, 0.0);
    for elt in path.data().segments() {
        match elt {
            usvg::tiny_skia_path::PathSegment::MoveTo(pt) => {
                if std::mem::take(&mut just_closed) {
                    local_path.move_to(most_recent_initial);
                }
                most_recent_initial = (f64::from(pt.x), f64::from(pt.y));
                local_path.move_to(most_recent_initial);
            }
            usvg::tiny_skia_path::PathSegment::LineTo(pt) => {
                if std::mem::take(&mut just_closed) {
                    local_path.move_to(most_recent_initial);
                }
                local_path.line_to(Point::new(f64::from(pt.x), f64::from(pt.y)));
            }
            usvg::tiny_skia_path::PathSegment::QuadTo(pt1, pt2) => {
                if std::mem::take(&mut just_closed) {
                    local_path.move_to(most_recent_initial);
                }
                local_path.quad_to(
                    Point::new(f64::from(pt1.x), f64::from(pt1.y)),
                    Point::new(f64::from(pt2.x), f64::from(pt2.y)),
                );
            }
            usvg::tiny_skia_path::PathSegment::CubicTo(pt1, pt2, pt3) => {
                if std::mem::take(&mut just_closed) {
                    local_path.move_to(most_recent_initial);
                }
                local_path.curve_to(
                    Point::new(f64::from(pt1.x), f64::from(pt1.y)),
                    Point::new(f64::from(pt2.x), f64::from(pt2.y)),
                    Point::new(f64::from(pt3.x), f64::from(pt3.y)),
                );
            }
            usvg::tiny_skia_path::PathSegment::Close => {
                just_closed = true;
                local_path.close_path();
            }
        }
    }

    local_path
}

pub(super) fn into_image(
    image: image::ImageBuffer<image::Rgba<u8>, Vec<u8>>,
    rendering_mode: usvg::ImageRendering,
) -> ImageBrush {
    let quality = match rendering_mode {
        usvg::ImageRendering::HighQuality => peniko::ImageQuality::High,
        usvg::ImageRendering::OptimizeQuality | usvg::ImageRendering::Smooth => {
            peniko::ImageQuality::Medium
        }
        usvg::ImageRendering::OptimizeSpeed
        | usvg::ImageRendering::CrispEdges
        | usvg::ImageRendering::Pixelated => peniko::ImageQuality::Low,
    };

    let (width, height) = (image.width(), image.height());
    let image_data: Vec<u8> = image.into_vec();
    ImageBrush::new(ImageData {
        data: Blob::new(std::sync::Arc::new(image_data)),
        format: peniko::ImageFormat::Rgba8,
        alpha_type: peniko::ImageAlphaType::Alpha,
        width,
        height,
    })
    .with_quality(quality)
}

pub(super) fn to_brush(paint: &usvg::Paint, opacity: usvg::Opacity) -> Option<(Paint, Affine)> {
    match paint {
        usvg::Paint::Color(color) => Some((
            Paint::Solid(Color::from_rgba8(
                color.red,
                color.green,
                color.blue,
                opacity.to_u8(),
            )),
            Affine::IDENTITY,
        )),
        usvg::Paint::LinearGradient(gr) => {
            let stops: Vec<peniko::ColorStop> = gr
                .stops()
                .iter()
                .map(|stop| peniko::ColorStop {
                    offset: stop.offset().get(),
                    color: DynamicColor::from_alpha_color(Color::from_rgba8(
                        stop.color().red,
                        stop.color().green,
                        stop.color().blue,
                        (stop.opacity() * opacity).to_u8(),
                    )),
                })
                .collect();
            let start = Point::new(f64::from(gr.x1()), f64::from(gr.y1()));
            let end = Point::new(f64::from(gr.x2()), f64::from(gr.y2()));
            let arr = [
                gr.transform().sx,
                gr.transform().ky,
                gr.transform().kx,
                gr.transform().sy,
                gr.transform().tx,
                gr.transform().ty,
            ]
            .map(f64::from);
            let transform = Affine::new(arr);
            let gradient = peniko::Gradient::new_linear(start, end)
                .with_stops(stops.as_slice())
                .with_extend(to_extend(gr.spread_method()));
            Some((Paint::Gradient(gradient), transform))
        }
        usvg::Paint::RadialGradient(gr) => {
            let stops: Vec<peniko::ColorStop> = gr
                .stops()
                .iter()
                .map(|stop| peniko::ColorStop {
                    offset: stop.offset().get(),
                    color: DynamicColor::from_alpha_color(Color::from_rgba8(
                        stop.color().red,
                        stop.color().green,
                        stop.color().blue,
                        (stop.opacity() * opacity).to_u8(),
                    )),
                })
                .collect();

            let start_center = Point::new(f64::from(gr.fx()), f64::from(gr.fy()));
            let end_center = Point::new(f64::from(gr.cx()), f64::from(gr.cy()));
            let start_radius = gr.fr().get();
            let end_radius = gr.r().get();
            let arr = [
                gr.transform().sx,
                gr.transform().ky,
                gr.transform().kx,
                gr.transform().sy,
                gr.transform().tx,
                gr.transform().ty,
            ]
            .map(f64::from);
            let transform = Affine::new(arr);
            let gradient = peniko::Gradient::new_two_point_radial(
                start_center,
                start_radius,
                end_center,
                end_radius,
            )
            .with_stops(stops.as_slice())
            .with_extend(to_extend(gr.spread_method()));
            Some((Paint::Gradient(gradient), transform))
        }
        usvg::Paint::Pattern(_) => None,
    }
}

fn to_extend(spread_method: usvg::SpreadMethod) -> peniko::Extend {
    match spread_method {
        usvg::SpreadMethod::Pad => peniko::Extend::Pad,
        usvg::SpreadMethod::Reflect => peniko::Extend::Reflect,
        usvg::SpreadMethod::Repeat => peniko::Extend::Repeat,
    }
}

pub(super) fn default_error_handler<Scene: PaintScene>(scene: &mut Scene, node: &usvg::Node) {
    let Some(bb) = node.bounding_box() else {
        return;
    };
    let rect = Rect {
        x0: f64::from(bb.left()),
        y0: f64::from(bb.top()),
        x1: f64::from(bb.right()),
        y1: f64::from(bb.bottom()),
    };
    scene.fill(
        Fill::NonZero,
        Affine::IDENTITY,
        color::palette::css::RED.multiply_alpha(0.5),
        None,
        &rect,
    );
}

pub(super) fn decode_raw_raster_image(
    img: &usvg::ImageKind,
) -> Result<image::RgbaImage, image::ImageError> {
    let (data, format) = match img {
        usvg::ImageKind::JPEG(data) => (data, image::ImageFormat::Jpeg),
        usvg::ImageKind::PNG(data) => (data, image::ImageFormat::Png),
        usvg::ImageKind::GIF(data) => (data, image::ImageFormat::Gif),
        usvg::ImageKind::WEBP(data) => (data, image::ImageFormat::WebP),
        usvg::ImageKind::SVG(_) => unreachable!("SVG images are handled before raster decode"),
    };

    let dyn_image = image::load_from_memory_with_format(data, format)?;
    Ok(dyn_image.into_rgba8())
}
