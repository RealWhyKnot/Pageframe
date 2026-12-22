use super::{clip, pattern, render, util};
use crate::{Paint, PaintScene};
use kurbo::{Affine, BezPath, Rect, Stroke};
use peniko::color::{AlphaColor, DynamicColor, Srgb};
use peniko::{BlendMode, Color, Compose, Fill, Mix};
use usvg::{ColorInterpolation, Mask, MaskType, Node, Opacity};

const LUMA: [f32; 3] = [0.2126, 0.7152, 0.0722];

pub(super) fn keep_masked<Scene: PaintScene, Handler: FnMut(&mut Scene, &Node)>(
    scene: &mut Scene,
    mask: &Mask,
    transform: Affine,
    bounds: Rect,
    error_handler: &mut Handler,
) {
    let mut next = Some(mask);
    while let Some(mask) = next {
        scene.push_layer(
            Fill::NonZero,
            BlendMode::new(Mix::Normal, Compose::DestIn),
            1.0,
            Affine::IDENTITY,
            &bounds,
            None,
            None,
        );
        let area = mask.rect();
        let area = Rect::new(
            f64::from(area.left()),
            f64::from(area.top()),
            f64::from(area.right()),
            f64::from(area.bottom()),
        );
        scene.push_clip_layer(Fill::NonZero, transform, &area);
        match mask.kind() {
            MaskType::Alpha => {
                render::render_nodes(scene, mask.root(), transform, error_handler);
            }
            MaskType::Luminance => {
                let luminance = Luminance {
                    space: mask.color_interpolation(),
                    bounds,
                };
                luminance.draw_nodes(scene, mask.root(), transform, 1.0);
            }
        }
        scene.pop_layer();
        scene.pop_layer();
        next = mask.mask();
    }
}

struct Luminance {
    space: ColorInterpolation,
    bounds: Rect,
}

enum Ink<'style> {
    Fill(Fill),
    Stroke(&'style Stroke),
}

impl Luminance {
    fn draw_nodes(
        &self,
        scene: &mut impl PaintScene,
        group: &usvg::Group,
        transform: Affine,
        opacity: f32,
    ) {
        for node in group.children() {
            match node {
                Node::Group(child) => self.draw_group(scene, child, transform, opacity),
                Node::Path(path) if path.is_visible() => {
                    self.draw_path(scene, path, transform, opacity);
                }
                Node::Image(image) if image.is_visible() => {
                    self.draw_image(scene, image, transform, opacity);
                }
                Node::Text(text) => {
                    self.draw_nodes(scene, text.flattened(), transform, opacity);
                }
                Node::Path(_) | Node::Image(_) => {}
            }
        }
    }

    fn draw_group(
        &self,
        scene: &mut impl PaintScene,
        group: &usvg::Group,
        parent_transform: Affine,
        opacity: f32,
    ) {
        let transform = parent_transform * util::to_affine(&group.transform());
        let outlines = group
            .clip_path()
            .and_then(clip::outlines)
            .unwrap_or_default();
        for outline in &outlines {
            scene.push_clip_layer(outline.fill, transform * outline.transform, &outline.path);
        }
        self.draw_nodes(scene, group, transform, opacity * group.opacity().get());
        for _ in &outlines {
            scene.pop_layer();
        }
    }

    fn draw_path(
        &self,
        scene: &mut impl PaintScene,
        path: &usvg::Path,
        transform: Affine,
        opacity: f32,
    ) {
        let outline = util::to_bez_path(path);
        let style = path.stroke().map(util::to_stroke);
        let fill = path.fill().map(|fill| {
            (
                fill.paint(),
                fill.opacity(),
                Ink::Fill(util::to_fill(fill.rule())),
            )
        });
        let stroke = path
            .stroke()
            .zip(style.as_ref())
            .map(|(stroke, style)| (stroke.paint(), stroke.opacity(), Ink::Stroke(style)));
        let order = match path.paint_order() {
            usvg::PaintOrder::FillAndStroke => [fill, stroke],
            usvg::PaintOrder::StrokeAndFill => [stroke, fill],
        };
        for (paint, own_opacity, ink) in order.into_iter().flatten() {
            let opacity = Opacity::new_clamped(own_opacity.get() * opacity);
            self.draw_ink(scene, paint, opacity, &ink, transform, &outline);
        }
    }

