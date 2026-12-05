use std::sync::{Arc, Mutex};

use anyrender::{Filter, NormalizedCoord, Paint, PaintRef, PaintScene, RenderContext, ResourceId};
use kurbo::{Affine, Rect, Shape, Stroke};
use peniko::{BlendMode, BrushRef, Color, Fill, FontData, ImageBrush, ImageData, StyleRef};
use rustc_hash::{FxHashMap, FxHashSet};
use vello::Renderer as VelloRenderer;
use wgpu::Texture;
use wgpu_context::DeviceHandle;

use crate::dynamic_textures::DynamicTexturePool;
use crate::shared::lock;

pub struct VelloScenePainter<'r, 's> {
    pub(crate) renderer: Option<&'r Mutex<VelloRenderer>>,
    pub(crate) device_handle: Option<&'r DeviceHandle>,
    pub(crate) texture_handles: Option<&'r mut FxHashMap<ResourceId, ImageData>>,
    pub(crate) dirty_override_images: Option<&'r mut FxHashSet<ResourceId>>,
    pub(crate) dynamic_textures: Option<&'r mut DynamicTexturePool>,
    pub(crate) inner: &'s mut vello::Scene,
}

impl RenderContext for VelloScenePainter<'_, '_> {
    fn try_register_custom_resource(
        &mut self,
        resource: Box<dyn std::any::Any>,
    ) -> Result<ResourceId, anyrender::RegisterResourceError> {
        if let Some(renderer) = self.renderer
            && let Some(texture_handles) = &mut self.texture_handles
        {
            if let Ok(texture) = resource.downcast::<Texture>() {
                let id = ResourceId::new();
                texture_handles.insert(id, lock(renderer).register_texture(*texture));
                if let Some(dirty) = &mut self.dirty_override_images {
                    dirty.insert(id);
                }
                Ok(id)
            } else {
                Err(anyrender::RegisterResourceErrorKind::UnsupportedResourceKind.into())
            }
        } else {
            Err(anyrender::RegisterResourceErrorKind::Unimplemented.into())
        }
    }

    fn unregister_resource(&mut self, resource_id: ResourceId) {
        if let Some(renderer) = self.renderer
            && let Some(texture_handles) = &mut self.texture_handles
            && let Some(handle) = texture_handles.remove(&resource_id)
        {
            if let Some(dirty) = &mut self.dirty_override_images {
                dirty.remove(&resource_id);
            }
            lock(renderer).unregister_texture(handle);
        }
    }

    fn renderer_specific_context(&self) -> Option<Box<dyn std::any::Any>> {
        self.device_handle
            .map(|device_handle| Box::new(device_handle.clone()) as _)
    }
}

impl VelloScenePainter<'_, '_> {
    pub fn new<'s>(scene: &'s mut vello::Scene) -> VelloScenePainter<'static, 's> {
        VelloScenePainter {
            renderer: None,
            device_handle: None,
            texture_handles: None,
            dirty_override_images: None,
            dynamic_textures: None,
            inner: scene,
        }
    }

    pub fn mark_resource_dirty(&mut self, resource_id: ResourceId) {
        if let Some(texture_handles) = &self.texture_handles
            && texture_handles.contains_key(&resource_id)
            && let Some(dirty) = &mut self.dirty_override_images
        {
            dirty.insert(resource_id);
        }
    }
}

impl PaintScene for VelloScenePainter<'_, '_> {
    fn reset(&mut self) {
        self.inner.reset();
    }

    fn push_layer(
        &mut self,
        fill: Fill,
        blend: impl Into<BlendMode>,
        alpha: f32,
        transform: Affine,
        clip: &impl Shape,
        _filter: Option<Arc<Filter>>,
        _backdrop_filter: Option<Arc<Filter>>,
    ) {
        self.inner.push_layer(fill, blend, alpha, transform, clip);
    }

    fn push_clip_layer(&mut self, fill: Fill, transform: Affine, clip: &impl Shape) {
        self.inner.push_clip_layer(fill, transform, clip);
    }

    fn pop_layer(&mut self) {
        self.inner.pop_layer();
    }

