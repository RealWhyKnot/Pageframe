// Copyright (c) DioxusLabs and the anyrender contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use std::sync::Mutex;

use ::vello::Renderer as VelloRenderer;
use peniko::{ImageAlphaType, ImageData, ImageFormat};
use rustc_hash::FxHashMap;
use wgpu::{
    CommandEncoderDescriptor, Extent3d, Origin3d, TexelCopyBufferLayout, TexelCopyTextureInfo,
    Texture, TextureAspect, TextureDescriptor, TextureDimension, TextureFormat, TextureUsages,
    TextureView, TextureViewDescriptor,
};

use super::bgra_blit::{BgraBlitter, BgraStaging, create_bgra_staging};
use super::nv12_blit::{Nv12Blitter, Nv12Staging, write_nv12_planes};
use super::shared::lock;
use crate::wgpu_context::DeviceHandle;
use crate::{Nv12ColorSpace, Nv12Image, nv12_expected_len};

pub(super) const MIN_DYNAMIC_DIM: u32 = 128;
const EVICT_AFTER_FRAMES: u64 = 3;
const STAGING_EVICT_AFTER_FRAMES: u64 = 8;

struct PendingBlit {
    width: u32,
    height: u32,
    index: usize,
    staging: BgraStaging,
}

struct PendingNv12Blit {
    width: u32,
    height: u32,
    index: usize,
    color_space: Nv12ColorSpace,
    staging: Nv12Staging,
}

struct PooledStaging<Resource> {
    resource: Resource,
    last_used_frame: u64,
}

struct StagingPool<Resource> {
    buckets: FxHashMap<(u32, u32), Vec<PooledStaging<Resource>>>,
}

impl<Resource> Default for StagingPool<Resource> {
    fn default() -> Self {
        Self {
            buckets: FxHashMap::default(),
        }
    }
}

impl<Resource> StagingPool<Resource> {
    fn take(&mut self, width: u32, height: u32) -> Option<Resource> {
        let bucket = self.buckets.get_mut(&(width, height))?;
        let entry = bucket.pop()?;
        if bucket.is_empty() {
            self.buckets.remove(&(width, height));
        }
        Some(entry.resource)
    }

    fn release(&mut self, width: u32, height: u32, resource: Resource, frame: u64) {
        self.buckets
            .entry((width, height))
            .or_default()
            .push(PooledStaging {
                resource,
                last_used_frame: frame,
            });
    }

    fn evict_stale(&mut self, current_frame: u64) {
        self.buckets.retain(|_, bucket| {
            bucket.retain(|entry| {
                current_frame.saturating_sub(entry.last_used_frame) <= STAGING_EVICT_AFTER_FRAMES
            });
            !bucket.is_empty()
        });
    }

    fn clear(&mut self) {
        self.buckets.clear();
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.buckets.is_empty()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.buckets.values().map(Vec::len).sum()
    }
}

pub(super) struct GpuTexture {
    pub(super) texture: Texture,
    target_view: Option<TextureView>,
    pub(super) handle: ImageData,
}

pub(super) struct Slot<Resource> {
    pub(super) resource: Resource,
    pub(super) last_blob_id: u64,
    pub(super) last_used_frame: u64,
    pub(super) used_this_frame: bool,
    pub(super) dirty: bool,
}

pub(super) enum ResolveResult {
    Hit(usize),
    Reuse(usize),
    Create,
}

pub(super) struct PoolBookkeeping<Resource> {
    frame_counter: u64,
    slots: FxHashMap<(u32, u32), Vec<Slot<Resource>>>,
}

impl<Resource> Default for PoolBookkeeping<Resource> {
    fn default() -> Self {
        Self {
            frame_counter: 0,
            slots: FxHashMap::default(),
        }
    }
}

impl<Resource> PoolBookkeeping<Resource> {
    pub(super) const fn frame_counter(&self) -> u64 {
        self.frame_counter
    }

    pub(super) fn begin_frame(&mut self) {
        self.frame_counter = self.frame_counter.wrapping_add(1);
        for slot in self.slots.values_mut().flatten() {
            slot.used_this_frame = false;
        }
    }

