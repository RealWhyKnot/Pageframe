// Copyright (c) DioxusLabs and the anyrender contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize};

use ::vello::AaConfig;
use peniko::Color;
use wgpu::{
    Backends, CompositeAlphaMode, CreateSurfaceError, Features, Instance, Limits, PipelineCache,
    PresentMode, Surface, TextureFormat, util::TextureBlitter,
};

use super::frame::frame_target;
use super::{ActiveRenderState, InitOutput, SurfaceBlitter};
use crate::vello::backends::{BackendChoice, create_instance};
#[cfg(not(target_arch = "wasm32"))]
use crate::vello::shared::PrewarmedResources;
use crate::vello::shared::{DevicePool, PoolKey, PooledHandle, RendererKey};
use crate::wgpu_context::{
    AlphaConversion, AlphaConvertBlitter, DeviceHandle, SurfaceRenderer,
    SurfaceRendererConfiguration, WgpuContextError,
};
use crate::{CompositeAlphaMode as RenderCompositeAlphaMode, RendererConfig, WindowHandle};

#[cfg(target_arch = "wasm32")]
pub(super) fn spawn_init<Fut: Future<Output = ()> + 'static>(fut: Fut) {
    wasm_bindgen_futures::spawn_local(fut);
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn spawn_init<Fut: Future<Output = ()>>(fut: Fut) {
    pollster::block_on(fut);
}

#[derive(Clone)]
#[non_exhaustive]
pub struct VelloRendererOptions {
    pub features: Option<Features>,
    pub limits: Option<Limits>,
    pub base_color: Color,
    pub antialiasing_method: AaConfig,
    pub composite_alpha_mode: RenderCompositeAlphaMode,
    pub pipeline_cache: Option<PipelineCache>,
    pub desired_maximum_frame_latency: u32,
}

impl Default for VelloRendererOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl VelloRendererOptions {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            features: None,
            limits: None,
            base_color: Color::WHITE,
            antialiasing_method: AaConfig::Msaa16,
            composite_alpha_mode: RenderCompositeAlphaMode::Auto,
            pipeline_cache: None,
            desired_maximum_frame_latency: 2,
        }
    }

    #[must_use]
    pub fn features(self, features: Features) -> Self {
        Self {
            features: Some(features),
            ..self
        }
    }

    #[must_use]
    pub fn limits(self, limits: Limits) -> Self {
        Self {
            limits: Some(limits),
            ..self
        }
    }

    #[must_use]
    pub fn base_color(self, base_color: Color) -> Self {
        Self { base_color, ..self }
    }

    #[must_use]
    pub fn antialiasing_method(self, antialiasing_method: AaConfig) -> Self {
        Self {
            antialiasing_method,
            ..self
        }
    }

    #[must_use]
    pub fn composite_alpha_mode(self, composite_alpha_mode: RenderCompositeAlphaMode) -> Self {
        Self {
            composite_alpha_mode,
            ..self
        }
    }

    #[must_use]
    pub fn pipeline_cache(self, pipeline_cache: PipelineCache) -> Self {
        Self {
            pipeline_cache: Some(pipeline_cache),
            ..self
        }
    }

    #[must_use]
    pub fn desired_maximum_frame_latency(self, desired_maximum_frame_latency: u32) -> Self {
        Self {
            desired_maximum_frame_latency,
            ..self
        }
    }
}

impl From<RendererConfig> for VelloRendererOptions {
    fn from(config: RendererConfig) -> Self {
        Self {
            base_color: config.base_color.unwrap_or(Color::WHITE),
            composite_alpha_mode: config.composite_alpha_mode.unwrap_or_default(),
            ..Self::default()
        }
    }
}

pub(super) struct GpuContext {
    pub(super) pool: Arc<DevicePool>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) pool_key: PoolKey,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) use_global_prewarm: bool,
    pub(super) fallback_backends: Option<Backends>,
    pub(super) extra_features: Option<Features>,
    pub(super) override_limits: Option<Limits>,
}

impl GpuContext {
    pub(super) fn new(config: &VelloRendererOptions) -> Self {
        let mut context = Self::with_pool(config, BackendChoice::from_env(), DevicePool::shared);
        #[cfg(not(target_arch = "wasm32"))]
        {
            context.use_global_prewarm = true;
        }
        context
    }

