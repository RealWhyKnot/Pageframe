// Copyright (c) DioxusLabs and the anyrender contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use ::vello_cpu::Resources;
use peniko::WeakBlob;
use std::collections::HashMap;
use vello_common::paint::{ImageId, ImageSource};

use super::image_convert::convert_image;

#[derive(Clone, Copy, Debug)]
pub struct ImageCacheConfig {
    pub max_age: u64,
    pub max_bytes: usize,
    pub prune_interval: u64,
}

impl Default for ImageCacheConfig {
    fn default() -> Self {
        Self {
            max_age: 64,
            max_bytes: 64 * 1024 * 1024,
            prune_interval: 8,
        }
    }
}

struct Entry {
    image_id: ImageId,
    may_have_transparency: bool,
    bytes: usize,
    last_used: u64,
    source: WeakBlob<u8>,
}

#[derive(Default)]
pub(super) struct ImageCache {
    entries: HashMap<u64, Entry>,
    serial: u64,
    total_bytes: usize,
    config: ImageCacheConfig,
}

impl ImageCache {
    pub(super) fn new(config: ImageCacheConfig) -> Self {
        Self {
            config,
            ..Self::default()
        }
    }

    pub(super) fn get_or_register(
        &mut self,
        resources: &mut Resources,
        image: &peniko::ImageData,
    ) -> ImageSource {
        let serial = self.serial;
        let total_bytes = &mut self.total_bytes;
        let entry = self.entries.entry(image.data.id()).or_insert_with(|| {
            let pixmap = convert_image(image);
            let may_have_transparency = pixmap.may_have_transparency();
            let bytes = pixmap.data().len() * 4;
            *total_bytes += bytes;
            Entry {
                image_id: resources.register_image(pixmap),
                may_have_transparency,
                bytes,
                last_used: serial,
                source: image.data.downgrade(),
            }
        });
        entry.last_used = serial;
        ImageSource::opaque_id_with_transparency_hint(entry.image_id, entry.may_have_transparency)
    }

    pub(super) fn maintain(&mut self, resources: &mut Resources) {
        self.serial += 1;
        let over_budget = self.total_bytes > self.config.max_bytes;
        if !over_budget && !self.serial.is_multiple_of(self.config.prune_interval) {
            return;
        }

        let serial = self.serial;
        let max_age = self.config.max_age;
        let total_bytes = &mut self.total_bytes;
        self.entries.retain(|_, entry| {
            let keep = entry.source.upgrade().is_some() && serial - entry.last_used <= max_age;
            if !keep {
                *total_bytes -= entry.bytes;
                resources.destroy_image(entry.image_id);
            }
            keep
        });

        while self.total_bytes > self.config.max_bytes {
            let key = self
                .entries
                .iter()
                .filter(|(_, entry)| entry.last_used + 1 != serial)
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| *key);
            let Some(key) = key else { break };
            if let Some(entry) = self.entries.remove(&key) {
                self.total_bytes -= entry.bytes;
                resources.destroy_image(entry.image_id);
            }
        }
    }

    pub(super) fn clear(&mut self, resources: &mut Resources) {
        for (_, entry) in self.entries.drain() {
            resources.destroy_image(entry.image_id);
        }
        self.total_bytes = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peniko::{Blob, ImageAlphaType, ImageData, ImageFormat};
    use std::sync::Arc;

    fn image(pixels: &[[u8; 4]]) -> ImageData {
        ImageData {
            data: Blob::new(Arc::new(pixels.concat())),
            format: ImageFormat::Rgba8,
            alpha_type: ImageAlphaType::Alpha,
            width: u32::try_from(pixels.len()).expect("test pixel slice length fits in u32"),
            height: 1,
        }
    }

    #[test]
    fn cache_hit_reuses_registered_image() {
        let mut cache = ImageCache::new(ImageCacheConfig::default());
        let mut resources = Resources::new();
        let img = image(&[[0, 0, 0, 255]]);
        let first = cache.get_or_register(&mut resources, &img);
        let second = cache.get_or_register(&mut resources, &img);
        let ImageSource::OpaqueId { id: id_first, .. } = first else {
            panic!("expected OpaqueId");
        };
        let ImageSource::OpaqueId { id: id_second, .. } = second else {
            panic!("expected OpaqueId");
        };
        assert_eq!(id_first, id_second);
        assert_eq!(cache.entries.len(), 1);
    }

    #[test]
    fn dead_blob_is_evicted() {
        let mut cache = ImageCache::new(ImageCacheConfig {
            prune_interval: 1,
            ..Default::default()
        });
        let mut resources = Resources::new();
        let img = image(&[[0, 0, 0, 255]]);
        let ImageSource::OpaqueId { id, .. } = cache.get_or_register(&mut resources, &img) else {
            panic!("expected OpaqueId");
        };
        drop(img);
        cache.maintain(&mut resources);
        assert!(cache.entries.is_empty());
        assert_eq!(cache.total_bytes, 0);
        assert!(resources.resolve_image(id).is_none());
    }

    #[test]
    fn old_entries_age_out() {
        let mut cache = ImageCache::new(ImageCacheConfig {
            max_age: 2,
            prune_interval: 1,
            ..Default::default()
        });
        let mut resources = Resources::new();
        let img = image(&[[0, 0, 0, 255]]);
        cache.get_or_register(&mut resources, &img);
        for _ in 0..2 {
            cache.maintain(&mut resources);
        }
        assert_eq!(cache.entries.len(), 1);
        cache.maintain(&mut resources);
        assert!(cache.entries.is_empty());
    }

    #[test]
    fn byte_budget_evicts_lru_but_not_current_frame() {
        let mut cache = ImageCache::new(ImageCacheConfig {
            max_bytes: 4,
            ..Default::default()
        });
        let mut resources = Resources::new();
        let old = image(&[[0, 0, 0, 255]]);
        let new = image(&[[1, 1, 1, 255]]);
        cache.get_or_register(&mut resources, &old);
        cache.maintain(&mut resources);
        cache.get_or_register(&mut resources, &new);
        cache.maintain(&mut resources);
        assert_eq!(cache.entries.len(), 1);
        assert!(cache.entries.contains_key(&new.data.id()));
    }

    #[test]
    fn clear_destroys_registry_entries() {
        let mut cache = ImageCache::new(ImageCacheConfig::default());
        let mut resources = Resources::new();
        let img = image(&[[0, 0, 0, 255]]);
        let ImageSource::OpaqueId { id, .. } = cache.get_or_register(&mut resources, &img) else {
            panic!("expected OpaqueId");
        };
        cache.clear(&mut resources);
        assert!(cache.entries.is_empty());
        assert!(resources.resolve_image(id).is_none());
    }
}