    pub(super) fn classify(&mut self, width: u32, height: u32, blob_id: u64) -> ResolveResult {
        if let Some(bucket) = self.slots.get_mut(&(width, height)) {
            if let Some(index) = bucket.iter().position(|slot| slot.last_blob_id == blob_id) {
                let slot = &mut bucket[index];
                slot.used_this_frame = true;
                slot.last_used_frame = self.frame_counter;
                return ResolveResult::Hit(index);
            }
            if let Some(index) = bucket.iter().position(|slot| !slot.used_this_frame) {
                let slot = &mut bucket[index];
                slot.last_blob_id = blob_id;
                slot.used_this_frame = true;
                slot.last_used_frame = self.frame_counter;
                slot.dirty = true;
                return ResolveResult::Reuse(index);
            }
        }
        ResolveResult::Create
    }

    pub(super) fn insert_new(
        &mut self,
        width: u32,
        height: u32,
        blob_id: u64,
        resource: Resource,
    ) -> usize {
        let bucket = self.slots.entry((width, height)).or_default();
        let index = bucket.len();
        bucket.push(Slot {
            resource,
            last_blob_id: blob_id,
            last_used_frame: self.frame_counter,
            used_this_frame: true,
            dirty: false,
        });
        index
    }

    pub(super) fn slot(&self, width: u32, height: u32, index: usize) -> &Resource {
        &self.slots[&(width, height)][index].resource
    }

    pub(super) fn slot_mut(&mut self, width: u32, height: u32, index: usize) -> &mut Resource {
        &mut self
            .slots
            .get_mut(&(width, height))
            .expect("classified slot bucket exists in pool")[index]
            .resource
    }

    pub(super) fn drain_dirty(&mut self, mut mark: impl FnMut(&Resource)) {
        for slot in self.slots.values_mut().flatten() {
            if slot.dirty {
                mark(&slot.resource);
                slot.dirty = false;
            }
        }
    }

    pub(super) fn evict_stale(&mut self, mut unregister: impl FnMut(Resource)) {
        let frame_counter = self.frame_counter;
        for bucket in self.slots.values_mut() {
            let mut index = 0;
            while index < bucket.len() {
                if frame_counter.saturating_sub(bucket[index].last_used_frame) > EVICT_AFTER_FRAMES
                {
                    let removed = bucket.swap_remove(index);
                    unregister(removed.resource);
                } else {
                    index += 1;
                }
            }
        }
        self.slots.retain(|_, bucket| !bucket.is_empty());
    }

    pub(super) fn clear(&mut self, mut unregister: impl FnMut(Resource)) {
        for (_, bucket) in self.slots.drain() {
            for slot in bucket {
                unregister(slot.resource);
            }
        }
    }
}

#[derive(Default)]
pub(super) struct DynamicTexturePool {
    inner: PoolBookkeeping<GpuTexture>,
    blitter: Option<BgraBlitter>,
    staging_pool: StagingPool<BgraStaging>,
    pending_blits: Vec<PendingBlit>,
    nv12_blitter: Option<Nv12Blitter>,
    nv12_staging_pool: StagingPool<Nv12Staging>,
    pending_nv12_blits: Vec<PendingNv12Blit>,
}

impl DynamicTexturePool {
    pub(super) fn is_nv12_eligible(image: &Nv12Image, max_dim: u32) -> bool {
        if image.width < MIN_DYNAMIC_DIM
            || image.height < MIN_DYNAMIC_DIM
            || image.width > max_dim
            || image.height > max_dim
        {
            return false;
        }
        let Some(expected) = nv12_expected_len(image.width, image.height) else {
            return false;
        };
        image.data.data().len() == expected
    }

    pub(super) fn is_eligible(image: &ImageData, max_dim: u32) -> bool {
        if !matches!(image.format, ImageFormat::Rgba8 | ImageFormat::Bgra8)
            || image.alpha_type != ImageAlphaType::Alpha
        {
            return false;
        }
        if image.width < MIN_DYNAMIC_DIM
            || image.height < MIN_DYNAMIC_DIM
            || image.width > max_dim
            || image.height > max_dim
        {
            return false;
        }
        let expected_len = usize::try_from(image.width)
            .unwrap_or(0)
            .saturating_mul(usize::try_from(image.height).unwrap_or(0))
            .saturating_mul(4);
        !image.data.is_empty() && image.data.data().len() == expected_len
    }

