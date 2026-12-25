// Copyright 2022 the Vello Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use wgpu::{
    Adapter, Device, Features, Instance, Limits, MemoryHints, Queue, Surface, SurfaceTarget,
};

mod alpha_blitter;
#[cfg(not(target_arch = "wasm32"))]
mod buffer_renderer;
mod error;
mod surface_renderer;
mod util;

pub use alpha_blitter::{AlphaConversion, AlphaConvertBlitter};
#[cfg(not(target_arch = "wasm32"))]
pub use buffer_renderer::{BufferRenderer, BufferRendererConfig};
pub use error::WgpuContextError;
pub use surface_renderer::{
    GetCurrentSurfaceTextureErr, SurfaceRenderer, SurfaceRendererConfiguration,
    TextureConfiguration,
};
#[cfg(not(target_arch = "wasm32"))]
pub use util::block_on_wgpu;

#[derive(Clone, Debug)]
pub struct DeviceHandle {
    pub instance: Instance,
    pub adapter: Adapter,
    pub device: Device,
    pub queue: Queue,
}

impl DeviceHandle {
    pub async fn new_from_compatible_surface(
        instance: Instance,
        compatible_surface: Option<&Surface<'_>>,
        extra_features: Option<Features>,
        override_limits: Option<Limits>,
    ) -> Result<Self, WgpuContextError> {
        let adapter =
            wgpu::util::initialize_adapter_from_env_or_default(&instance, compatible_surface)
                .await?;

        let requested_features = extra_features.unwrap_or(Features::empty());
        let available_features = adapter.features();
        let required_features = requested_features & available_features;

        let required_limits = override_limits.unwrap_or_else(|| Limits {
            max_inter_stage_shader_variables: 15,
            ..Limits::default()
        });

        let descriptor = wgpu::DeviceDescriptor {
            label: None,
            required_features,
            required_limits,
            memory_hints: MemoryHints::MemoryUsage,
            trace: wgpu::Trace::default(),
            experimental_features: wgpu::ExperimentalFeatures::default(),
            default_queue: wgpu::QueueDescriptor::default(),
        };
        let (device, queue) = adapter.request_device(&descriptor).await?;

        Ok(Self {
            instance,
            adapter,
            device,
            queue,
        })
    }

    pub fn create_surface<'window>(
        &self,
        window: impl Into<SurfaceTarget<'window>>,
        surface_config: SurfaceRendererConfiguration,
        intermediate_texture_config: Option<TextureConfiguration>,
    ) -> Result<SurfaceRenderer<'window>, WgpuContextError> {
        let surface = self.instance.create_surface(window.into())?;
        SurfaceRenderer::new(
            surface,
            surface_config,
            intermediate_texture_config,
            self.clone(),
        )
    }
}

pub struct WGPUContext {
    pub instance: Instance,
    pub device_pool: Vec<DeviceHandle>,
    extra_features: Option<Features>,
    override_limits: Option<Limits>,
}

impl Default for WGPUContext {
    fn default() -> Self {
        Self::new()
    }
}

impl WGPUContext {
    #[must_use]
    pub fn new() -> Self {
        Self::with_features_and_limits(None, None)
    }

    #[must_use]
    pub fn with_features_and_limits(
        extra_features: Option<Features>,
        override_limits: Option<Limits>,
    ) -> Self {
        Self {
            instance: Instance::new(wgpu::InstanceDescriptor {
                backends: wgpu::Backends::from_env().unwrap_or_default(),
                flags: wgpu::InstanceFlags::from_build_config().with_env(),
                backend_options: wgpu::BackendOptions::from_env_or_default(),
                memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
                display: None,
            }),
            device_pool: Vec::new(),
            extra_features,
            override_limits,
        }
    }

    #[must_use]
    pub const fn extra_features(&self) -> Option<Features> {
        self.extra_features
    }

    #[must_use]
    pub fn override_limits(&self) -> Option<Limits> {
        self.override_limits.clone()
    }

    pub fn create_surface<'window>(
        &self,
        window: impl Into<SurfaceTarget<'window>>,
    ) -> Result<Surface<'window>, WgpuContextError> {
        Ok(self.instance.create_surface(window.into())?)
    }

    pub async fn create_surface_renderer<'window>(
        &mut self,
        window: impl Into<SurfaceTarget<'window>>,
        surface_config: SurfaceRendererConfiguration,
        intermediate_texture_config: Option<TextureConfiguration>,
    ) -> Result<SurfaceRenderer<'window>, WgpuContextError> {
        let surface = self.create_surface(window.into())?;

        let dev_id = self
            .find_or_create_device(Some(&surface))
            .await
            .or(Err(WgpuContextError::NoCompatibleDevice))?;
        let device_handle = self.device_pool[dev_id].clone();

        SurfaceRenderer::new(
            surface,
            surface_config,
            intermediate_texture_config,
            device_handle,
        )
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub async fn create_buffer_renderer(
        &mut self,
        config: BufferRendererConfig,
    ) -> Result<BufferRenderer, WgpuContextError> {
        let dev_id = self
            .find_or_create_device(None)
            .await
            .or(Err(WgpuContextError::NoCompatibleDevice))?;
        let device_handle = self.device_pool[dev_id].clone();

        Ok(BufferRenderer::new(config, device_handle, dev_id))
    }

    pub async fn find_or_create_device(
        &mut self,
        compatible_surface: Option<&Surface<'_>>,
    ) -> Result<usize, WgpuContextError> {
        match self.find_existing_device_idx(compatible_surface) {
            Some(device_id) => Ok(device_id),
            None => self.create_device(compatible_surface).await,
        }
    }

    #[must_use]
    pub fn find_compatible_device_handle(
        &self,
        compatible_surface: Option<&Surface<'_>>,
    ) -> Option<DeviceHandle> {
        self.find_existing_device_idx(compatible_surface)
            .map(|idx| self.device_pool[idx].clone())
    }

    fn find_existing_device_idx(&self, compatible_surface: Option<&Surface<'_>>) -> Option<usize> {
        match compatible_surface {
            Some(surface) => self
                .device_pool
                .iter()
                .enumerate()
                .find(|(_, handle)| handle.adapter.is_surface_supported(surface))
                .map(|(idx, _)| idx),
            None => (!self.device_pool.is_empty()).then_some(0),
        }
    }

    pub fn create_device_handle(
        &self,
        compatible_surface: Option<&Surface<'_>>,
    ) -> impl Future<Output = Result<DeviceHandle, WgpuContextError>> {
        DeviceHandle::new_from_compatible_surface(
            self.instance.clone(),
            compatible_surface,
            self.extra_features,
            self.override_limits.clone(),
        )
    }

    async fn create_device(
        &mut self,
        compatible_surface: Option<&Surface<'_>>,
    ) -> Result<usize, WgpuContextError> {
        let device_handle = self.create_device_handle(compatible_surface).await?;
        self.device_pool.push(device_handle);
        Ok(self.device_pool.len() - 1)
    }
}
