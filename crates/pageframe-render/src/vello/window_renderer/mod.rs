// Copyright (c) DioxusLabs and the anyrender contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

mod frame;
#[cfg(all(test, target_os = "windows"))]
mod gpu_tests;
mod options;
#[cfg(test)]
mod tests;

pub use options::VelloRendererOptions;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use ::vello::Scene as VelloScene;
use debug_timer::debug_timer;
use futures_channel::oneshot;
use peniko::ImageData;
use rustc_hash::{FxHashMap, FxHashSet};
use web_time::Instant;
use wgpu::{BindGroup, Texture, TextureView, util::TextureBlitter};

use super::VelloScenePainter;
use super::dynamic_textures::DynamicTexturePool;
use super::shared::{DevicePool, PooledHandle, SharedRenderer, lock};
#[cfg(not(target_arch = "wasm32"))]
use super::shared::{claim_prewarm, clear_prewarm, start_prewarm};
use crate::wgpu_context::{AlphaConvertBlitter, DeviceHandle, SurfaceRenderer};
use crate::{
    RegisterResourceError, RegisterResourceErrorKind, RenderContext, ResourceId, WindowHandle,
    WindowRenderer,
};
use frame::{
    acquire_surface_frame, prepare_active_frame, present_frame_target, render_scene_to_target,
    warn_render,
};
use options::{
    GpuContext, ResumeParams, initialize_surface_state, renderer_key, select_composite_alpha_mode,
    spawn_init,
};

struct ActiveRenderState {
    renderer: Arc<SharedRenderer>,
    render_surface: SurfaceRenderer<'static>,
    device: PooledHandle,
    target: TextureView,
    blitter: SurfaceBlitter,
    target_blit_bind_group: Option<BindGroup>,
    pending_size: Option<(u32, u32)>,
    recovery: Option<SurfaceRecovery>,
    in_flight: Arc<AtomicUsize>,
    retry_wake_needed: Arc<AtomicBool>,
}

#[derive(Clone, Copy)]
enum SurfaceRecovery {
    Reconfigure,
    Recreate,
}

enum SurfaceBlitter {
    Convert(AlphaConvertBlitter),
    Copy(TextureBlitter),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameStatus {
    Presented,
    Retry,
    Occluded,
    DeviceLost,
}

struct InitOutput {
    active: ActiveRenderState,
    pool: Arc<DevicePool>,
}

enum RenderState {
    Suspended,
    Pending {
        receiver: oneshot::Receiver<Result<InitOutput, String>>,
    },
    Active(Box<ActiveRenderState>),
}

pub struct VelloWindowRenderer {
    render_state: RenderState,
    window_handle: Option<Arc<dyn WindowHandle>>,
    wgpu_context: GpuContext,
    scene: VelloScene,
    config: VelloRendererOptions,
    texture_handles: FxHashMap<ResourceId, ImageData>,
    dirty_override_images: FxHashSet<ResourceId>,
    dynamic_textures: DynamicTexturePool,
    frame_count: u64,
    on_frame_complete: Option<Arc<dyn Fn() + Send + Sync>>,
    last_warning: Option<Instant>,
}

impl Default for VelloWindowRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl VelloWindowRenderer {
    pub fn prewarm(options: VelloRendererOptions) {
        #[cfg(not(target_arch = "wasm32"))]
        start_prewarm(options);
        #[cfg(target_arch = "wasm32")]
        let _ = options;
    }

    pub fn prewarm_default() {
        Self::prewarm(VelloRendererOptions::default());
    }

    pub fn clear_prewarm() {
        #[cfg(not(target_arch = "wasm32"))]
        clear_prewarm();
    }

    #[must_use]
    pub fn new() -> Self {
        Self::with_options(VelloRendererOptions::default())
    }

    #[must_use]
    pub fn with_options(config: impl Into<VelloRendererOptions>) -> Self {
        let config = config.into();
        let wgpu_context = GpuContext::new(&config);
        Self::with_context(config, wgpu_context)
    }

    fn with_context(config: VelloRendererOptions, wgpu_context: GpuContext) -> Self {
        Self {
            render_state: RenderState::Suspended,
            wgpu_context,
            config,
            window_handle: None,
            scene: VelloScene::new(),
            texture_handles: FxHashMap::default(),
            dirty_override_images: FxHashSet::default(),
            dynamic_textures: DynamicTexturePool::default(),
            frame_count: 0,
            on_frame_complete: None,
            last_warning: None,
        }
    }

    pub fn set_frame_complete_callback(&mut self, callback: Arc<dyn Fn() + Send + Sync>) {
        self.on_frame_complete = Some(callback);
    }

