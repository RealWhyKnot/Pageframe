// Copyright 2022 the Vello Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use super::{
    AlphaConversion, AlphaConvertBlitter, DeviceHandle, WgpuContextError, util::create_texture,
};
use wgpu::{
    CommandEncoderDescriptor, CompositeAlphaMode, CurrentSurfaceTexture, Device, PresentMode,
    Queue, Surface, SurfaceConfiguration, SurfaceTexture, TextureFormat, TextureUsages,
    TextureView, TextureViewDescriptor, util::TextureBlitter,
};

#[derive(Clone, Debug)]
pub struct GetCurrentSurfaceTextureErr;

#[derive(Clone)]
pub struct TextureConfiguration {
    pub usage: TextureUsages,
    pub format: TextureFormat,
    pub alpha_conversion: Option<AlphaConversion>,
}

enum IntermediateBlitter {
    Copy(TextureBlitter),
    Convert(AlphaConvertBlitter),
}

impl IntermediateBlitter {
    fn copy(
        &self,
        device: &Device,
        encoder: &mut wgpu::CommandEncoder,
        source: &TextureView,
        target: &TextureView,
    ) {
        match self {
            Self::Copy(blitter) => blitter.copy(device, encoder, source, target),
            Self::Convert(blitter) => blitter.copy(device, encoder, source, target),
        }
    }
}

#[derive(Clone)]
pub struct SurfaceRendererConfiguration {
    pub usage: TextureUsages,
    pub formats: Vec<TextureFormat>,
    pub width: u32,
    pub height: u32,
    pub present_mode: PresentMode,
    pub desired_maximum_frame_latency: u32,
    pub alpha_mode: CompositeAlphaMode,
    pub view_formats: Vec<TextureFormat>,
}

struct IntermediateTextureStuff {
    config: TextureConfiguration,
    texture_view: TextureView,
    blitter: IntermediateBlitter,
}

pub struct SurfaceRenderer<'surface> {
    pub device_handle: DeviceHandle,
    pub surface: Surface<'surface>,
    pub config: SurfaceConfiguration,
    current_surface_texture: Option<SurfaceTexture>,
    intermediate_texture: Option<Box<IntermediateTextureStuff>>,
}

impl std::fmt::Debug for SurfaceRenderer<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SurfaceRenderer")
            .field("surface_config", &self.config)
            .field(
                "has_intermediate_texture",
                &self.intermediate_texture.is_some(),
            )
            .finish()
    }
}