    pub(super) fn begin_frame(&mut self) {
        self.pending_blits.clear();
        self.pending_nv12_blits.clear();
        self.inner.begin_frame();
    }

    fn resolve_target_slot(
        &mut self,
        renderer: &Mutex<VelloRenderer>,
        device_handle: &DeviceHandle,
        width: u32,
        height: u32,
        blob_id: u64,
    ) -> (usize, bool) {
        match self.inner.classify(width, height, blob_id) {
            ResolveResult::Hit(index) => (index, true),
            ResolveResult::Reuse(index) => (index, false),
            ResolveResult::Create => {
                let texture = device_handle.device.create_texture(&TextureDescriptor {
                    label: Some("pageframe-render dynamic texture"),
                    size: Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format: TextureFormat::Rgba8Unorm,
                    usage: TextureUsages::COPY_SRC
                        | TextureUsages::COPY_DST
                        | TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                });
                let handle = lock(renderer).register_texture(texture.clone());
                let index = self.inner.insert_new(
                    width,
                    height,
                    blob_id,
                    GpuTexture {
                        texture,
                        target_view: None,
                        handle,
                    },
                );
                (index, false)
            }
        }
    }

    pub(super) fn resolve_or_upload_nv12(
        &mut self,
        renderer: &Mutex<VelloRenderer>,
        device_handle: &DeviceHandle,
        image: &Nv12Image,
    ) -> &ImageData {
        let width = image.width;
        let height = image.height;
        let blob_id = image.data.id();
        let (index, hit) =
            self.resolve_target_slot(renderer, device_handle, width, height, blob_id);
        if hit {
            return &self.inner.slot(width, height, index).handle;
        }
        let blitter = self
            .nv12_blitter
            .get_or_insert_with(|| Nv12Blitter::new(&device_handle.device));
        let staging = self
            .nv12_staging_pool
            .take(width, height)
            .unwrap_or_else(|| blitter.create_staging(&device_handle.device, width, height));
        let slot = self.inner.slot_mut(width, height, index);
        slot.target_view
            .get_or_insert_with(|| slot.texture.create_view(&TextureViewDescriptor::default()));
        write_nv12_planes(device_handle, &staging, width, height, image.data.data());
        self.pending_nv12_blits.push(PendingNv12Blit {
            width,
            height,
            index,
            color_space: image.color_space,
            staging,
        });
        &slot.handle
    }

    pub(super) fn resolve_or_upload(
        &mut self,
        renderer: &Mutex<VelloRenderer>,
        device_handle: &DeviceHandle,
        image: &ImageData,
    ) -> &ImageData {
        let width = image.width;
        let height = image.height;
        let blob_id = image.data.id();
        let bytes = image.data.data();

        let (index, hit) =
            self.resolve_target_slot(renderer, device_handle, width, height, blob_id);
        if hit {
            return &self.inner.slot(width, height, index).handle;
        }

        match image.format {
            ImageFormat::Rgba8 => {
                let slot = self.inner.slot(width, height, index);
                write_texture(device_handle, &slot.texture, width, height, bytes);
                &slot.handle
            }
            ImageFormat::Bgra8 => {
                let blitter = self
                    .blitter
                    .get_or_insert_with(|| BgraBlitter::new(&device_handle.device));
                let staging = self.staging_pool.take(width, height).unwrap_or_else(|| {
                    create_bgra_staging(
                        &device_handle.device,
                        &blitter.bind_group_layout,
                        width,
                        height,
                    )
                });
                let slot = self.inner.slot_mut(width, height, index);
                slot.target_view.get_or_insert_with(|| {
                    slot.texture.create_view(&TextureViewDescriptor::default())
                });
                write_texture(device_handle, &staging.texture, width, height, bytes);
                self.pending_blits.push(PendingBlit {
                    width,
                    height,
                    index,
                    staging,
                });
                &slot.handle
            }
            _ => unreachable!("is_eligible filters to Rgba8 and Bgra8"),
        }
    }

