use super::{
    ElementCx, PageframeDomPainter,
    box_geometry::{snap_span, whole_px_extent},
    broken_image,
};
use crate::color::Color;
use crate::layers::LayerManager;
use crate::sizing::compute_object_fit;
use crate::text::TextPaintOptions;
use kurbo::{Affine, Rect, Stroke, Vec2};
use num_traits::ToPrimitive as _;
use pageframe_dom::CopyStyleGetters;
use pageframe_dom::node::{Nv12Color, PixelFormat, RasterImageData, SpecialElementData};
use pageframe_render::{Nv12ColorSpace, Nv12Image, PaintRef, PaintScene};
use peniko::{BlendMode, Fill, ImageData, ImageSampler};
use style::values::computed::CSSPixelLength;
use style::values::specified::image::ImageRendering;

pub(super) fn to_image_quality(image_rendering: ImageRendering) -> peniko::ImageQuality {
    match image_rendering {
        ImageRendering::Auto => peniko::ImageQuality::Medium,
        ImageRendering::CrispEdges | ImageRendering::Pixelated => peniko::ImageQuality::Low,
    }
}

#[cfg(feature = "svg")]
pub(super) fn svg_viewport_affine(
    svg: &pageframe_dom::node::SvgImageData,
    width: f32,
    height: f32,
) -> Affine {
    let transform = svg.viewport_transform(width, height);
    Affine::new(
        [
            transform.sx,
            transform.ky,
            transform.kx,
            transform.sy,
            transform.tx,
            transform.ty,
        ]
        .map(f64::from),
    )
}

fn paint_raster_image(
    scene: &mut impl PaintScene,
    image: &RasterImageData,
    quality: peniko::ImageQuality,
    transform: Affine,
) {
    match image.format {
        PixelFormat::Nv12(color) => {
            let nv12 = Nv12Image {
                data: image.data.clone(),
                width: image.width,
                height: image.height,
                color_space: to_nv12_color_space(color),
                sampler: ImageSampler {
                    x_extend: peniko::Extend::Pad,
                    y_extend: peniko::Extend::Pad,
                    quality,
                    alpha: 1.0,
                },
            };
            let rect = Rect::new(0.0, 0.0, f64::from(image.width), f64::from(image.height));
            scene.fill(
                Fill::NonZero,
                transform,
                PaintRef::Custom(&nv12),
                None,
                &rect,
            );
        }
        PixelFormat::Rgba8 | PixelFormat::Bgra8 => {
            let mut brush = to_peniko_image(image, quality);
            brush.sampler.x_extend = peniko::Extend::Pad;
            brush.sampler.y_extend = peniko::Extend::Pad;
            scene.draw_image(brush.as_ref(), transform);
        }
    }
}

fn to_nv12_color_space(color: Nv12Color) -> Nv12ColorSpace {
    match color {
        Nv12Color::Bt709Limited => Nv12ColorSpace::Bt709Limited,
        Nv12Color::Bt709Full => Nv12ColorSpace::Bt709Full,
        Nv12Color::Bt601Limited => Nv12ColorSpace::Bt601Limited,
        Nv12Color::Bt601Full => Nv12ColorSpace::Bt601Full,
    }
}

pub(super) fn to_peniko_image(
    image: &RasterImageData,
    quality: peniko::ImageQuality,
) -> peniko::ImageBrush {
    let (data, format) = match image.format {
        PixelFormat::Rgba8 => (image.data.clone(), peniko::ImageFormat::Rgba8),
        PixelFormat::Bgra8 => (image.data.clone(), peniko::ImageFormat::Bgra8),
        PixelFormat::Nv12(color) => {
            let rgba = pageframe_render::nv12_to_rgba(
                image.data.data(),
                image.width,
                image.height,
                to_nv12_color_space(color),
            );
            (
                peniko::Blob::new(std::sync::Arc::new(rgba)),
                peniko::ImageFormat::Rgba8,
            )
        }
    };
    peniko::ImageBrush {
        image: ImageData {
            data,
            format,
            width: image.width,
            height: image.height,
            alpha_type: peniko::ImageAlphaType::Alpha,
        },
        sampler: ImageSampler {
            x_extend: peniko::Extend::Repeat,
            y_extend: peniko::Extend::Repeat,
            quality,
            alpha: 1.0,
        },
    }
}

