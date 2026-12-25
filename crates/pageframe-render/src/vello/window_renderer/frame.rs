// Copyright (c) DioxusLabs and the anyrender contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use std::sync::Arc;
use std::sync::atomic::Ordering;

use ::vello::{RenderParams, Scene as VelloScene};
use peniko::ImageData;
use rustc_hash::{FxHashMap, FxHashSet};
use web_time::{Duration, Instant};
use wgpu::{CurrentSurfaceTexture, TextureFormat, TextureUsages, TextureView};

use super::options::VelloRendererOptions;
use super::{ActiveRenderState, FrameStatus, SurfaceBlitter, SurfaceRecovery};
use crate::vello::dynamic_textures::DynamicTexturePool;
use crate::vello::shared::lock;
use crate::wgpu_context::SurfaceRenderer;
use crate::{ResourceId, WindowHandle};

pub(super) fn prepare_active_frame(
    state: &mut ActiveRenderState,
    window_handle: Option<&Arc<dyn WindowHandle>>,
    last_warning: &mut Option<Instant>,
) -> Option<FrameStatus> {
    let render_surface = &mut state.render_surface;
    let queue_empty = match render_surface.device().poll(wgpu::PollType::Poll) {
        Ok(status) => status.is_queue_empty(),
        Err(error) => {
            warn_render(last_warning, error, "poll");
            false
        }
    };
    if !state.device.is_usable() {
        warn_render(last_warning, (), "device lost");
        return Some(FrameStatus::DeviceLost);
    }
    let max_in_flight =
        usize::try_from(render_surface.config.desired_maximum_frame_latency.max(1)).unwrap_or(1);
    if state.in_flight.load(Ordering::Acquire) >= max_in_flight {
        state.retry_wake_needed.store(true, Ordering::SeqCst);
        if state.in_flight.load(Ordering::SeqCst) >= max_in_flight {
            return Some(FrameStatus::Retry);
        }
        state.retry_wake_needed.store(false, Ordering::SeqCst);
    }

    if state.recovery.is_some() || state.pending_size.is_some() {
        if !queue_empty && !cfg!(target_arch = "wasm32") {
            return Some(FrameStatus::Retry);
        }
        if matches!(state.recovery, Some(SurfaceRecovery::Recreate)) {
            let Some(window) = window_handle else {
                return Some(FrameStatus::DeviceLost);
            };
            match state
                .device
                .handle
                .instance
                .create_surface(Arc::clone(window))
            {
                Ok(surface) => {
                    let config = &render_surface.config;
                    let capabilities = surface.get_capabilities(&state.device.handle.adapter);
                    if !capabilities.formats.contains(&config.format)
                        || !capabilities.alpha_modes.contains(&config.alpha_mode)
                    {
                        return Some(FrameStatus::DeviceLost);
                    }
                    render_surface.surface = surface;
                }
                Err(error) => {
                    warn_render(last_warning, error, "recreate surface");
                    return Some(FrameStatus::Retry);
                }
            }
        }
        if let Some((width, height)) = state.pending_size.take() {
            render_surface.resize(width, height);
            state.target = frame_target(render_surface);
            state.target_blit_bind_group = match &state.blitter {
                SurfaceBlitter::Convert(convert) => {
                    Some(convert.create_bind_group(render_surface.device(), &state.target))
                }
                SurfaceBlitter::Copy(_) => None,
            };
        } else {
            render_surface.set_present_mode(render_surface.config.present_mode);
        }
        state.recovery = None;
    }

    None
}