    pub(super) fn flush(&mut self, device_handle: &DeviceHandle) {
        if self.pending_blits.is_empty() && self.pending_nv12_blits.is_empty() {
            return;
        }
        let current_frame = self.inner.frame_counter();
        let mut encoder = device_handle
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("pageframe-render dynamic texture blit"),
            });
        let mut has_work = false;
        if let Some(blitter) = &self.blitter {
            for blit in self.pending_blits.drain(..) {
                let slot = self.inner.slot(blit.width, blit.height, blit.index);
                if let Some(target_view) = &slot.target_view {
                    blitter.blit(&mut encoder, &blit.staging.bind_group, target_view);
                    has_work = true;
                }
                self.staging_pool
                    .release(blit.width, blit.height, blit.staging, current_frame);
            }
        } else {
            self.pending_blits.clear();
        }
        if let Some(nv12_blitter) = &self.nv12_blitter {
            for blit in self.pending_nv12_blits.drain(..) {
                let slot = self.inner.slot(blit.width, blit.height, blit.index);
                if let Some(target_view) = &slot.target_view {
                    nv12_blitter.blit(
                        &mut encoder,
                        &blit.staging.bind_group,
                        target_view,
                        blit.color_space,
                    );
                    has_work = true;
                }
                self.nv12_staging_pool.release(
                    blit.width,
                    blit.height,
                    blit.staging,
                    current_frame,
                );
            }
        } else {
            self.pending_nv12_blits.clear();
        }
        if has_work {
            device_handle.queue.submit([encoder.finish()]);
        }
    }

    pub(super) fn mark_dirty(&mut self, renderer: &mut VelloRenderer) {
        self.inner
            .drain_dirty(|entry| renderer.mark_override_image_dirty(&entry.handle));
    }

    pub(super) fn evict_stale(&mut self, renderer: &mut VelloRenderer) {
        self.inner
            .evict_stale(|entry| renderer.unregister_texture(entry.handle));
        self.staging_pool.evict_stale(self.inner.frame_counter());
        self.nv12_staging_pool
            .evict_stale(self.inner.frame_counter());
    }

    pub(super) fn clear(&mut self, renderer: &mut VelloRenderer) {
        self.pending_blits.clear();
        self.pending_nv12_blits.clear();
        self.staging_pool.clear();
        self.nv12_staging_pool.clear();
        self.blitter = None;
        self.nv12_blitter = None;
        self.inner
            .clear(|entry| renderer.unregister_texture(entry.handle));
    }
}