    pub fn poll_device(&mut self) -> bool {
        let RenderState::Active(state) = &mut self.render_state else {
            return false;
        };
        if let Err(error) = state.render_surface.device().poll(wgpu::PollType::Poll) {
            warn_render(&mut self.last_warning, error, "poll");
        }
        let max_in_flight = usize::try_from(
            state
                .render_surface
                .config
                .desired_maximum_frame_latency
                .max(1),
        )
        .unwrap_or(1);
        state.in_flight.load(Ordering::Acquire) < max_in_flight
    }

    #[must_use]
    pub fn current_device_handle(&self) -> Option<&DeviceHandle> {
        match &self.render_state {
            RenderState::Active(active) => Some(&active.render_surface.device_handle),
            RenderState::Pending { .. } | RenderState::Suspended => None,
        }
    }

    pub fn mark_resource_dirty(&mut self, resource_id: ResourceId) {
        if self.texture_handles.contains_key(&resource_id) {
            self.dirty_override_images.insert(resource_id);
        }
    }

    pub fn render_frame<DrawFn: for<'scene> FnOnce(&mut VelloScenePainter<'scene, 'scene>)>(
        &mut self,
        draw_fn: DrawFn,
    ) -> FrameStatus {
        let RenderState::Active(state) = &mut self.render_state else {
            return FrameStatus::Retry;
        };
        if let Some(early) =
            prepare_active_frame(state, self.window_handle.as_ref(), &mut self.last_warning)
        {
            return early;
        }
        let surface_texture = match acquire_surface_frame(state, &mut self.last_warning) {
            Ok(texture) => texture,
            Err(status) => return status,
        };

        debug_timer!(timer, feature = "log_frame_times");
        self.dynamic_textures.begin_frame();
        draw_fn(&mut VelloScenePainter {
            inner: &mut self.scene,
            renderer: Some(&state.renderer.vello),
            device_handle: Some(&state.render_surface.device_handle),
            texture_handles: Some(&mut self.texture_handles),
            dirty_override_images: Some(&mut self.dirty_override_images),
            dynamic_textures: Some(&mut self.dynamic_textures),
        });
        timer.record_time("cmd");

        let result = render_scene_to_target(
            state,
            &self.scene,
            &self.config,
            &self.texture_handles,
            &mut self.dirty_override_images,
            &mut self.dynamic_textures,
            &mut self.frame_count,
        );
        self.scene.reset();
        if let Err(error) = result {
            warn_render(&mut self.last_warning, error, "render to texture");
            return FrameStatus::Retry;
        }
        timer.record_time("render");

        present_frame_target(
            state,
            surface_texture,
            self.on_frame_complete.as_ref().map(Arc::clone),
            &mut self.last_warning,
        );
        timer.record_time("present");
        timer.print_times("vello: ");
        FrameStatus::Presented
    }
}

impl Drop for VelloWindowRenderer {
    fn drop(&mut self) {
        self.suspend();
    }
}

impl RenderContext for VelloWindowRenderer {
    fn try_register_custom_resource(
        &mut self,
        resource: Box<dyn std::any::Any>,
    ) -> Result<ResourceId, RegisterResourceError> {
        let RenderState::Active(active) = &mut self.render_state else {
            return Err(RegisterResourceErrorKind::NotActive.into());
        };

        if let Ok(texture) = resource.downcast::<Texture>() {
            let id = ResourceId::new();
            self.texture_handles
                .insert(id, lock(&active.renderer.vello).register_texture(*texture));
            self.dirty_override_images.insert(id);
            Ok(id)
        } else {
            Err(RegisterResourceErrorKind::UnsupportedResourceKind.into())
        }
    }

    fn unregister_resource(&mut self, resource_id: ResourceId) {
        let RenderState::Active(active) = &mut self.render_state else {
            return;
        };

        self.dirty_override_images.remove(&resource_id);
        if let Some(handle) = self.texture_handles.remove(&resource_id) {
            lock(&active.renderer.vello).unregister_texture(handle);
        }
    }

    fn renderer_specific_context(&self) -> Option<Box<dyn std::any::Any>> {
        match &self.render_state {
            RenderState::Active(active) => {
                Some(Box::new(active.render_surface.device_handle.clone()))
            }
            RenderState::Pending { .. } | RenderState::Suspended => None,
        }
    }
}

impl WindowRenderer for VelloWindowRenderer {
    type ScenePainter<'scene>
        = VelloScenePainter<'scene, 'scene>
    where
        Self: 'scene;

    fn is_active(&self) -> bool {
        matches!(self.render_state, RenderState::Active(_))
    }

    fn is_pending(&self) -> bool {
        matches!(self.render_state, RenderState::Pending { .. })
    }

