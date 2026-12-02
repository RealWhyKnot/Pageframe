use std::sync::Mutex;

use peniko::{ImageAlphaType, ImageData, ImageFormat};
use rustc_hash::FxHashMap;
use vello::Renderer as VelloRenderer;
use wgpu::{
    Extent3d, Origin3d, TexelCopyBufferLayout, TexelCopyTextureInfo, Texture, TextureAspect,
    TextureDescriptor, TextureDimension, TextureFormat, TextureUsages,
};
use wgpu_context::DeviceHandle;

use crate::shared::lock;

const MIN_DYNAMIC_DIM: u32 = 128;
const EVICT_AFTER_FRAMES: u64 = 3;

pub(crate) struct GpuTexture {
    pub(crate) texture: Texture,
    pub(crate) handle: ImageData,
}

pub(crate) struct Slot<T> {
    pub(crate) resource: T,
    pub(crate) last_blob_id: u64,
    pub(crate) last_used_frame: u64,
    pub(crate) used_this_frame: bool,
    pub(crate) dirty: bool,
}

pub(crate) enum ResolveResult {
    Hit(usize),
    Reuse(usize),
    Create,
}

pub(crate) struct PoolBookkeeping<T> {
    frame_counter: u64,
    slots: FxHashMap<(u32, u32), Vec<Slot<T>>>,
}

impl<T> Default for PoolBookkeeping<T> {
    fn default() -> Self {
        Self {
            frame_counter: 0,
            slots: FxHashMap::default(),
        }
    }
}

impl<T> PoolBookkeeping<T> {
    pub(crate) fn begin_frame(&mut self) {
        self.frame_counter = self.frame_counter.wrapping_add(1);
        for slot in self.slots.values_mut().flatten() {
            slot.used_this_frame = false;
        }
    }

    pub(crate) fn classify(&mut self, width: u32, height: u32, blob_id: u64) -> ResolveResult {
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

    pub(crate) fn insert_new(&mut self, width: u32, height: u32, blob_id: u64, resource: T) -> &T {
        let bucket = self.slots.entry((width, height)).or_default();
        bucket.push(Slot {
            resource,
            last_blob_id: blob_id,
            last_used_frame: self.frame_counter,
            used_this_frame: true,
            dirty: false,
        });
        &bucket.last().expect("just pushed").resource
    }

    pub(crate) fn slot(&self, width: u32, height: u32, index: usize) -> &T {
        &self.slots[&(width, height)][index].resource
    }

    pub(crate) fn drain_dirty(&mut self, mut mark: impl FnMut(&T)) {
        for slot in self.slots.values_mut().flatten() {
            if slot.dirty {
                mark(&slot.resource);
                slot.dirty = false;
            }
        }
    }

    pub(crate) fn evict_stale(&mut self, mut unregister: impl FnMut(T)) {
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

    pub(crate) fn clear(&mut self, mut unregister: impl FnMut(T)) {
        for (_, bucket) in self.slots.drain() {
            for slot in bucket {
                unregister(slot.resource);
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct DynamicTexturePool {
    inner: PoolBookkeeping<GpuTexture>,
}

impl DynamicTexturePool {
    pub(crate) fn is_eligible(image: &ImageData, max_dim: u32) -> bool {
        if image.format != ImageFormat::Rgba8 || image.alpha_type != ImageAlphaType::Alpha {
            return false;
        }
        if image.width < MIN_DYNAMIC_DIM
            || image.height < MIN_DYNAMIC_DIM
            || image.width > max_dim
            || image.height > max_dim
        {
            return false;
        }
        let expected_len = (image.width as usize)
            .saturating_mul(image.height as usize)
            .saturating_mul(4);
        !image.data.is_empty() && image.data.data().len() == expected_len
    }

    pub(crate) fn begin_frame(&mut self) {
        self.inner.begin_frame();
    }

    pub(crate) fn resolve_or_upload(
        &mut self,
        renderer: &Mutex<VelloRenderer>,
        device_handle: &DeviceHandle,
        image: &ImageData,
    ) -> &ImageData {
        let width = image.width;
        let height = image.height;
        let blob_id = image.data.id();
        let bytes = image.data.data();

        match self.inner.classify(width, height, blob_id) {
            ResolveResult::Hit(index) => &self.inner.slot(width, height, index).handle,
            ResolveResult::Reuse(index) => {
                let slot = self.inner.slot(width, height, index);
                write_texture(device_handle, &slot.texture, width, height, bytes);
                &slot.handle
            }
            ResolveResult::Create => {
                let texture = device_handle.device.create_texture(&TextureDescriptor {
                    label: Some("anyrender_vello dynamic texture"),
                    size: Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format: TextureFormat::Rgba8Unorm,
                    usage: TextureUsages::COPY_SRC | TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                write_texture(device_handle, &texture, width, height, bytes);
                let handle = lock(renderer).register_texture(texture.clone());
                &self
                    .inner
                    .insert_new(width, height, blob_id, GpuTexture { texture, handle })
                    .handle
            }
        }
    }

    pub(crate) fn mark_dirty(&mut self, renderer: &mut VelloRenderer) {
        self.inner
            .drain_dirty(|entry| renderer.mark_override_image_dirty(&entry.handle));
    }

    pub(crate) fn evict_stale(&mut self, renderer: &mut VelloRenderer) {
        self.inner
            .evict_stale(|entry| renderer.unregister_texture(entry.handle));
    }

    pub(crate) fn clear(&mut self, renderer: &mut VelloRenderer) {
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
                (*pool.insert_new(width, height, blob_id, id), "create")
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
        assert!(dirty.is_empty());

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
        assert!(dirty.is_empty());

        pool.begin_frame();
        assert_eq!(
            resolve_test(&mut pool, &mut next_id, 256, 256, 20),
            (2, "hit")
        );
        let mut evicted = Vec::new();
        pool.evict_stale(|id| evicted.push(id));
        assert!(evicted.is_empty());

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
            ..valid.clone()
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
        assert!(!DynamicTexturePool::is_eligible(&bgra, 8192));

        let short = ImageData {
            data: Blob::new(Arc::new(vec![0u8; 128 * 128 * 4 - 1])),
            ..valid
        };
        assert!(!DynamicTexturePool::is_eligible(&short, 8192));
    }
}