    pub(super) fn with_pool(
        config: &VelloRendererOptions,
        backends: BackendChoice,
        pool: impl FnOnce(&PoolKey) -> Arc<DevicePool>,
    ) -> Self {
        let key = pool_key(config, backends);
        Self {
            fallback_backends: backends.fallback,
            extra_features: Some(key.features),
            override_limits: key.limits.clone(),
            pool: pool(&key),
            #[cfg(not(target_arch = "wasm32"))]
            pool_key: key,
            #[cfg(not(target_arch = "wasm32"))]
            use_global_prewarm: false,
        }
    }

    pub(super) fn adopt(&mut self, pool: Arc<DevicePool>) {
        if !Arc::ptr_eq(&self.pool, &pool) {
            self.pool = pool;
            self.fallback_backends = None;
        }
    }
}

pub(super) fn pool_key(config: &VelloRendererOptions, backends: BackendChoice) -> PoolKey {
    PoolKey::from_options(config, backends)
}

pub(super) fn renderer_key(config: &VelloRendererOptions) -> RendererKey {
    RendererKey::from_options(config)
}

pub(super) const fn select_composite_alpha_mode(
    mode: RenderCompositeAlphaMode,
) -> CompositeAlphaMode {
    match mode {
        RenderCompositeAlphaMode::Auto => CompositeAlphaMode::Auto,
        RenderCompositeAlphaMode::Opaque => CompositeAlphaMode::Opaque,
        RenderCompositeAlphaMode::Transparent => {
            #[cfg(target_vendor = "apple")]
            {
                CompositeAlphaMode::PostMultiplied
            }
            #[cfg(not(target_vendor = "apple"))]
            {
                CompositeAlphaMode::PreMultiplied
            }
        }
    }
}

pub(super) struct ResumeParams {
    pub(super) pool: Arc<DevicePool>,
    pub(super) instance: Instance,
    pub(super) surface: Result<Surface<'static>, CreateSurfaceError>,
    pub(super) existing_device: Option<PooledHandle>,
    pub(super) fallback: Option<(Backends, Arc<dyn WindowHandle>)>,
    pub(super) extra_features: Option<Features>,
    pub(super) override_limits: Option<Limits>,
    pub(super) renderer_key: RendererKey,
    pub(super) composite_alpha_mode: CompositeAlphaMode,
    pub(super) desired_maximum_frame_latency: u32,
    pub(super) width: u32,
    pub(super) height: u32,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) prewarmed_guard: Option<PrewarmedResources>,
}

pub(super) async fn initialize_surface_state(params: ResumeParams) -> Result<InitOutput, String> {
    let (surface, device) = match (params.surface, params.existing_device) {
        (Ok(surface), Some(device)) => (surface, device),
        (surface, _) => {
            let (surface, device_handle) = connect_surface(
                params.instance,
                surface,
                params.fallback,
                params.extra_features,
                params.override_limits,
            )
            .await
            .map_err(|error| format!("connect GPU device: {error:?}"))?;
            (surface, PooledHandle::watch(device_handle))
        }
    };
    let pool = params.pool.for_instance(device.handle.instance.clone());
    let (device, renderer) = pool
        .attach(device, &surface, &params.renderer_key)
        .map_err(|error| format!("create Vello renderer: {error}"))?;
    #[cfg(not(target_arch = "wasm32"))]
    drop(params.prewarmed_guard);

    let composite_alpha_mode = resolve_alpha_mode(
        &surface.get_capabilities(&device.handle.adapter).alpha_modes,
        params.composite_alpha_mode,
    )?;

    #[cfg(not(target_vendor = "apple"))]
    let needs_alpha_conversion = composite_alpha_mode == CompositeAlphaMode::PreMultiplied;
    #[cfg(target_vendor = "apple")]
    let needs_alpha_conversion = composite_alpha_mode == CompositeAlphaMode::PostMultiplied
        || composite_alpha_mode == CompositeAlphaMode::PreMultiplied;

    let render_surface = SurfaceRenderer::new(
        surface,
        SurfaceRendererConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            formats: vec![TextureFormat::Rgba8Unorm, TextureFormat::Bgra8Unorm],
            width: params.width,
            height: params.height,
            present_mode: PresentMode::AutoVsync,
            desired_maximum_frame_latency: params.desired_maximum_frame_latency,
            alpha_mode: composite_alpha_mode,
            view_formats: vec![],
        },
        None,
        device.handle.clone(),
    )
    .map_err(|error| format!("configure render surface: {error}"))?;

    let target = frame_target(&render_surface);
    let format = render_surface.config.format;
    let blitter = if needs_alpha_conversion {
        SurfaceBlitter::Convert(AlphaConvertBlitter::new(
            render_surface.device(),
            format,
            AlphaConversion::Premultiply,
        ))
    } else {
        SurfaceBlitter::Copy(TextureBlitter::new(render_surface.device(), format))
    };
    let target_blit_bind_group = match &blitter {
        SurfaceBlitter::Convert(convert) => {
            Some(convert.create_bind_group(render_surface.device(), &target))
        }
        SurfaceBlitter::Copy(_) => None,
    };

    Ok(InitOutput {
        active: ActiveRenderState {
            renderer,
            render_surface,
            device,
            target,
            blitter,
            target_blit_bind_group,
            pending_size: None,
            recovery: None,
            in_flight: Arc::new(AtomicUsize::new(0)),
            retry_wake_needed: Arc::new(AtomicBool::new(false)),
        },
        pool,
    })
}