    fn draw_ink(
        &self,
        scene: &mut impl PaintScene,
        paint: &usvg::Paint,
        opacity: Opacity,
        ink: &Ink<'_>,
        transform: Affine,
        outline: &BezPath,
    ) {
        if let usvg::Paint::Pattern(tile) = paint {
            let stroked;
            let (shape, rule) = match ink {
                Ink::Fill(rule) => (outline, *rule),
                Ink::Stroke(style) => {
                    stroked = util::stroked_outline(outline, style);
                    (&stroked, Fill::NonZero)
                }
            };
            let area = pattern::Area {
                shape,
                rule,
                transform,
                opacity: 1.0,
            };
            pattern::paint_with(scene, tile, &area, |scene, transform| {
                self.draw_nodes(scene, tile.root(), transform, opacity.get());
            });
            return;
        }
        let Some((paint, brush_transform)) = util::to_brush(paint, opacity) else {
            return;
        };
        let white = every_color(&paint, |color| self.of(color) > 0.999);
        let black = every_color(&paint, |color| self.of(color) < 0.001);
        let draw = |scene: &mut _, paint: &Paint| {
            draw_shape(scene, paint, brush_transform, ink, transform, outline);
        };
        if white {
            draw(scene, &paint);
            return;
        }
        self.push(scene, Compose::DestOut);
        draw(scene, &paint);
        scene.pop_layer();
        if !black {
            self.push(scene, Compose::Plus);
            let lit = recolored(paint, |color| {
                let light = self.of(color);
                color.multiply_alpha(light)
            });
            draw(scene, &lit);
            scene.pop_layer();
        }
    }

    fn draw_image(
        &self,
        scene: &mut impl PaintScene,
        image: &usvg::Image,
        transform: Affine,
        opacity: f32,
    ) {
        if let usvg::ImageKind::SVG(svg) = image.kind() {
            self.draw_nodes(scene, svg.root(), transform, opacity);
            return;
        }
        let Ok(mut pixels) = util::decode_raw_raster_image(image.kind()) else {
            return;
        };
        let mode = image.rendering_mode();
        self.push(scene, Compose::DestOut);
        let brush = util::into_image(pixels.clone(), mode).multiply_alpha(opacity);
        scene.draw_image(brush.as_ref(), transform);
        scene.pop_layer();
        for pixel in pixels.pixels_mut() {
            let [red, green, blue, alpha] = pixel.0;
            let color = Color::from_rgba8(red, green, blue, alpha);
            let lit = color.multiply_alpha(self.of(color)).to_rgba8();
            pixel.0[3] = lit.a;
        }
        self.push(scene, Compose::Plus);
        let brush = util::into_image(pixels, mode).multiply_alpha(opacity);
        scene.draw_image(brush.as_ref(), transform);
        scene.pop_layer();
    }

    fn push(&self, scene: &mut impl PaintScene, compose: Compose) {
        scene.push_layer(
            Fill::NonZero,
            BlendMode::new(Mix::Normal, compose),
            1.0,
            Affine::IDENTITY,
            &self.bounds,
            None,
            None,
        );
    }

    fn of(&self, color: Color) -> f32 {
        let [red, green, blue, _] = match self.space {
            ColorInterpolation::SRGB => color.components,
            ColorInterpolation::LinearRGB => {
                color.convert::<peniko::color::LinearSrgb>().components
            }
        };
        LUMA[0] * red + LUMA[1] * green + LUMA[2] * blue
    }
}

fn draw_shape(
    scene: &mut impl PaintScene,
    paint: &Paint,
    brush_transform: Affine,
    ink: &Ink<'_>,
    transform: Affine,
    outline: &BezPath,
) {
    match ink {
        Ink::Fill(rule) => scene.fill(
            *rule,
            transform,
            paint.as_ref(),
            Some(brush_transform),
            outline,
        ),
        Ink::Stroke(style) => scene.stroke(
            style,
            transform,
            paint.as_ref(),
            Some(brush_transform),
            outline,
        ),
    }
}

fn every_color(paint: &Paint, holds: impl Fn(Color) -> bool) -> bool {
    match paint {
        Paint::Solid(color) => holds(*color),
        Paint::Gradient(gradient) => gradient
            .stops
            .iter()
            .all(|stop| holds(stop.color.to_alpha_color())),
        _ => false,
    }
}

fn recolored(paint: Paint, change: impl Fn(Color) -> Color) -> Paint {
    match paint {
        Paint::Solid(color) => Paint::Solid(change(color)),
        Paint::Gradient(mut gradient) => {
            for stop in gradient.stops.iter_mut() {
                let color: AlphaColor<Srgb> = stop.color.to_alpha_color();
                stop.color = DynamicColor::from_alpha_color(change(color));
            }
            Paint::Gradient(gradient)
        }
        paint => paint,
    }
}