impl SurfaceRenderer<'_> {
    pub fn new(
        surface: Surface<'_>,
        surface_renderer_config: SurfaceRendererConfiguration,
        intermediate_texture_config: Option<TextureConfiguration>,
        device_handle: DeviceHandle,
    ) -> Result<SurfaceRenderer<'_>, WgpuContextError> {
        let surface_config = SurfaceConfiguration {
            usage: surface_renderer_config.usage,
            format: surface
                .get_capabilities(&device_handle.adapter)
                .formats
                .into_iter()
                .find(|it| surface_renderer_config.formats.contains(it))
                .ok_or(WgpuContextError::UnsupportedSurfaceFormat)?,
            width: surface_renderer_config.width,
            height: surface_renderer_config.height,
            present_mode: surface_renderer_config.present_mode,
            desired_maximum_frame_latency: surface_renderer_config.desired_maximum_frame_latency,
            alpha_mode: surface_renderer_config.alpha_mode,
            view_formats: surface_renderer_config.view_formats,
            color_space: wgpu::SurfaceColorSpace::Auto,
        };

        let intermediate_texture = intermediate_texture_config.map(|texture_config| {
            let blitter = match texture_config.alpha_conversion {
                Some(conversion) => IntermediateBlitter::Convert(AlphaConvertBlitter::new(
                    &device_handle.device,
                    surface_config.format,
                    conversion,
                )),
                None => IntermediateBlitter::Copy(TextureBlitter::new(
                    &device_handle.device,
                    surface_config.format,
                )),
            };
            let texture_view = create_texture(
                surface_renderer_config.width,
                surface_renderer_config.height,
                texture_config.format,
                texture_config.usage,
                &device_handle.device,
            );
            Box::new(IntermediateTextureStuff {
                config: texture_config,
                texture_view,
                blitter,
            })
        });

        let surface = SurfaceRenderer {
            device_handle,
            surface,
            config: surface_config,
            current_surface_texture: None,
            intermediate_texture,
        };
        surface.configure();
        Ok(surface)
    }

    #[must_use]
    pub const fn device(&self) -> &Device {
        &self.device_handle.device
    }

    #[must_use]
    pub const fn queue(&self) -> &Queue {
        &self.device_handle.queue
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if let Some(intermediate_texture_stuff) = &mut self.intermediate_texture {
            intermediate_texture_stuff.texture_view = create_texture(
                width,
                height,
                intermediate_texture_stuff.config.format,
                intermediate_texture_stuff.config.usage,
                &self.device_handle.device,
            );
        }
        self.config.width = width;
        self.config.height = height;
        self.configure();
    }

    pub fn set_present_mode(&mut self, present_mode: PresentMode) {
        self.config.present_mode = present_mode;
        self.configure();
    }

    fn configure(&self) {
        self.surface
            .configure(&self.device_handle.device, &self.config);
        #[cfg(target_vendor = "apple")]
        self.tag_metal_layer_as_srgb();
    }

    #[cfg(target_vendor = "apple")]
    fn tag_metal_layer_as_srgb(&self) {
        use objc2_core_graphics::{CGColorSpace, kCGColorSpaceSRGB};

        // SAFETY: The HAL Metal surface is only used to configure the layer colorspace.
        let Some(hal_surface) = (unsafe { self.surface.as_hal::<wgpu::hal::api::Metal>() }) else {
            return;
        };
        // SAFETY: `kCGColorSpaceSRGB` is an immutable CoreGraphics extern static constant.
        let srgb_name = unsafe { kCGColorSpaceSRGB };
        let colorspace = CGColorSpace::with_name(Some(srgb_name));
        hal_surface
            .render_layer()
            .lock()
            .setColorspace(colorspace.as_deref());
    }

    pub fn clear_surface_texture(&mut self) {
        self.current_surface_texture = None;
    }

    fn acquire(&self) -> CurrentSurfaceTexture {
        self.surface.get_current_texture()
    }

    fn acquire_reconfiguring_if_stale(&self) -> Option<SurfaceTexture> {
        match self.acquire() {
            CurrentSurfaceTexture::Success(surface_texture)
            | CurrentSurfaceTexture::Suboptimal(surface_texture) => Some(surface_texture),
            CurrentSurfaceTexture::Outdated | CurrentSurfaceTexture::Lost => {
                self.configure();
                match self.acquire() {
                    CurrentSurfaceTexture::Success(surface_texture)
                    | CurrentSurfaceTexture::Suboptimal(surface_texture) => Some(surface_texture),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    pub fn ensure_current_surface_texture(
        &mut self,
    ) -> Result<&SurfaceTexture, GetCurrentSurfaceTextureErr> {
        if self.current_surface_texture.is_none() {
            self.current_surface_texture = self.acquire_reconfiguring_if_stale();
        }

        self.current_surface_texture
            .as_ref()
            .ok_or(GetCurrentSurfaceTextureErr)
    }

    pub fn target_texture_view(&mut self) -> Result<TextureView, GetCurrentSurfaceTextureErr> {
        match &self.intermediate_texture {
            Some(intermediate_texture) => Ok(intermediate_texture.texture_view.clone()),
            None => Ok(self
                .ensure_current_surface_texture()?
                .texture
                .create_view(&TextureViewDescriptor::default())),
        }
    }

    pub fn maybe_blit_and_present(&mut self) -> Result<(), GetCurrentSurfaceTextureErr> {
        if self.ensure_current_surface_texture().is_err() {
            self.clear_surface_texture();
            return Err(GetCurrentSurfaceTextureErr);
        }

        let surface_texture = self
            .current_surface_texture
            .take()
            .ok_or(GetCurrentSurfaceTextureErr)?;

        if let Some(its) = &self.intermediate_texture {
            self.blit_from_intermediate_texture_to_surface(&surface_texture, its);
        }

        self.device_handle.queue.present(surface_texture);

        Ok(())
    }

    fn blit_from_intermediate_texture_to_surface(
        &self,
        surface_texture: &SurfaceTexture,
        intermediate_texture_stuff: &IntermediateTextureStuff,
    ) {
        let mut encoder =
            self.device_handle
                .device
                .create_command_encoder(&CommandEncoderDescriptor {
                    label: Some("Surface Blit"),
                });

        intermediate_texture_stuff.blitter.copy(
            &self.device_handle.device,
            &mut encoder,
            &intermediate_texture_stuff.texture_view,
            &surface_texture
                .texture
                .create_view(&TextureViewDescriptor::default()),
        );
        self.device_handle.queue.submit([encoder.finish()]);
    }
}
