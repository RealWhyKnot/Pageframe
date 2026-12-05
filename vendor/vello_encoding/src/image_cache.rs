// Copyright 2022 the Vello Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use guillotiere::{AllocId, AtlasAllocator, size2};
use peniko::ImageData;
use std::collections::HashMap;
use std::collections::hash_map::Entry;

/// Default side length for the square image atlas texture.
pub const DEFAULT_IMAGE_ATLAS_SIZE: u32 = 1024;
const DEFAULT_ATLAS_SIZE: i32 = 1024;
const MAX_ATLAS_SIZE: i32 = 8192;
const EVICT_AFTER_GENERATIONS: u64 = 2;

#[derive(Default)]
pub struct Images<'a> {
    /// Width of the square image atlas texture.
    pub width: u32,
    /// Height of the square image atlas texture.
    pub height: u32,
    /// Number of resident images evicted during the current resolve pass.
    ///
    /// This is only used for renderer-side debug logging.
    pub evicted: usize,
    /// Images that must be uploaded in the current resolve pass, with atlas locations.
    pub images: &'a [(ImageData, u32, u32)],
}

#[derive(Clone)]
struct ResidentImage {
    image: ImageData,
    alloc_id: AllocId,
    x: u32,
    y: u32,
    dirty: bool,
    last_used_generation: u64,
}

pub(crate) struct ImageCache {
    atlas: AtlasAllocator,
    /// Initial (minimum) side length for the square image atlas texture.
    initial_size: i32,
    /// Maximum side length for the square image atlas texture.
    max_size: i32,
    /// Monotonic counter for resolve passes, used to track when resident images were last used.
    generation: u64,
    /// Number of resident images evicted during the current resolve pass.
    ///
    /// This is exposed through [`Images::evicted`] for renderer-side debug logging, and also
    /// prevents repeated stale-eviction scans during the same resolve pass.
    evicted_in_resolve: usize,
    /// Consecutive shrink checks where atlas utilization stayed below the shrink threshold.
    low_utilization_checks: u32,
    /// Map from image blob id to atlas residency.
    map: HashMap<u64, ResidentImage>,
    /// Images that must be uploaded in the current resolve pass, with atlas locations.
    images: Vec<(ImageData, u32, u32)>,
}

impl Default for ImageCache {
    fn default() -> Self {
        Self::new()
    }
}

impl ImageCache {
    pub(crate) fn new() -> Self {
        Self::new_with_sizes(DEFAULT_ATLAS_SIZE, MAX_ATLAS_SIZE)
    }

    fn new_with_sizes(initial_size: i32, max_size: i32) -> Self {
        Self {
            atlas: AtlasAllocator::new(size2(initial_size, initial_size)),
            initial_size,
            max_size,
            generation: 0,
            evicted_in_resolve: 0,
            low_utilization_checks: 0,
            map: HashMap::default(),
            images: Vec::default(),
        }
    }

    pub(crate) fn begin_resolve(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.evicted_in_resolve = 0;
        self.images.clear();
    }

    pub(crate) fn restart_resolve_pass(&mut self) {
        self.images.clear();
        let previous_generation = self.generation.wrapping_sub(1);
        for resident in self.map.values_mut() {
            if resident.last_used_generation == self.generation {
                resident.last_used_generation = previous_generation;
            }
        }
    }

