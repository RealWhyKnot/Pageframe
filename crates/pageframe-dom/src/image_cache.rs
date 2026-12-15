use std::collections::{BTreeMap, HashMap};

use crate::node::ImageData;

pub(crate) const DEFAULT_IMAGE_CACHE_BUDGET_BYTES: usize = 256 * 1024 * 1024;

#[cfg(feature = "svg")]
const SVG_BASE_BYTES: usize = 4096;
#[cfg(feature = "svg")]
const SVG_NODE_ESTIMATE_BYTES: usize = 512;

struct CacheEntry {
    image: ImageData,
    bytes: usize,
    last_used: u64,
}

pub(crate) struct DocumentImageCache {
    entries: HashMap<String, CacheEntry>,
    lru: BTreeMap<u64, String>,
    total_bytes: usize,
    budget_bytes: usize,
    clock: u64,
}

impl Default for DocumentImageCache {
    fn default() -> Self {
        Self::new(DEFAULT_IMAGE_CACHE_BUDGET_BYTES)
    }
}

impl DocumentImageCache {
    #[must_use]
    pub(crate) fn new(budget_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            lru: BTreeMap::new(),
            total_bytes: 0,
            budget_bytes,
            clock: 0,
        }
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn contains_key(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    pub(crate) fn get(&mut self, key: &str) -> Option<&ImageData> {
        let entry = self.entries.get_mut(key)?;
        self.lru.remove(&entry.last_used);
        self.clock = self.clock.saturating_add(1);
        entry.last_used = self.clock;
        self.lru.insert(self.clock, key.to_owned());
        Some(&entry.image)
    }

    pub(crate) fn insert(&mut self, key: String, image: ImageData) {
        let bytes = estimate_image_bytes(&image);

        if let Some(old) = self.entries.remove(&key) {
            self.lru.remove(&old.last_used);
            self.total_bytes = self.total_bytes.saturating_sub(old.bytes);
        }

        if bytes > self.budget_bytes {
            return;
        }

        while self.total_bytes.saturating_add(bytes) > self.budget_bytes {
            let Some((_, victim_key)) = self.lru.pop_first() else {
                break;
            };
            if let Some(evicted) = self.entries.remove(&victim_key) {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.bytes);
            }
        }

        self.clock = self.clock.saturating_add(1);
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.lru.insert(self.clock, key.clone());
        self.entries.insert(
            key,
            CacheEntry {
                image,
                bytes,
                last_used: self.clock,
            },
        );
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.lru.clear();
        self.total_bytes = 0;
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn total_bytes(&self) -> usize {
        self.total_bytes
    }
}

fn estimate_image_bytes(image: &ImageData) -> usize {
    match image {
        ImageData::Raster(raster) => {
            let raw_len = raster.data.as_ref().len();
            if raw_len > 0 {
                raw_len
            } else {
                usize::try_from(raster.width)
                    .unwrap_or(usize::MAX)
                    .saturating_mul(usize::try_from(raster.height).unwrap_or(usize::MAX))
                    .saturating_mul(4)
            }
        }
        #[cfg(feature = "svg")]
        ImageData::Svg(svg) => {
            SVG_BASE_BYTES.saturating_add(estimate_svg_group_bytes(svg.tree.root()))
        }
        ImageData::None => 0,
    }
}

#[cfg(feature = "svg")]
fn estimate_svg_group_bytes(group: &usvg::Group) -> usize {
    let mut bytes = SVG_NODE_ESTIMATE_BYTES;
    for child in group.children() {
        match child {
            usvg::Node::Group(nested) => {
                bytes = bytes.saturating_add(estimate_svg_group_bytes(nested));
            }
            usvg::Node::Path(_) => {
                bytes = bytes.saturating_add(SVG_NODE_ESTIMATE_BYTES);
            }
            usvg::Node::Image(image) => {
                let extra = match image.kind() {
                    usvg::ImageKind::JPEG(data)
                    | usvg::ImageKind::PNG(data)
                    | usvg::ImageKind::GIF(data)
                    | usvg::ImageKind::WEBP(data) => data.len(),
                    usvg::ImageKind::SVG(nested_tree) => {
                        estimate_svg_group_bytes(nested_tree.root())
                    }
                };
                bytes = bytes.saturating_add(SVG_NODE_ESTIMATE_BYTES.saturating_add(extra));
            }
            usvg::Node::Text(text) => {
                bytes = bytes.saturating_add(estimate_svg_group_bytes(text.flattened()));
            }
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::node::RasterImageData;

    fn raster_image(bytes: usize) -> ImageData {
        ImageData::Raster(RasterImageData::new(1, 1, Arc::new(vec![0_u8; bytes])))
    }

    #[test]
    fn evicts_least_recently_used_when_budget_exceeded() {
        let mut cache = DocumentImageCache::new(100);
        cache.insert(String::from("first"), raster_image(40));
        cache.insert(String::from("second"), raster_image(40));
        assert!(cache.get("first").is_some());

        cache.insert(String::from("third"), raster_image(40));

        assert!(cache.contains_key("first"));
        assert!(!cache.contains_key("second"));
        assert!(cache.contains_key("third"));
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 80);
    }

    #[test]
    fn oversized_entry_is_not_cached_and_does_not_evict_existing() {
        let mut cache = DocumentImageCache::new(64);
        cache.insert(String::from("small"), raster_image(32));
        cache.insert(String::from("huge"), raster_image(128));

        assert!(cache.contains_key("small"));
        assert!(!cache.contains_key("huge"));
        assert_eq!(cache.total_bytes(), 32);
    }

    #[test]
    fn replacing_existing_key_updates_byte_accounting() {
        let mut cache = DocumentImageCache::new(100);
        cache.insert(String::from("img"), raster_image(30));
        cache.insert(String::from("img"), raster_image(50));

        assert_eq!(cache.len(), 1);
        assert_eq!(cache.total_bytes(), 50);

        cache.clear();
        assert!(cache.is_empty());
        assert_eq!(cache.total_bytes(), 0);
    }
}