    fn resume<ReadyFn: FnOnce() + 'static>(
        &mut self,
        window_handle: Arc<dyn WindowHandle>,
        width: u32,
        height: u32,
        on_ready: ReadyFn,
    ) {
        if !matches!(self.render_state, RenderState::Suspended) {
            return;
        }

        let (sender, receiver) = oneshot::channel();
        self.render_state = RenderState::Pending { receiver };
        self.window_handle = Some(Arc::clone(&window_handle));

        let fallback = self
            .wgpu_context
            .fallback_backends
            .map(|backends| (backends, Arc::clone(&window_handle)));
        #[cfg(not(target_arch = "wasm32"))]
        let prewarmed = if self.wgpu_context.use_global_prewarm {
            claim_prewarm(&self.wgpu_context.pool_key)
        } else {
            None
        };
        #[cfg(not(target_arch = "wasm32"))]
        let (pool, surface, existing_device, prewarmed_guard) = {
            let matched = prewarmed.as_ref().and_then(|warmed| {
                let surface = warmed
                    .pool
                    .instance()
                    .create_surface(Arc::clone(&window_handle))
                    .ok()?;
                let device = warmed.pool.compatible_device(&surface)?;
                Some((Arc::clone(&warmed.pool), surface, device))
            });
            if let Some((warmed_pool, surface, device)) = matched {
                (warmed_pool, Ok(surface), Some(device), prewarmed)
            } else {
                drop(prewarmed);
                let pool = Arc::clone(&self.wgpu_context.pool);
                let surface = pool.instance().create_surface(window_handle);
                let existing_device = surface
                    .as_ref()
                    .ok()
                    .and_then(|surface| pool.compatible_device(surface));
                (pool, surface, existing_device, None)
            }
        };
        #[cfg(target_arch = "wasm32")]
        let (pool, surface, existing_device) = {
            let pool = Arc::clone(&self.wgpu_context.pool);
            let surface = pool.instance().create_surface(window_handle);
            let existing_device = surface
                .as_ref()
                .ok()
                .and_then(|surface| pool.compatible_device(surface));
            (pool, surface, existing_device)
        };

        let params = ResumeParams {
            instance: pool.instance().clone(),
            pool,
            surface,
            existing_device,
            fallback,
            extra_features: self.wgpu_context.extra_features,
            override_limits: self.wgpu_context.override_limits.clone(),
            renderer_key: renderer_key(&self.config),
            composite_alpha_mode: select_composite_alpha_mode(self.config.composite_alpha_mode),
            desired_maximum_frame_latency: self.config.desired_maximum_frame_latency,
            width,
            height,
            #[cfg(not(target_arch = "wasm32"))]
            prewarmed_guard,
        };

        spawn_init(async move {
            let initialized = initialize_surface_state(params).await;
            let _ = sender.send(initialized);
            on_ready();
        });
    }

    fn complete_resume(&mut self) -> bool {
        match &mut self.render_state {
            RenderState::Active(_) => true,
            RenderState::Suspended => false,
            RenderState::Pending { receiver } => match receiver.try_recv() {
                Ok(Some(Ok(InitOutput { active, pool }))) => {
                    self.wgpu_context.adopt(pool);
                    self.render_state = RenderState::Active(Box::new(active));
                    true
                }
                Ok(Some(Err(error))) => {
                    warn_render(&mut self.last_warning, error, "resume renderer");
                    self.render_state = RenderState::Suspended;
                    false
                }
                Ok(None) => false,
                Err(_) => {
                    self.render_state = RenderState::Suspended;
                    false
                }
            },
        }
    }

    fn suspend(&mut self) {
        if let RenderState::Active(active) = &mut self.render_state {
            let mut renderer = lock(&active.renderer.vello);
            for (_id, handle) in self.texture_handles.drain() {
                renderer.unregister_texture(handle);
            }
            self.dirty_override_images.clear();
            self.dynamic_textures.clear(&mut renderer);
            if Arc::strong_count(&active.renderer) == 1 {
                renderer.trim_all_resources();
            } else {
                renderer.trim_resources(60);
            }
        }
        self.render_state = RenderState::Suspended;
    }

    fn set_size(&mut self, width: u32, height: u32) {
        if let RenderState::Active(active) = &mut self.render_state {
            let config = &active.render_surface.config;
            active.pending_size = ((width, height) != (config.width, config.height))
                .then_some((width.max(1), height.max(1)));
        }
    }

    fn render<DrawFn: FnOnce(&mut Self::ScenePainter<'_>)>(&mut self, draw_fn: DrawFn) {
        self.render_frame(draw_fn);
    }
}
