// Copyright (c) DioxusLabs and the anyrender contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use debug_timer::debug_timer;
use kurbo::{Affine, Rect};
use softbuffer::{Context, Surface};
use std::{num::NonZero, sync::Arc};

use crate::{
    ImageRenderer, PaintScene, RegisterResourceError, RenderContext, RendererConfig, ResourceId,
    WindowHandle, WindowRenderer,
};

#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SoftbufferRendererOptions {
    pub base_color: peniko::Color,
}

impl Default for SoftbufferRendererOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl SoftbufferRendererOptions {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            base_color: peniko::Color::WHITE,
        }
    }

    #[must_use]
    pub const fn base_color(self, base_color: peniko::Color) -> Self {
        Self { base_color }
    }
}

impl From<RendererConfig> for SoftbufferRendererOptions {
    fn from(config: RendererConfig) -> Self {
        let mut options = Self::default();
        if let Some(color) = config.base_color {
            options.base_color = color;
        }
        options
    }
}

pub struct ActiveRenderState {
    _context: Context<Arc<dyn WindowHandle>>,
    surface: Surface<Arc<dyn WindowHandle>, Arc<dyn WindowHandle>>,
}

pub enum RenderState {
    Active(Box<ActiveRenderState>),
    Suspended,
}

pub struct SoftbufferWindowRenderer<Renderer: ImageRenderer> {
    render_state: RenderState,
    window_handle: Option<Arc<dyn WindowHandle>>,
    renderer: Renderer,
    buffer: Vec<u8>,
    config: SoftbufferRendererOptions,
    width: u32,
    height: u32,
}

impl<Renderer: ImageRenderer> Default for SoftbufferWindowRenderer<Renderer> {
    fn default() -> Self {
        Self::new()
    }
}

impl<Renderer: ImageRenderer> SoftbufferWindowRenderer<Renderer> {
    #[must_use]
    pub fn new() -> Self {
        Self::with_renderer(Renderer::new(0, 0))
    }

    #[must_use]
    pub fn with_renderer<OtherRenderer: ImageRenderer>(
        renderer: OtherRenderer,
    ) -> SoftbufferWindowRenderer<OtherRenderer> {
        SoftbufferWindowRenderer {
            render_state: RenderState::Suspended,
            window_handle: None,
            renderer,
            buffer: Vec::new(),
            config: SoftbufferRendererOptions::default(),
            width: 0,
            height: 0,
        }
    }

    #[must_use]
    pub fn with_options(config: impl Into<SoftbufferRendererOptions>) -> Self {
        Self {
            render_state: RenderState::Suspended,
            window_handle: None,
            renderer: Renderer::new(0, 0),
            buffer: Vec::new(),
            config: config.into(),
            width: 0,
            height: 0,
        }
    }

    pub fn try_with_options<ErrKind: std::error::Error>(
        config: impl TryInto<SoftbufferRendererOptions, Error = ErrKind>,
    ) -> Result<Self, ErrKind> {
        Ok(Self {
            render_state: RenderState::Suspended,
            window_handle: None,
            renderer: Renderer::new(0, 0),
            buffer: Vec::new(),
            config: config.try_into()?,
            width: 0,
            height: 0,
        })
    }

    #[must_use]
    pub fn with_options_and_renderer<OtherRenderer: ImageRenderer>(
        renderer: OtherRenderer,
        config: impl TryInto<SoftbufferRendererOptions, Error = impl std::error::Error>,
    ) -> SoftbufferWindowRenderer<OtherRenderer> {
        SoftbufferWindowRenderer {
            render_state: RenderState::Suspended,
            window_handle: None,
            renderer,
            buffer: Vec::new(),
            config: config
                .try_into()
                .expect("caller provides a valid softbuffer renderer configuration"),
            width: 0,
            height: 0,
        }
    }
}

impl<Renderer: ImageRenderer> RenderContext for SoftbufferWindowRenderer<Renderer> {
    fn try_register_custom_resource(
        &mut self,
        resource: Box<dyn std::any::Any>,
    ) -> Result<ResourceId, RegisterResourceError> {
        self.renderer.try_register_custom_resource(resource)
    }

    fn unregister_resource(&mut self, resource_id: ResourceId) {
        self.renderer.unregister_resource(resource_id);
    }
}

impl<Renderer: ImageRenderer> WindowRenderer for SoftbufferWindowRenderer<Renderer> {
    type ScenePainter<'scene>
        = Renderer::ScenePainter<'scene>
    where
        Self: 'scene;

    fn is_active(&self) -> bool {
        matches!(self.render_state, RenderState::Active(_))
    }

    fn resume<ReadyFn: FnOnce() + 'static>(
        &mut self,
        window_handle: Arc<dyn WindowHandle>,
        width: u32,
        height: u32,
        on_ready: ReadyFn,
    ) {
        let Ok(context) = Context::new(Arc::clone(&window_handle)) else {
            on_ready();
            return;
        };
        let Ok(surface) = Surface::new(&context, Arc::clone(&window_handle)) else {
            on_ready();
            return;
        };
        self.render_state = RenderState::Active(Box::new(ActiveRenderState {
            _context: context,
            surface,
        }));
        self.window_handle = Some(window_handle);

        self.set_size(width, height);
        on_ready();
    }

    fn complete_resume(&mut self) -> bool {
        self.is_active()
    }

    fn suspend(&mut self) {
        self.render_state = RenderState::Suspended;
    }

    fn set_size(&mut self, physical_width: u32, physical_height: u32) {
        self.width = physical_width;
        self.height = physical_height;
        if let RenderState::Active(state) = &mut self.render_state {
            let width = NonZero::new(physical_width).unwrap_or(NonZero::<u32>::MIN);
            let height = NonZero::new(physical_height).unwrap_or(NonZero::<u32>::MIN);
            let _ = state.surface.resize(width, height);
            if physical_width > 0 && physical_height > 0 {
                self.renderer.resize(physical_width, physical_height);
            }
        }
    }

    fn render<DrawFn: FnOnce(&mut Renderer::ScenePainter<'_>)>(&mut self, draw_fn: DrawFn) {
        if self.width == 0 || self.height == 0 {
            return;
        }
        let RenderState::Active(state) = &mut self.render_state else {
            return;
        };

        debug_timer!(timer, feature = "log_frame_times");

        let Ok(mut surface_buffer) = state.surface.buffer_mut() else {
            return;
        };
        timer.record_time("buffer_mut");

        let base_color = self.config.base_color;
        let width = f64::from(self.width);
        let height = f64::from(self.height);

        let wrapped_draw_fn = |painter: &mut Renderer::ScenePainter<'_>| {
            painter.fill(
                peniko::Fill::NonZero,
                Affine::IDENTITY,
                base_color,
                None,
                &Rect::new(0.0, 0.0, width, height),
            );
            draw_fn(painter);
        };

        self.renderer
            .render_to_vec(wrapped_draw_fn, &mut self.buffer);
        timer.record_time("render");

        let out = surface_buffer.as_mut();

        let (chunks, remainder) = self.buffer.as_chunks::<4>();
        assert_eq!(chunks.len(), out.len());
        assert!(remainder.is_empty());

        for (&src, dest) in chunks.iter().zip(out.iter_mut()) {
            let [red, green, blue, _alpha] = src;
            *dest = (u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue);
        }
        timer.record_time("swizzle");

        let _ = surface_buffer.present();
        timer.record_time("present");
        timer.print_times("softbuffer: ");

        self.renderer.reset();
    }
}