pub(super) fn acquire_surface_frame(
    state: &mut ActiveRenderState,
    last_warning: &mut Option<Instant>,
) -> Result<wgpu::SurfaceTexture, FrameStatus> {
    match state.render_surface.surface.get_current_texture() {
        CurrentSurfaceTexture::Success(texture) | CurrentSurfaceTexture::Suboptimal(texture) => {
            Ok(texture)
        }
        CurrentSurfaceTexture::Occluded => Err(FrameStatus::Occluded),
        error => {
            state.recovery = match error {
                CurrentSurfaceTexture::Outdated => Some(SurfaceRecovery::Reconfigure),
                CurrentSurfaceTexture::Lost => Some(SurfaceRecovery::Recreate),
                _ => None,
            };
            warn_render(last_warning, error, "acquire surface frame");
            Err(FrameStatus::Retry)
        }
    }
}

pub(super) fn render_scene_to_target(
    state: &ActiveRenderState,
    scene: &VelloScene,
    config: &VelloRendererOptions,
    texture_handles: &FxHashMap<ResourceId, ImageData>,
    dirty_override_images: &mut FxHashSet<ResourceId>,
    dynamic_textures: &mut DynamicTexturePool,
    frame_count: &mut u64,
) -> Result<(), ::vello::Error> {
    let mut renderer = lock(&state.renderer.vello);
    for resource_id in dirty_override_images.drain() {
        if let Some(handle) = texture_handles.get(&resource_id) {
            renderer.mark_override_image_dirty(handle);
        }
    }
    dynamic_textures.mark_dirty(&mut renderer);
    dynamic_textures.flush(&state.render_surface.device_handle);
    let result = renderer.render_to_texture(
        state.render_surface.device(),
        state.render_surface.queue(),
        scene,
        &state.target,
        &RenderParams {
            base_color: config.base_color,
            width: state.render_surface.config.width,
            height: state.render_surface.config.height,
            antialiasing_method: config.antialiasing_method,
        },
    );
    dynamic_textures.evict_stale(&mut renderer);
    *frame_count = frame_count.wrapping_add(1);
    if frame_count.is_multiple_of(60) {
        renderer.trim_resources(60);
    }
    result
}

pub(super) fn present_frame_target(
    state: &ActiveRenderState,
    surface_texture: wgpu::SurfaceTexture,
    on_complete: Option<Arc<dyn Fn() + Send + Sync>>,
    last_warning: &mut Option<Instant>,
) {
    let device = state.render_surface.device();
    let queue = state.render_surface.queue();
    let view = surface_texture
        .texture
        .create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("Vello window blit"),
    });
    match &state.blitter {
        SurfaceBlitter::Convert(blitter) => {
            if let Some(bind_group) = &state.target_blit_bind_group {
                blitter.copy_with_bind_group(&mut encoder, bind_group, &view);
            } else {
                blitter.copy(device, &mut encoder, &state.target, &view);
            }
        }
        SurfaceBlitter::Copy(blitter) => {
            blitter.copy(device, &mut encoder, &state.target, &view);
        }
    }
    queue.submit([encoder.finish()]);
    queue.present(surface_texture);
    state.in_flight.fetch_add(1, Ordering::AcqRel);
    let in_flight = Arc::clone(&state.in_flight);
    let retry_wake_needed = Arc::clone(&state.retry_wake_needed);
    queue.on_submitted_work_done(move || {
        in_flight.fetch_sub(1, Ordering::SeqCst);
        if retry_wake_needed.swap(false, Ordering::SeqCst)
            && let Some(cb) = on_complete
        {
            cb();
        }
    });
    if let Err(error) = device.poll(wgpu::PollType::Poll) {
        warn_render(last_warning, error, "maintain device");
    }
}

pub(super) fn frame_target(surface: &SurfaceRenderer<'_>) -> TextureView {
    surface
        .device()
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("Vello window render target"),
            size: wgpu::Extent3d {
                width: surface.config.width,
                height: surface.config.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

pub(super) fn warn_render(
    last_warning: &mut Option<Instant>,
    error: impl std::fmt::Debug,
    stage: &str,
) {
    let now = Instant::now();
    if last_warning.is_none_or(|last| now.duration_since(last) >= Duration::from_secs(5)) {
        *last_warning = Some(now);
        tracing::warn!(?error, stage, "Vello window frame failed");
    }
}