fn write_texture(
    device_handle: &DeviceHandle,
    texture: &Texture,
    width: u32,
    height: u32,
    bytes: &[u8],
) {
    device_handle.queue.write_texture(
        TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: Origin3d::ZERO,
            aspect: TextureAspect::All,
        },
        bytes,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use peniko::Blob;
    use std::sync::Arc;

    fn resolve_test(
        pool: &mut PoolBookkeeping<u32>,
        next_id: &mut u32,
        width: u32,
        height: u32,
        blob_id: u64,
    ) -> (u32, &'static str) {
        match pool.classify(width, height, blob_id) {
            ResolveResult::Hit(idx) => (*pool.slot(width, height, idx), "hit"),
            ResolveResult::Reuse(idx) => (*pool.slot(width, height, idx), "reuse"),
            ResolveResult::Create => {
                let id = *next_id;
                *next_id += 1;
                let idx = pool.insert_new(width, height, blob_id, id);
                (*pool.slot(width, height, idx), "create")
            }
        }
    }

    #[test]
    fn slot_hit_reuse_multi_slot_and_eviction() {
        let mut pool = PoolBookkeeping::default();
        let mut next_id = 1;

        pool.begin_frame();
        assert_eq!(
            resolve_test(&mut pool, &mut next_id, 256, 256, 10),
            (1, "create")
        );
        assert_eq!(
            resolve_test(&mut pool, &mut next_id, 256, 256, 10),
            (1, "hit")
        );
        assert_eq!(
            resolve_test(&mut pool, &mut next_id, 256, 256, 20),
            (2, "create")
        );

        let mut dirty = Vec::new();
        pool.drain_dirty(|id| dirty.push(*id));
        assert_eq!(dirty, Vec::<u32>::new());

        pool.begin_frame();
        assert_eq!(
            resolve_test(&mut pool, &mut next_id, 256, 256, 20),
            (2, "hit")
        );
        assert_eq!(
            resolve_test(&mut pool, &mut next_id, 256, 256, 30),
            (1, "reuse")
        );

        pool.drain_dirty(|id| dirty.push(*id));
        assert_eq!(dirty, vec![1]);
        dirty.clear();
        pool.drain_dirty(|id| dirty.push(*id));
        assert_eq!(dirty, Vec::<u32>::new());

        pool.begin_frame();
        assert_eq!(
            resolve_test(&mut pool, &mut next_id, 256, 256, 20),
            (2, "hit")
        );
        let mut evicted = Vec::new();
        pool.evict_stale(|id| evicted.push(id));
        assert_eq!(evicted, Vec::<u32>::new());

        for _ in 0..3 {
            pool.begin_frame();
            assert_eq!(
                resolve_test(&mut pool, &mut next_id, 256, 256, 20),
                (2, "hit")
            );
            pool.evict_stale(|id| evicted.push(id));
        }
        assert_eq!(evicted, vec![1]);
        assert_eq!(pool.slots.get(&(256, 256)).map(Vec::len), Some(1));

        for _ in 0..4 {
            pool.begin_frame();
            pool.evict_stale(|id| evicted.push(id));
        }
        assert_eq!(evicted, vec![1, 2]);
        assert!(!pool.slots.contains_key(&(256, 256)));
    }

    #[test]
    fn eligibility_checks_format_alpha_dimensions_and_len() {
        let valid = ImageData {
            data: Blob::new(Arc::new(vec![0u8; 128 * 128 * 4])),
            format: ImageFormat::Rgba8,
            alpha_type: ImageAlphaType::Alpha,
            width: 128,
            height: 128,
        };
        assert!(DynamicTexturePool::is_eligible(&valid, 8192));
        assert!(!DynamicTexturePool::is_eligible(&valid, 64));

        let small = ImageData {
            data: Blob::new(Arc::new(vec![0u8; 127 * 128 * 4])),
            width: 127,
            ..valid
        };
        assert!(!DynamicTexturePool::is_eligible(&small, 8192));

        let premul = ImageData {
            alpha_type: ImageAlphaType::AlphaPremultiplied,
            ..valid.clone()
        };
        assert!(!DynamicTexturePool::is_eligible(&premul, 8192));

        let bgra = ImageData {
            format: ImageFormat::Bgra8,
            ..valid.clone()
        };
        assert!(DynamicTexturePool::is_eligible(&bgra, 8192));
        assert!(!DynamicTexturePool::is_eligible(
            &ImageData {
                alpha_type: ImageAlphaType::AlphaPremultiplied,
                ..bgra.clone()
            },
            8192
        ));
        assert!(!DynamicTexturePool::is_eligible(
            &ImageData {
                data: Blob::new(Arc::new(vec![0u8; 127 * 128 * 4])),
                width: 127,
                ..bgra
            },
            8192
        ));

        let short = ImageData {
            data: Blob::new(Arc::new(vec![0u8; 128 * 128 * 4 - 1])),
            ..valid
        };
        assert!(!DynamicTexturePool::is_eligible(&short, 8192));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn test_gpu_device() -> DeviceHandle {
        use super::super::backends::{BackendChoice, create_instance};

        let choice = BackendChoice::from_env();
        let primary = pollster::block_on(DeviceHandle::new_from_compatible_surface(
            create_instance(choice.primary),
            None,
            None,
            None,
        ));
        match (primary, choice.fallback) {
            (Ok(handle), _) => handle,
            (Err(_), Some(fallback)) => {
                pollster::block_on(DeviceHandle::new_from_compatible_surface(
                    create_instance(fallback),
                    None,
                    None,
                    None,
                ))
                .expect("compatible GPU device")
            }
            (Err(err), None) => panic!("no compatible GPU device: {err:?}"),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn readback_128_texture(device_handle: &DeviceHandle, texture: &Texture) -> Vec<u8> {
        use wgpu::{BufferDescriptor, BufferUsages, MapMode, PollType, TexelCopyBufferInfo};

        let size = Extent3d {
            width: 128,
            height: 128,
            depth_or_array_layers: 1,
        };
        let buffer = device_handle.device.create_buffer(&BufferDescriptor {
            label: None,
            size: 128 * 128 * 4,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device_handle
            .device
            .create_command_encoder(&CommandEncoderDescriptor::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &buffer,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(128 * 4),
                    rows_per_image: Some(128),
                },
            },
            size,
        );
        device_handle.queue.submit([encoder.finish()]);
        buffer.slice(..).map_async(MapMode::Read, |_| {});
        device_handle
            .device
            .poll(PollType::wait_indefinitely())
            .expect("poll readback");
        buffer
            .slice(..)
            .get_mapped_range()
            .expect("mapped readback")
            .to_vec()
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore = "needs a GPU adapter"]
    fn bgra_upload_blits_to_opaque_rgba_override_texture() {
        use ::vello::RendererOptions;
        use std::num::NonZeroUsize;

        let device_handle = test_gpu_device();
        let renderer = Mutex::new(
            VelloRenderer::new(
                &device_handle.device,
                RendererOptions {
                    use_cpu: false,
                    num_init_threads: NonZeroUsize::new(1),
                    antialiasing_support: ::vello::AaSupport::area_only(),
                    pipeline_cache: None,
                },
            )
            .expect("vello renderer"),
        );

        let mut pool = DynamicTexturePool::default();

        let first_bytes: Vec<u8> = (0..128 * 128)
            .flat_map(|idx| {
                let blue = u8::try_from((idx * 3) % 256).unwrap_or(0);
                let green = u8::try_from((idx * 5) % 256).unwrap_or(0);
                let red = u8::try_from((idx * 7) % 256).unwrap_or(0);
                [blue, green, red, 0]
            })
            .collect();
        let first_image = ImageData {
            data: Blob::new(Arc::new(first_bytes)),
            format: ImageFormat::Bgra8,
            alpha_type: ImageAlphaType::Alpha,
            width: 128,
            height: 128,
        };

        pool.begin_frame();
        let first_handle = pool
            .resolve_or_upload(&renderer, &device_handle, &first_image)
            .clone();
        pool.mark_dirty(&mut lock(&renderer));
        pool.flush(&device_handle);

        let actual = readback_128_texture(&device_handle, &pool.inner.slot(128, 128, 0).texture);
        for (idx, px) in actual.as_chunks::<4>().0.iter().enumerate() {
            let expected = [
                u8::try_from((idx * 7) % 256).unwrap_or(0),
                u8::try_from((idx * 5) % 256).unwrap_or(0),
                u8::try_from((idx * 3) % 256).unwrap_or(0),
                255,
            ];
            assert_eq!(px, &expected, "pixel {idx} mismatch on create");
        }

        let second_bytes: Vec<u8> = (0..128 * 128).flat_map(|_| [10u8, 20, 200, 0]).collect();
        let second_image = ImageData {
            data: Blob::new(Arc::new(second_bytes)),
            format: ImageFormat::Bgra8,
            alpha_type: ImageAlphaType::Alpha,
            width: 128,
            height: 128,
        };

        pool.begin_frame();
        let second_handle = pool
            .resolve_or_upload(&renderer, &device_handle, &second_image)
            .clone();
        assert_eq!(first_handle.data.id(), second_handle.data.id());
        pool.mark_dirty(&mut lock(&renderer));
        pool.flush(&device_handle);

        let actual_reused =
            readback_128_texture(&device_handle, &pool.inner.slot(128, 128, 0).texture);
        for (idx, px) in actual_reused.as_chunks::<4>().0.iter().enumerate() {
            assert_eq!(px, &[200, 20, 10, 255], "pixel {idx} mismatch on reuse");
        }

        pool.clear(&mut lock(&renderer));
        assert!(pool.blitter.is_none());
        assert!(pool.pending_blits.is_empty());
        assert!(pool.staging_pool.is_empty());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore = "needs a GPU adapter"]
    fn nv12_upload_blits_to_rgba_override_texture() {
        use ::vello::RendererOptions;
        use peniko::ImageSampler;
        use std::num::NonZeroUsize;

        let device_handle = test_gpu_device();
        let renderer = Mutex::new(
            VelloRenderer::new(
                &device_handle.device,
                RendererOptions {
                    use_cpu: false,
                    num_init_threads: NonZeroUsize::new(1),
                    antialiasing_support: ::vello::AaSupport::area_only(),
                    pipeline_cache: None,
                },
            )
            .expect("vello renderer"),
        );

        let mut pool = DynamicTexturePool::default();
        let cases = [
            (Nv12ColorSpace::Bt709Limited, 16_u8, 128_u8, 128_u8),
            (Nv12ColorSpace::Bt709Limited, 235_u8, 128_u8, 128_u8),
            (Nv12ColorSpace::Bt709Limited, 63_u8, 102_u8, 240_u8),
            (Nv12ColorSpace::Bt709Full, 180_u8, 90_u8, 210_u8),
            (Nv12ColorSpace::Bt601Limited, 145_u8, 54_u8, 34_u8),
            (Nv12ColorSpace::Bt601Full, 128_u8, 128_u8, 128_u8),
        ];

        let mut first_id = None;
        for (color_space, luma, chroma_u, chroma_v) in cases {
            let mut nv12 = vec![luma; 128 * 128];
            for _ in 0..(128 * 128 / 4) {
                nv12.push(chroma_u);
                nv12.push(chroma_v);
            }
            let expected = crate::nv12_to_rgba(&nv12, 128, 128, color_space);
            let image = Nv12Image {
                data: Blob::new(Arc::new(nv12)),
                width: 128,
                height: 128,
                color_space,
                sampler: ImageSampler::default(),
            };
            pool.begin_frame();
            let handle = pool
                .resolve_or_upload_nv12(&renderer, &device_handle, &image)
                .clone();
            if let Some(prev_id) = first_id {
                assert_eq!(prev_id, handle.data.id());
            } else {
                first_id = Some(handle.data.id());
            }
            pool.mark_dirty(&mut lock(&renderer));
            pool.flush(&device_handle);

            let actual =
                readback_128_texture(&device_handle, &pool.inner.slot(128, 128, 0).texture);
            for (idx, (got, want)) in actual
                .as_chunks::<4>()
                .0
                .iter()
                .zip(expected.as_chunks::<4>().0.iter())
                .enumerate()
            {
                assert!(
                    got[0].abs_diff(want[0]) <= 2
                        && got[1].abs_diff(want[1]) <= 2
                        && got[2].abs_diff(want[2]) <= 2
                        && got[3] == 255,
                    "color_space={color_space:?} pixel={idx} got={got:?} want={want:?}"
                );
            }
        }

        pool.clear(&mut lock(&renderer));
        assert!(pool.nv12_blitter.is_none());
        assert!(pool.pending_nv12_blits.is_empty());
        assert!(pool.nv12_staging_pool.is_empty());
    }

    #[test]
    fn staging_pool_reuses_concurrent_borrows_and_evicts_after_idle_frames() {
        let mut pool: StagingPool<u32> = StagingPool::default();
        assert_eq!(pool.take(1920, 1080), None);

        pool.release(1920, 1080, 1, 1);
        pool.release(1920, 1080, 2, 1);
        assert_eq!(pool.len(), 2);

        let borrowed = pool.take(1920, 1080).expect("reuse pooled staging");
        assert_eq!(borrowed, 2);
        pool.release(1920, 1080, borrowed, 2);
        pool.evict_stale(2 + STAGING_EVICT_AFTER_FRAMES - 1);
        assert_eq!(pool.len(), 2);

        pool.evict_stale(2 + STAGING_EVICT_AFTER_FRAMES);
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.take(1920, 1080), Some(2));
        assert!(pool.is_empty());

        pool.release(1920, 1080, 2, 3);
        pool.evict_stale(3 + STAGING_EVICT_AFTER_FRAMES);
        assert_eq!(pool.len(), 1);
        pool.evict_stale(4 + STAGING_EVICT_AFTER_FRAMES);
        assert!(pool.is_empty());

        pool.release(640, 480, 9, 5);
        assert_eq!(pool.len(), 1);
        pool.clear();
        assert!(pool.is_empty());
    }
}
