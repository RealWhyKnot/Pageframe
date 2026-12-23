// Copyright (c) DioxusLabs and the anyrender contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use kurbo::{Affine, Rect, Shape, Stroke};
use peniko::{BlendMode, Color, Fill, FontData, ImageBrushRef, StyleRef};
use recording::RenderCommand;
use std::{any::Any, sync::Arc};

mod baseline;
#[cfg(target_os = "windows")]
pub mod directwrite;
pub mod filters;
mod null_backend;
mod nv12;
mod pixels;
pub mod recording;
mod resource_id;
mod retained;
#[cfg(feature = "softbuffer")]
pub mod softbuffer;
#[cfg(feature = "svg")]
pub mod svg;
pub mod types;
#[cfg(feature = "vello")]
pub mod vello;
#[cfg(feature = "vello-cpu")]
pub mod vello_cpu;
pub mod wasm_send_sync;
#[cfg(feature = "vello")]
pub mod wgpu_context;

pub use baseline::hinted_baseline;
pub use filters::Filter;
pub use null_backend::{NullImageRenderer, NullScenePainter, NullWindowRenderer};
pub use nv12::{Nv12ColorSpace, Nv12Image, nv12_expected_len, nv12_to_rgba};
pub use pixels::{Alpha, ChannelOrder, convert_pixels};
pub use recording::Scene;
pub use resource_id::ResourceId;
pub use retained::{RetainedFragment, replay_scene_ref};
#[cfg(feature = "softbuffer")]
pub use softbuffer::{SoftbufferRendererOptions, SoftbufferWindowRenderer};
#[cfg(feature = "svg")]
pub use svg::{
    Error as SvgError, render_svg_str, render_svg_str_with, render_svg_tree, render_svg_tree_with,
};
pub use types::{CompositeAlphaMode, Glyph, NormalizedCoord, Paint, PaintRef, RendererConfig};
#[cfg(all(feature = "vello", not(target_arch = "wasm32")))]
pub use vello::VelloImageRenderer;
#[cfg(feature = "vello")]
pub use vello::{
    DeviceHandle, FrameStatus, VelloRendererOptions, VelloScenePainter, VelloWindowRenderer, wgpu,
};
#[cfg(feature = "vello-cpu")]
pub use vello_cpu::{ImageCacheConfig, VelloCpuImageRenderer, VelloCpuScenePainter};
#[cfg(all(feature = "vello-cpu", feature = "softbuffer"))]
pub use vello_cpu::{VelloCpuRendererOptions, VelloCpuWindowRenderer};
pub use wasm_send_sync::{WasmNotSend, WasmNotSendSync, WasmNotSync, WindowHandle};

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum RegisterResourceErrorKind {
    UnsupportedResourceKind,
    Other,
    Unimplemented,
    NotActive,
}

#[derive(Debug, Clone)]
pub struct RegisterResourceError {
    pub kind: RegisterResourceErrorKind,
    pub message: Option<String>,
}

impl From<RegisterResourceErrorKind> for RegisterResourceError {
    fn from(kind: RegisterResourceErrorKind) -> Self {
        Self {
            kind,
            message: None,
        }
    }
}

pub trait RenderContext {
    fn try_register_custom_resource(
        &mut self,
        resource: Box<dyn Any>,
    ) -> Result<ResourceId, RegisterResourceError> {
        let _ = resource;
        Err(RegisterResourceErrorKind::Unimplemented.into())
    }

    fn unregister_resource(&mut self, resource_id: ResourceId) {
        let _ = resource_id;
    }

    fn renderer_specific_context(&self) -> Option<Box<dyn Any>> {
        None
    }
}

pub trait WindowRenderer: RenderContext {
    type ScenePainter<'scene>: PaintScene
    where
        Self: 'scene;

    fn resume<ReadyFn: FnOnce() + 'static>(
        &mut self,
        window: Arc<dyn WindowHandle>,
        width: u32,
        height: u32,
        on_ready: ReadyFn,
    );

    fn complete_resume(&mut self) -> bool;

    fn suspend(&mut self);
    fn is_active(&self) -> bool;

    fn is_pending(&self) -> bool {
        false
    }

    fn set_size(&mut self, width: u32, height: u32);
    fn render<DrawFn: FnOnce(&mut Self::ScenePainter<'_>)>(&mut self, draw_fn: DrawFn);
}

pub trait ImageRenderer: RenderContext {
    type ScenePainter<'scene>: PaintScene
    where
        Self: 'scene;

    fn new(width: u32, height: u32) -> Self;
    fn resize(&mut self, width: u32, height: u32);
    fn reset(&mut self);
    fn render_to_vec<DrawFn: FnOnce(&mut Self::ScenePainter<'_>)>(
        &mut self,
        draw_fn: DrawFn,
        vec: &mut Vec<u8>,
    );
    fn render<DrawFn: FnOnce(&mut Self::ScenePainter<'_>)>(
        &mut self,
        draw_fn: DrawFn,
        buffer: &mut [u8],
    );
}

