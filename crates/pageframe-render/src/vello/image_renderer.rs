// Copyright (c) DioxusLabs and the anyrender contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};

use ::vello::{Renderer as VelloRenderer, RendererOptions, Scene as VelloScene};
use peniko::ImageData;
use rustc_hash::{FxHashMap, FxHashSet};
use wgpu::{Backend, Features, PipelineCache, PowerPreference, TextureUsages};

use super::backends::{BackendChoice, create_instance};
use super::dynamic_textures::DynamicTexturePool;
use super::shared::{PooledHandle, lock};
use super::{DEFAULT_THREADS, VelloScenePainter};
use crate::wgpu_context::{BufferRenderer, BufferRendererConfig, DeviceHandle};
use crate::{ImageRenderer, RenderContext, ResourceId};

#[derive(PartialEq)]
struct AdapterSelection {
    choice: BackendChoice,
    adapter_name: Option<String>,
    power_preference: Option<PowerPreference>,
}

struct HeadlessContext {
    renderer: Mutex<VelloRenderer>,
    device: PooledHandle,
}

static HEADLESS_CONTEXT: Mutex<Option<(AdapterSelection, Arc<HeadlessContext>)>> = Mutex::new(None);

impl HeadlessContext {
    fn open_device(choice: BackendChoice) -> DeviceHandle {
        let primary = pollster::block_on(DeviceHandle::new_from_compatible_surface(
            create_instance(choice.primary),
            None,
            Some(Features::PIPELINE_CACHE),
            None,
        ));
        match (primary, choice.fallback) {
            (Ok(handle), _) => handle,
            (Err(_), Some(fallback)) => {
                pollster::block_on(DeviceHandle::new_from_compatible_surface(
                    create_instance(fallback),
                    None,
                    Some(Features::PIPELINE_CACHE),
                    None,
                ))
                .expect("compatible GPU device exists on fallback backend")
            }
            (Err(err), None) => panic!("No compatible device found: {err:?}"),
        }
    }

    fn new(choice: BackendChoice, pipeline_cache: Option<PipelineCache>) -> Self {
        let handle = Self::open_device(choice);
        let num_init_threads = if handle.adapter.get_info().backend == Backend::Dx12 {
            NonZeroUsize::new(1)
        } else {
            DEFAULT_THREADS
        };
        let persistent_cache = if pipeline_cache.is_none() {
            super::pipeline_cache::PersistentPipelineCache::load(
                &handle.device,
                &handle.adapter,
                ::vello::AaConfig::Area,
            )
        } else {
            None
        };
        let cache =
            pipeline_cache.or_else(|| persistent_cache.as_ref().map(|item| item.cache().clone()));
        let renderer = VelloRenderer::new(
            &handle.device,
            RendererOptions {
                use_cpu: false,
                num_init_threads,
                antialiasing_support: ::vello::AaSupport::area_only(),
                pipeline_cache: cache,
            },
        )
        .expect("Vello headless renderer initializes on compatible GPU device");
        if let Some(persistent) = persistent_cache {
            persistent.save();
        }

        Self {
            renderer: Mutex::new(renderer),
            device: PooledHandle::watch(handle),
        }
    }

    fn acquire(selection: AdapterSelection, pipeline_cache: Option<PipelineCache>) -> Arc<Self> {
        let mut cached = lock(&HEADLESS_CONTEXT);
        if pipeline_cache.is_some() {
            return Arc::new(Self::new(selection.choice, pipeline_cache));
        }
        if let Some((key, context)) = cached.as_ref()
            && *key == selection
            && context.device.is_usable()
        {
            return Arc::clone(context);
        }
        let context = Arc::new(Self::new(selection.choice, None));
        *cached = Some((selection, Arc::clone(&context)));
        context
    }
}

pub struct VelloImageRenderer {
    buffer_renderer: BufferRenderer,
    context: Arc<HeadlessContext>,
    scene: VelloScene,
    texture_handles: FxHashMap<ResourceId, ImageData>,
    dirty_override_images: FxHashSet<ResourceId>,
    dynamic_textures: DynamicTexturePool,
}