    fn stroke<'a>(
        &mut self,
        style: &Stroke,
        transform: Affine,
        paint_ref: impl Into<PaintRef<'a>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
    ) {
        let paint_ref: PaintRef<'_> = paint_ref.into();
        if let Paint::Resource(brush) = &paint_ref {
            self.mark_resource_dirty(brush.image);
        }
        let brush_ref: BrushRef<'_> = paint_ref.into();
        self.inner
            .stroke(style, transform, brush_ref, brush_transform, shape);
    }

    fn fill<'a>(
        &mut self,
        style: Fill,
        transform: Affine,
        paint: impl Into<PaintRef<'a>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
    ) {
        let paint: PaintRef<'_> = paint.into();
        let brush_ref: BrushRef<'_> = match paint {
            Paint::Solid(color) => BrushRef::Solid(color),
            Paint::Gradient(gradient) => BrushRef::Gradient(gradient),
            Paint::Image(image) => {
                if let (Some(renderer), Some(device_handle), Some(dynamic_textures)) = (
                    self.renderer,
                    self.device_handle,
                    self.dynamic_textures.as_deref_mut(),
                ) && DynamicTexturePool::is_eligible(
                    image.image,
                    device_handle.device.limits().max_texture_dimension_2d,
                ) {
                    let handle =
                        dynamic_textures.resolve_or_upload(renderer, device_handle, image.image);
                    peniko::Brush::Image(ImageBrush {
                        image: handle,
                        sampler: image.sampler,
                    })
                } else if image.image.format == peniko::ImageFormat::Bgra8 {
                    let converted = bgra_to_opaque_rgba(image.image);
                    let brush = ImageBrush {
                        image: converted,
                        sampler: image.sampler,
                    };
                    self.inner
                        .fill(style, transform, &brush, brush_transform, shape);
                    return;
                } else {
                    BrushRef::Image(image)
                }
            }
            Paint::Resource(brush) => {
                let resource_id = brush.image;
                if let Some(texture_handle) = self
                    .texture_handles
                    .as_ref()
                    .and_then(|texture_handles| texture_handles.get(&resource_id))
                {
                    if let Some(dirty) = &mut self.dirty_override_images {
                        dirty.insert(resource_id);
                    }
                    peniko::Brush::Image(ImageBrush {
                        image: texture_handle,
                        sampler: brush.sampler,
                    })
                } else {
                    BrushRef::Solid(Color::TRANSPARENT)
                }
            }
            Paint::Custom(_) => BrushRef::Solid(Color::TRANSPARENT),
        };

        self.inner
            .fill(style, transform, brush_ref, brush_transform, shape);
    }

    fn draw_glyphs<'a, 's: 'a>(
        &'a mut self,
        font: &'a FontData,
        font_size: f32,
        hint: bool,
        normalized_coords: &'a [NormalizedCoord],
        embolden: kurbo::Vec2,
        style: impl Into<StyleRef<'a>>,
        paint: impl Into<PaintRef<'a>>,
        brush_alpha: f32,
        transform: Affine,
        glyph_transform: Option<Affine>,
        glyphs: impl Iterator<Item = anyrender::Glyph>,
    ) {
        let paint = paint.into();
        if let Paint::Resource(brush) = &paint {
            self.mark_resource_dirty(brush.image);
        }
        #[cfg(target_os = "windows")]
        if let Paint::Custom(custom) = &paint
            && let Some(native) = custom.downcast_ref::<anyrender_directwrite::GlyphPaint>()
        {
            native.draw(self, font, font_size, transform, glyphs);
            return;
        }
        self.inner
            .draw_glyphs(font)
            .font_size(font_size)
            .hint(hint)
            .normalized_coords(normalized_coords)
            .font_embolden(vello::FontEmbolden::new(kurbo::Diagonal2::new(
                embolden.x, embolden.y,
            )))
            .brush(paint)
            .brush_alpha(brush_alpha)
            .transform(transform)
            .glyph_transform(glyph_transform)
            .draw(
                style,
                glyphs.map(|g: anyrender::Glyph| vello::Glyph {
                    id: g.id,
                    x: g.x,
                    y: g.y,
                }),
            );
    }

    fn draw_box_shadow(
        &mut self,
        transform: Affine,
        rect: Rect,
        brush: Color,
        radius: f64,
        std_dev: f64,
    ) {
        self.inner
            .draw_blurred_rounded_rect(transform, rect, brush, radius, std_dev);
    }
}

fn bgra_to_opaque_rgba(image: &ImageData) -> ImageData {
    let mut rgba = Vec::with_capacity(image.data.data().len());
    for px in image.data.data().as_chunks::<4>().0 {
        rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
    }
    ImageData {
        data: peniko::Blob::new(Arc::new(rgba)),
        format: peniko::ImageFormat::Rgba8,
        alpha_type: peniko::ImageAlphaType::Alpha,
        width: image.width,
        height: image.height,
    }
}