#[must_use]
pub fn render_to_buffer<
    Renderer: ImageRenderer,
    DrawFn: FnOnce(&mut Renderer::ScenePainter<'_>),
>(
    draw_fn: DrawFn,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let pixel_count = usize::try_from(width)
        .unwrap_or(0)
        .saturating_mul(usize::try_from(height).unwrap_or(0))
        .saturating_mul(4);
    let mut buffer = Vec::with_capacity(pixel_count);
    let mut renderer = Renderer::new(width, height);
    renderer.render_to_vec(draw_fn, &mut buffer);
    buffer
}

pub trait PaintScene: RenderContext {
    fn reset(&mut self);

    #[expect(
        clippy::too_many_arguments,
        reason = "layer state mirrors the 2D scene push_layer signature across backends"
    )]
    fn push_layer(
        &mut self,
        fill: Fill,
        blend: impl Into<BlendMode>,
        alpha: f32,
        transform: Affine,
        clip: &impl Shape,
        filter: Option<Arc<Filter>>,
        backdrop_filter: Option<Arc<Filter>>,
    );

    fn push_clip_layer(&mut self, fill: Fill, transform: Affine, clip: &impl Shape);

    fn pop_layer(&mut self);

    fn stroke<'paint>(
        &mut self,
        style: &Stroke,
        transform: Affine,
        brush: impl Into<PaintRef<'paint>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
    );

    fn fill<'paint>(
        &mut self,
        style: Fill,
        transform: Affine,
        brush: impl Into<PaintRef<'paint>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
    );

    #[expect(
        clippy::too_many_arguments,
        reason = "glyph run parameters mirror the 2D scene draw_glyphs signature across backends"
    )]
    fn draw_glyphs<'paint, 'scene: 'paint>(
        &'scene mut self,
        font: &'paint FontData,
        font_size: f32,
        hint: bool,
        normalized_coords: &'paint [NormalizedCoord],
        embolden: kurbo::Vec2,
        style: impl Into<StyleRef<'paint>>,
        brush: impl Into<PaintRef<'paint>>,
        brush_alpha: f32,
        transform: Affine,
        glyph_transform: Option<Affine>,
        glyphs: impl Iterator<Item = Glyph> + Clone,
    );

    fn draw_box_shadow(
        &mut self,
        transform: Affine,
        rect: Rect,
        brush: Color,
        radius: f64,
        std_dev: f64,
    );

    fn supports_retained_fragments(&self) -> bool {
        false
    }

    fn draw_retained_fragment(&mut self, fragment: &RetainedFragment, transform: Affine) {
        replay_scene_ref(fragment.commands(), self, transform);
    }

    fn append_scene(&mut self, scene: Scene, scene_transform: Affine) {
        for cmd in scene.commands {
            match cmd {
                RenderCommand::PushLayer(cmd) => self.push_layer(
                    cmd.fill,
                    cmd.blend,
                    cmd.alpha,
                    scene_transform * cmd.transform,
                    &cmd.clip,
                    cmd.filter,
                    cmd.backdrop_filter,
                ),
                RenderCommand::PushClipLayer(cmd) => {
                    self.push_clip_layer(cmd.fill, scene_transform * cmd.transform, &cmd.clip);
                }
                RenderCommand::PopLayer => self.pop_layer(),
                RenderCommand::Stroke(cmd) => self.stroke(
                    &cmd.style,
                    scene_transform * cmd.transform,
                    cmd.brush.as_ref(),
                    cmd.brush_transform,
                    &cmd.shape,
                ),
                RenderCommand::Fill(cmd) => self.fill(
                    cmd.fill,
                    scene_transform * cmd.transform,
                    cmd.brush.as_ref(),
                    cmd.brush_transform,
                    &cmd.shape,
                ),
                RenderCommand::GlyphRun(cmd) => self.draw_glyphs(
                    &cmd.font_data,
                    cmd.font_size,
                    cmd.hint,
                    &cmd.normalized_coords,
                    cmd.embolden,
                    &cmd.style,
                    cmd.brush.as_ref(),
                    cmd.brush_alpha,
                    scene_transform * cmd.transform,
                    cmd.glyph_transform,
                    cmd.glyphs.into_iter(),
                ),
                RenderCommand::BoxShadow(cmd) => self.draw_box_shadow(
                    scene_transform * cmd.transform,
                    cmd.rect,
                    cmd.brush,
                    cmd.radius,
                    cmd.std_dev,
                ),
            }
        }
    }

    fn draw_image(&mut self, image: ImageBrushRef<'_>, transform: Affine) {
        self.fill(
            Fill::NonZero,
            transform,
            image,
            None,
            &Rect::new(
                0.0,
                0.0,
                f64::from(image.image.width),
                f64::from(image.image.height),
            ),
        );
    }
}