impl VelloImageRenderer {
    #[must_use]
    pub fn with_pipeline_cache(
        width: u32,
        height: u32,
        pipeline_cache: Option<PipelineCache>,
    ) -> Self {
        let choice = BackendChoice::from_env();
        let context = HeadlessContext::acquire(
            AdapterSelection {
                choice,
                adapter_name: std::env::var("WGPU_ADAPTER_NAME").ok(),
                power_preference: PowerPreference::from_env(),
            },
            pipeline_cache,
        );

        let buffer_renderer = BufferRenderer::new(
            BufferRendererConfig {
                width,
                height,
                usage: TextureUsages::STORAGE_BINDING,
            },
            context.device.handle.clone(),
            0,
        );

        Self {
            buffer_renderer,
            context,
            scene: VelloScene::new(),
            texture_handles: FxHashMap::default(),
            dirty_override_images: FxHashSet::default(),
            dynamic_textures: DynamicTexturePool::default(),
        }
    }

    pub fn mark_resource_dirty(&mut self, resource_id: ResourceId) {
        if self.texture_handles.contains_key(&resource_id) {
            self.dirty_override_images.insert(resource_id);
        }
    }
}

impl Drop for VelloImageRenderer {
    fn drop(&mut self) {
        self.dirty_override_images.clear();
        let mut renderer = lock(&self.context.renderer);
        self.dynamic_textures.clear(&mut renderer);
        for (_, handle) in self.texture_handles.drain() {
            renderer.unregister_texture(handle);
        }
    }
}

impl RenderContext for VelloImageRenderer {}
impl ImageRenderer for VelloImageRenderer {
    type ScenePainter<'scene>
        = VelloScenePainter<'scene, 'scene>
    where
        Self: 'scene;

    fn new(width: u32, height: u32) -> Self {
        Self::with_pipeline_cache(width, height, None)
    }

    fn resize(&mut self, width: u32, height: u32) {
        self.buffer_renderer.resize(width, height);
    }

    fn reset(&mut self) {
        self.scene.reset();
    }

    fn render_to_vec<DrawFn: FnOnce(&mut Self::ScenePainter<'_>)>(
        &mut self,
        draw_fn: DrawFn,
        cpu_buffer: &mut Vec<u8>,
    ) {
        let size = self.buffer_renderer.size();
        let len = usize::try_from(size.width)
            .unwrap_or(0)
            .saturating_mul(usize::try_from(size.height).unwrap_or(0))
            .saturating_mul(4);
        cpu_buffer.resize(len, 0);
        self.render(draw_fn, cpu_buffer);
    }

    fn render<DrawFn: FnOnce(&mut Self::ScenePainter<'_>)>(
        &mut self,
        draw_fn: DrawFn,
        cpu_buffer: &mut [u8],
    ) {
        self.dynamic_textures.begin_frame();
        draw_fn(&mut VelloScenePainter {
            inner: &mut self.scene,
            renderer: Some(&self.context.renderer),
            device_handle: Some(&self.buffer_renderer.device_handle),
            texture_handles: Some(&mut self.texture_handles),
            dirty_override_images: Some(&mut self.dirty_override_images),
            dynamic_textures: Some(&mut self.dynamic_textures),
        });

        let mut vello_renderer = lock(&self.context.renderer);
        for resource_id in self.dirty_override_images.drain() {
            if let Some(handle) = self.texture_handles.get(&resource_id) {
                vello_renderer.mark_override_image_dirty(handle);
            }
        }
        self.dynamic_textures.mark_dirty(&mut vello_renderer);
        self.dynamic_textures
            .flush(&self.buffer_renderer.device_handle);

        let size = self.buffer_renderer.size();
        vello_renderer
            .render_to_texture(
                self.buffer_renderer.device(),
                self.buffer_renderer.queue(),
                &self.scene,
                &self.buffer_renderer.target_texture_view(),
                &::vello::RenderParams {
                    base_color: ::vello::peniko::Color::TRANSPARENT,
                    width: size.width,
                    height: size.height,
                    antialiasing_method: ::vello::AaConfig::Area,
                },
            )
            .expect("Vello headless render to texture succeeds on valid target");
        self.dynamic_textures.evict_stale(&mut vello_renderer);
        drop(vello_renderer);

        self.buffer_renderer.copy_texture_to_buffer(cpu_buffer);
        self.scene.reset();
    }
}