fn resolve_alpha_mode(
    supported: &[CompositeAlphaMode],
    preferred: CompositeAlphaMode,
) -> Result<CompositeAlphaMode, String> {
    if supported.contains(&preferred) {
        return Ok(preferred);
    }
    let mut alpha_modes = supported.to_vec();
    alpha_modes.sort_unstable_by(|first, second| {
        let rank = |mode: CompositeAlphaMode| match mode {
            CompositeAlphaMode::PreMultiplied => 0,
            CompositeAlphaMode::PostMultiplied => 1,
            CompositeAlphaMode::Opaque | CompositeAlphaMode::Inherit | CompositeAlphaMode::Auto => {
                2
            }
        };
        rank(*first).cmp(&rank(*second))
    });
    alpha_modes
        .first()
        .copied()
        .ok_or_else(|| String::from("surface did not report any alpha modes"))
}

type ConnectError = Box<(WgpuContextError, Option<WgpuContextError>)>;

async fn connect_surface(
    instance: Instance,
    primary_surface: Result<Surface<'static>, CreateSurfaceError>,
    fallback: Option<(Backends, Arc<dyn WindowHandle>)>,
    extra_features: Option<Features>,
    override_limits: Option<Limits>,
) -> Result<(Surface<'static>, DeviceHandle), ConnectError> {
    let primary = match primary_surface {
        Ok(surface) => DeviceHandle::new_from_compatible_surface(
            instance,
            Some(&surface),
            extra_features,
            override_limits.clone(),
        )
        .await
        .map(|device_handle| (surface, device_handle)),
        Err(error) => Err(WgpuContextError::from(error)),
    };
    let fallback = fallback.map(|(backends, window_handle)| {
        connect_fallback(backends, window_handle, extra_features, override_limits)
    });
    or_fallback(primary, fallback).await.map_err(Box::new)
}

pub(super) async fn or_fallback<Value, ErrKind>(
    primary: Result<Value, ErrKind>,
    fallback: Option<impl Future<Output = Result<Value, ErrKind>>>,
) -> Result<Value, (ErrKind, Option<ErrKind>)> {
    let primary = match primary {
        Ok(connected) => return Ok(connected),
        Err(error) => error,
    };
    let Some(fallback) = fallback else {
        return Err((primary, None));
    };
    fallback.await.map_err(|fallback| (primary, Some(fallback)))
}

async fn connect_fallback(
    backends: Backends,
    window_handle: Arc<dyn WindowHandle>,
    extra_features: Option<Features>,
    override_limits: Option<Limits>,
) -> Result<(Surface<'static>, DeviceHandle), WgpuContextError> {
    let instance = create_instance(backends);
    let surface = instance.create_surface(window_handle)?;
    let device_handle = DeviceHandle::new_from_compatible_surface(
        instance,
        Some(&surface),
        extra_features,
        override_limits,
    )
    .await?;
    Ok((surface, device_handle))
}