    pub(crate) fn images(&self) -> Images<'_> {
        Images {
            width: self.atlas.size().width as u32,
            height: self.atlas.size().height as u32,
            evicted: self.evicted_in_resolve,
            images: &self.images,
        }
    }

    pub(crate) fn bump_size(&mut self) -> bool {
        let mut new_size = self.atlas.size().width * 2;
        while new_size <= self.max_size {
            if self.repack_to_size(new_size) {
                self.images.clear();
                self.low_utilization_checks = 0;
                return true;
            }
            new_size *= 2;
        }
        false
    }

    pub(crate) fn get_or_insert(&mut self, image: &ImageData) -> Option<(u32, u32)> {
        match self.map.entry(image.data.id()) {
            Entry::Occupied(mut occupied) => {
                let resident = occupied.get_mut();
                let xy = (resident.x, resident.y);
                if resident.last_used_generation != self.generation {
                    resident.last_used_generation = self.generation;
                    if resident.dirty {
                        self.images
                            .push((resident.image.clone(), resident.x, resident.y));
                    }
                }
                Some(xy)
            }
            Entry::Vacant(vacant) => {
                let alloc = self
                    .atlas
                    .allocate(size2(image.width as _, image.height as _))?;
                let x = alloc.rectangle.min.x as u32;
                let y = alloc.rectangle.min.y as u32;
                let resident = ResidentImage {
                    image: image.clone(),
                    alloc_id: alloc.id,
                    x,
                    y,
                    dirty: true,
                    last_used_generation: self.generation,
                };
                self.images.push((image.clone(), x, y));
                vacant.insert(resident);
                Some((x, y))
            }
        }
    }

    pub(crate) fn finish_resolve(&mut self) {
        for resident in self.map.values_mut() {
            if resident.last_used_generation == self.generation {
                resident.dirty = false;
            }
        }
    }

    pub(crate) fn mark_dirty(&mut self, image: &ImageData) {
        if let Some(resident) = self.map.get_mut(&image.data.id()) {
            resident.dirty = true;
        }
    }

    pub(crate) fn can_fit_image(&self, image: &ImageData) -> bool {
        image.width <= self.atlas.size().width as u32
            && image.height <= self.atlas.size().height as u32
    }

    pub(crate) fn evict_stale_entries(&mut self) -> bool {
        if self.evicted_in_resolve != 0 {
            return false;
        }
        let Some(stale_before) = self.generation.checked_sub(EVICT_AFTER_GENERATIONS) else {
            return false;
        };
        for (_id, resident) in self
            .map
            .extract_if(|_, resident| resident.last_used_generation < stale_before)
        {
            self.atlas.deallocate(resident.alloc_id);
            self.evicted_in_resolve += 1;
        }
        self.evicted_in_resolve != 0
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub(crate) fn evict_and_maybe_shrink(
        &mut self,
        min_idle_generations: u64,
        shrink_hysteresis_frames: u32,
    ) -> Option<(u32, u32)> {
        let current_generation = self.generation;
        for (_id, resident) in self.map.extract_if(|_, resident| {
            current_generation.saturating_sub(resident.last_used_generation) >= min_idle_generations
        }) {
            self.atlas.deallocate(resident.alloc_id);
        }

        let current_width = self.atlas.size().width;
        let current_height = self.atlas.size().height;
        let current_size = current_width.max(current_height);
        if current_size <= self.initial_size {
            self.low_utilization_checks = 0;
            return None;
        }

        let mut live_area: u64 = 0;
        let mut max_dim: u32 = 0;
        for resident in self.map.values() {
            let entry_area =
                u64::from(resident.image.width).saturating_mul(u64::from(resident.image.height));
            live_area = live_area.saturating_add(entry_area);
            max_dim = max_dim
                .max(resident.image.width)
                .max(resident.image.height);
        }

        let atlas_width = u32::try_from(current_width).unwrap_or(0);
        let atlas_height = u32::try_from(current_height).unwrap_or(0);
        let atlas_area = u64::from(atlas_width).saturating_mul(u64::from(atlas_height));
        let half_size = u32::try_from(current_size / 2).unwrap_or(0);
        let under_utilized = live_area.saturating_mul(4) < atlas_area && max_dim <= half_size;
        if !under_utilized {
            self.low_utilization_checks = 0;
            return None;
        }

        self.low_utilization_checks = self.low_utilization_checks.saturating_add(1);
        if self.low_utilization_checks < shrink_hysteresis_frames {
            return None;
        }

        let mut target = self.initial_size;
        while target < current_size {
            let target_u32 = u32::try_from(target).unwrap_or(0);
            let target_area = u64::from(target_u32).saturating_mul(u64::from(target_u32));
            if target_u32 >= max_dim && target_area >= live_area && self.repack_to_size(target) {
                self.images.clear();
                self.low_utilization_checks = 0;
                return Some((target_u32, target_u32));
            }
            target = target.saturating_mul(2);
        }

        self.low_utilization_checks = 0;
        None
    }

    fn repack_to_size(&mut self, size: i32) -> bool {
        let mut atlas = AtlasAllocator::new(size2(size, size));
        let mut entries: Vec<_> = self.map.iter().collect();
        entries.sort_by_key(|(id, _)| *id);
        let mut map = HashMap::with_capacity(self.map.len());
        for (id, resident) in entries {
            let Some(alloc) =
                atlas.allocate(size2(resident.image.width as _, resident.image.height as _))
            else {
                return false;
            };
            let mut resident = resident.clone();
            resident.alloc_id = alloc.id;
            resident.x = alloc.rectangle.min.x as u32;
            resident.y = alloc.rectangle.min.y as u32;
            resident.dirty = true;
            map.insert(*id, resident);
        }
        self.atlas = atlas;
        self.map = map;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peniko::{Blob, ImageAlphaType, ImageFormat};
    use std::sync::Arc;

    fn image(id_byte: u8, width: u32, height: u32) -> ImageData {
        let len = (width * height * 4) as usize;
        ImageData {
            data: Blob::new(Arc::new(vec![id_byte; len])),
            format: ImageFormat::Rgba8,
            width,
            height,
            alpha_type: ImageAlphaType::Alpha,
        }
    }

    #[test]
    fn atlas_size_persists_after_growth() {
        let mut cache = ImageCache::new_with_sizes(16, 64);
        assert_eq!(cache.atlas.size().width, 16);
        assert!(cache.bump_size());
        assert_eq!(cache.atlas.size().width, 32);
        cache.begin_resolve();
        assert_eq!(cache.atlas.size().width, 32);
    }

    #[test]
    fn resident_entries_are_reused_across_resolves() {
        let mut cache = ImageCache::new_with_sizes(32, 64);
        let image = image(7, 8, 8);

        cache.begin_resolve();
        let first = cache.get_or_insert(&image).unwrap();
        assert_eq!(cache.images.len(), 1);
        cache.finish_resolve();

        cache.begin_resolve();
        let second = cache.get_or_insert(&image).unwrap();
        assert_eq!(first, second);
        assert_eq!(cache.images.len(), 0);
        assert_eq!(cache.map.len(), 1);
    }

    #[test]
    fn marked_dirty_resident_entries_are_uploaded_again() {
        let mut cache = ImageCache::new_with_sizes(32, 64);
        let image = image(7, 8, 8);

        cache.begin_resolve();
        let first = cache.get_or_insert(&image).unwrap();
        cache.finish_resolve();

        cache.mark_dirty(&image);
        cache.begin_resolve();
        let second = cache.get_or_insert(&image).unwrap();
        assert_eq!(first, second);
        assert_eq!(cache.images.len(), 1);
        assert_eq!(cache.images[0].0.data.id(), image.data.id());
        assert_eq!((cache.images[0].1, cache.images[0].2), first);
        cache.finish_resolve();

        cache.begin_resolve();
        assert_eq!(cache.get_or_insert(&image), Some(first));
        assert_eq!(cache.images.len(), 0);
    }

    #[test]
    fn marked_dirty_unused_entries_stay_dirty() {
        let mut cache = ImageCache::new_with_sizes(32, 64);
        let image = image(7, 8, 8);

        cache.begin_resolve();
        let xy = cache.get_or_insert(&image).unwrap();
        cache.finish_resolve();

        cache.mark_dirty(&image);
        cache.begin_resolve();
        cache.finish_resolve();

        cache.begin_resolve();
        assert_eq!(cache.get_or_insert(&image), Some(xy));
        assert_eq!(cache.images.len(), 1);
    }

    #[test]
    fn stale_entries_can_be_evicted_under_pressure() {
        let mut cache = ImageCache::new_with_sizes(16, 16);
        let image_a = image(1, 10, 10);
        let image_b = image(2, 10, 10);

        cache.begin_resolve();
        assert!(cache.get_or_insert(&image_a).is_some());

        cache.begin_resolve();

        cache.begin_resolve();
        cache.begin_resolve();
        assert!(cache.get_or_insert(&image_b).is_none());
        assert!(cache.evict_stale_entries());
        assert!(cache.get_or_insert(&image_b).is_some());
        assert!(!cache.map.contains_key(&image_a.data.id()));
    }

    #[test]
    fn stale_entries_are_evicted_at_most_once_per_resolve() {
        let mut cache = ImageCache::new_with_sizes(32, 32);
        let image_a = image(1, 8, 8);
        let image_b = image(2, 8, 8);

        cache.begin_resolve();
        assert!(cache.get_or_insert(&image_a).is_some());
        cache.finish_resolve();

        cache.begin_resolve();
        assert!(cache.get_or_insert(&image_b).is_some());
        cache.finish_resolve();

        cache.begin_resolve();
        cache.begin_resolve();
        cache.begin_resolve();

        assert!(cache.evict_stale_entries());
        assert!(!cache.evict_stale_entries());
    }

    #[test]
    fn failed_repack_leaves_existing_residency_unchanged() {
        let mut cache = ImageCache::new_with_sizes(16, 16);
        let image = image(1, 12, 12);

        cache.begin_resolve();
        let xy = cache.get_or_insert(&image).unwrap();

        assert!(!cache.repack_to_size(8));
        assert_eq!(cache.atlas.size().width, 16);
        assert_eq!(cache.get_or_insert(&image), Some(xy));
        assert_eq!(cache.map.len(), 1);
    }

    fn stub_image(id_byte: u8, width: u32, height: u32) -> ImageData {
        ImageData {
            data: Blob::new(Arc::new(vec![id_byte; 4])),
            format: ImageFormat::Rgba8,
            width,
            height,
            alpha_type: ImageAlphaType::Alpha,
        }
    }

    fn insert_growing(cache: &mut ImageCache, image: &ImageData) -> (u32, u32) {
        loop {
            if let Some(coords) = cache.get_or_insert(image) {
                return coords;
            }
            assert!(cache.bump_size(), "atlas should grow to fit test image");
        }
    }

    #[test]
    fn hysteresis_shrinks_from_8192_to_1024_without_thrashing() {
        let mut cache = ImageCache::new();
        let huge = stub_image(1, 5000, 5000);
        let small = stub_image(2, 256, 256);

        cache.begin_resolve();
        let _ = insert_growing(&mut cache, &huge);
        cache.finish_resolve();
        assert_eq!(cache.atlas.size().width, 8192);

        cache.begin_resolve();
        let _ = cache.get_or_insert(&small).expect("small image fits");
        cache.finish_resolve();

        // Advance one more generation so `huge` reaches 2 idle generations.
        cache.begin_resolve();
        let _ = cache.get_or_insert(&small).expect("small image reused");
        cache.finish_resolve();

        for check in 0..59 {
            cache.begin_resolve();
            let _ = cache.get_or_insert(&small).expect("small image reused");
            cache.finish_resolve();
            assert_eq!(
                cache.evict_and_maybe_shrink(2, 60),
                None,
                "must not shrink before hysteresis check 60 (at {check})"
            );
            assert_eq!(cache.atlas.size().width, 8192);
        }

        cache.begin_resolve();
        let _ = cache.get_or_insert(&small).expect("small image reused");
        cache.finish_resolve();
        assert_eq!(cache.evict_and_maybe_shrink(2, 60), Some((1024, 1024)));
        assert_eq!(cache.atlas.size().width, 1024);
        assert_eq!(cache.map.len(), 1);
        assert!(!cache.map.contains_key(&huge.data.id()));

        // Repacked live image must be re-uploaded on the next resolve pass.
        cache.begin_resolve();
        let _ = cache
            .get_or_insert(&small)
            .expect("small image still resident");
        assert_eq!(cache.images.len(), 1);
        cache.finish_resolve();

        // Never shrinks below DEFAULT_ATLAS_SIZE.
        for _ in 0..65 {
            cache.begin_resolve();
            cache.finish_resolve();
            assert_eq!(cache.evict_and_maybe_shrink(2, 60), None);
            assert_eq!(cache.atlas.size().width, 1024);
        }
    }

    #[test]
    fn hysteresis_resets_on_utilization_spike_preventing_thrash() {
        let mut cache = ImageCache::new();
        let huge = stub_image(1, 5000, 5000);

        cache.begin_resolve();
        let _ = insert_growing(&mut cache, &huge);
        cache.finish_resolve();
        assert_eq!(cache.atlas.size().width, 8192);

        // Two idle generations so `huge` is evicted on the first trim check.
        cache.begin_resolve();
        cache.begin_resolve();
        for _ in 0..40 {
            cache.begin_resolve();
            assert_eq!(cache.evict_and_maybe_shrink(2, 60), None);
        }
        assert_eq!(cache.atlas.size().width, 8192);

        // Spike utilization back up; hysteresis counter must reset.
        let huge_again = stub_image(2, 5000, 5000);
        cache.begin_resolve();
        let _ = cache.get_or_insert(&huge_again).expect("fits in 8192");
        cache.finish_resolve();
        assert_eq!(cache.evict_and_maybe_shrink(2, 60), None);

        // Let it go idle again; full 60 checks must pass before shrinking.
        cache.begin_resolve();
        for check in 0..59 {
            cache.begin_resolve();
            assert_eq!(
                cache.evict_and_maybe_shrink(2, 60),
                None,
                "hysteresis should have reset after spike (check {check})"
            );
        }
        cache.begin_resolve();
        assert_eq!(cache.evict_and_maybe_shrink(2, 60), Some((1024, 1024)));
        assert_eq!(cache.atlas.size().width, 1024);
    }

    #[test]
    fn shrinks_to_smallest_fitting_power_of_two_for_medium_live_image() {
        let mut cache = ImageCache::new();
        let huge = stub_image(1, 5000, 5000);
        let medium = stub_image(2, 1500, 500);

        cache.begin_resolve();
        let _ = insert_growing(&mut cache, &huge);
        cache.finish_resolve();
        assert_eq!(cache.atlas.size().width, 8192);

        cache.begin_resolve();
        let _ = cache.get_or_insert(&medium).expect("medium image fits");
        cache.finish_resolve();

        cache.begin_resolve();
        let _ = cache.get_or_insert(&medium).expect("medium image reused");
        cache.finish_resolve();

        // First two checks reach hysteresis = 2 and shrink 8192 -> 2048.
        assert_eq!(cache.evict_and_maybe_shrink(2, 2), None);
        assert_eq!(cache.evict_and_maybe_shrink(2, 2), Some((2048, 2048)));
        assert_eq!(cache.atlas.size().width, 2048);

        // At 2048, max_dim (1500) > 2048 / 2 (1024), so it must not shrink further.
        for _ in 0..5 {
            assert_eq!(cache.evict_and_maybe_shrink(2, 2), None);
        }
        assert_eq!(cache.atlas.size().width, 2048);
    }
}