impl ElementCx<'_, '_> {
    pub(super) fn with_replaced_content_clip<S: PaintScene>(
        &self,
        scene: &mut S,
        container_size: taffy::Size<f32>,
        paint_size: taffy::Size<f32>,
        x_offset: f32,
        y_offset: f32,
        paint: impl FnOnce(&mut S),
    ) {
        let overflows = x_offset < 0.0
            || y_offset < 0.0
            || x_offset + paint_size.width > container_size.width
            || y_offset + paint_size.height > container_size.height;
        let pushed = if !overflows {
            false
        } else if !self.frame.has_border_radius() {
            self.context.layer_manager.maybe_push_layer(
                scene,
                true,
                BlendMode::default(),
                1.0,
                self.transform,
                &self.frame.content_box,
                None,
                None,
            )
        } else {
            self.context.layer_manager.maybe_push_layer(
                scene,
                true,
                BlendMode::default(),
                1.0,
                self.transform,
                &self.frame.content_box_shape(),
                None,
                None,
            )
        };
        paint(scene);
        LayerManager::maybe_pop_layer(scene, pushed);
    }

    fn draw_image_fallback(&self, scene: &mut impl PaintScene) {
        let SpecialElementData::ImageFallback(fallback) = &self.element.special_data else {
            return;
        };
        if fallback.loading {
            return;
        }
        let rect = self.frame.content_box;
        if fallback.inset != 0.0 && rect.width() > 0.0 && rect.height() > 0.0 {
            let stroke = self.scale.min(rect.width()).min(rect.height());
            for edge in [
                Rect::new(rect.x0, rect.y0, rect.x1, rect.y0 + stroke),
                Rect::new(rect.x0, rect.y1 - stroke, rect.x1, rect.y1),
                Rect::new(rect.x0, rect.y0, rect.x0 + stroke, rect.y1),
                Rect::new(rect.x1 - stroke, rect.y0, rect.x1, rect.y1),
            ] {
                scene.fill(
                    Fill::NonZero,
                    self.transform,
                    Color::from_rgba8(192, 192, 192, 255),
                    None,
                    &edge,
                );
            }
        }
        let inset = f64::from(fallback.inset) * self.scale;
        let clip = Rect::new(
            rect.x0 + inset,
            rect.y0 + inset,
            (rect.x1 - inset).max(rect.x0 + inset),
            (rect.y1 - inset).max(rect.y0 + inset),
        );
        let transform = self.transform * Affine::translate((rect.x0 + inset, rect.y0 + inset));
        self.context.layer_manager.maybe_with_layer(
            scene,
            true,
            BlendMode::default(),
            1.0,
            self.transform,
            &clip,
            None,
            None,
            |scene| {
                broken_image::draw_broken_image_icon(scene, &fallback.layout.layout, transform);
                crate::text::stroke_text(
                    scene,
                    fallback.layout.layout.lines(),
                    self.context.dom,
                    transform,
                    TextPaintOptions {
                        scale: self.scale,
                        brush_override: None,
                        ellipsis: None,
                        text: None,
                        group: None,
                        flat_ancestors: true,
                        decorate: true,
                    },
                    broken_image::decoration_root(
                        self.context.dom,
                        self.node,
                        fallback.inset != 0.0,
                    ),
                    &mut self.context.draw_text_context.borrow_mut(),
                );
            },
        );
    }

    pub(super) fn draw_image(&self, scene: &mut impl PaintScene) {
        let image = match &self.element.special_data {
            SpecialElementData::Image(image) => {
                let pageframe_dom::node::ImageData::Raster(image) = &**image else {
                    return;
                };
                image
            }
            SpecialElementData::ImageFallback(_) => {
                self.draw_image_fallback(scene);
                return;
            }
            _ => return,
        };
        {
            let width = whole_px_extent(self.frame.content_box.width());
            let height = whole_px_extent(self.frame.content_box.height());
            let origin_x = self.frame.content_box.origin().x;
            let origin_y = self.frame.content_box.origin().y;

            let object_fit = self.style.clone_object_fit();
            let object_position = self.style.get_object_position();
            let image_rendering = self.style.clone_image_rendering();
            let quality = to_image_quality(image_rendering);

            let container_size = taffy::Size {
                width: width.to_f32().unwrap_or(0.0),
                height: height.to_f32().unwrap_or(0.0),
            };
            let object_size = taffy::Size {
                width: (f64::from(image.width) * self.scale)
                    .to_f32()
                    .unwrap_or(0.0),
                height: (f64::from(image.height) * self.scale)
                    .to_f32()
                    .unwrap_or(0.0),
            };
            let paint_size = compute_object_fit(container_size, Some(object_size), object_fit);

            let scale_f32 = self.scale.to_f32().unwrap_or(1.0);
            let x_offset = object_position
                .horizontal
                .resolve(CSSPixelLength::new(container_size.width - paint_size.width) / scale_f32)
                * scale_f32;
            let y_offset = object_position.vertical.resolve(
                CSSPixelLength::new(container_size.height - paint_size.height) / scale_f32,
            ) * scale_f32;
            let layout = self.node.final_layout();
            let unsnapped = self.node.layout_data().unsnapped;
            let drift = |offset: f32, border: f32, padding: f32, snapped: f32| {
                f64::from(offset + border + padding - snapped) * self.scale
            };
            let pos_x = origin_x
                + drift(
                    unsnapped.offset.x,
                    unsnapped.border.left,
                    unsnapped.padding.left,
                    layout.border.left + layout.padding.left,
                )
                + f64::from(x_offset.px());
            let pos_y = origin_y
                + drift(
                    unsnapped.offset.y,
                    unsnapped.border.top,
                    unsnapped.padding.top,
                    layout.border.top + layout.padding.top,
                )
                + f64::from(y_offset.px());
            let (snapped_x, width) = snap_span(pos_x, f64::from(paint_size.width));
            let (snapped_y, height) = snap_span(pos_y, f64::from(paint_size.height));

            let x_scale = width / f64::from(image.width);
            let y_scale = height / f64::from(image.height);
            let transform = self
                .transform
                .pre_translate(Vec2 {
                    x: snapped_x,
                    y: snapped_y,
                })
                .pre_scale_non_uniform(x_scale, y_scale);

            self.with_replaced_content_clip(
                scene,
                container_size,
                paint_size,
                x_offset.px(),
                y_offset.px(),
                |scene| paint_raster_image(scene, image, quality, transform),
            );
        }
    }

    #[cfg(feature = "custom-widget")]
    pub(super) fn draw_custom_widget(&self, scene: &mut impl PaintScene) {
        if let Some(widget_scene) = self.custom_widget_scene {
            let origin_x = self.frame.content_box.origin().x;
            let origin_y = self.frame.content_box.origin().y;
            let transform = self.transform.then_translate(Vec2 {
                x: origin_x,
                y: origin_y,
            });

            scene.append_scene(widget_scene.clone(), transform);
        }
    }

    pub(super) fn draw_sub_document(&self, scene: &mut impl PaintScene) {
        if let Some(sub_doc) = self.element.sub_doc_data().map(|doc| doc.inner()) {
            let scale = self.scale;
            let width = whole_px_extent(self.frame.content_box.width());
            let height = whole_px_extent(self.frame.content_box.height());

            let translation = self.transform.translation();
            let initial_x = translation.x + self.frame.content_box.origin().x;
            let initial_y = translation.y + self.frame.content_box.origin().y;

            let painter = PageframeDomPainter::new(
                &sub_doc,
                scale,
                width,
                height,
                initial_x,
                initial_y,
                self.custom_widget_scenes,
            );
            painter.paint_scene(scene);
        }
    }

    pub(super) fn stroke_devtools(&self, scene: &mut impl PaintScene) {
        if self.devtools.show_layout {
            let shape = &self.frame.border_box;
            let stroke = Stroke::new(self.scale);

            let stroke_color = match self.node.taffy_display() {
                taffy::Display::Block | taffy::Display::FlowRoot => {
                    Color::new([1.0, 0.0, 0.0, 1.0])
                }
                taffy::Display::Flex => Color::new([0.0, 1.0, 0.0, 1.0]),
                taffy::Display::Grid | taffy::Display::None => Color::new([0.0, 0.0, 1.0, 1.0]),
            };

            scene.stroke(&stroke, self.transform, stroke_color, None, &shape);
        }
    }
}
