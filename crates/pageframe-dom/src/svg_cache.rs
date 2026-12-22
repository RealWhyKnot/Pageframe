use std::collections::HashMap;

use crate::node::SvgImageData;
use crate::svg_references::SvgReferences;

const GENERATION_SIZE: usize = 256;

#[derive(Default)]
pub(crate) struct InlineSvgCache {
    recent: HashMap<String, SvgImageData>,
    older: HashMap<String, SvgImageData>,
    pub(crate) references: SvgReferences,
}

impl InlineSvgCache {
    pub(crate) fn parse(&mut self, source: &str) -> Result<SvgImageData, usvg::Error> {
        if let Some(image) = self.recent.get(source) {
            return Ok(image.clone());
        }
        let (source, image) = match self.older.remove_entry(source) {
            Some(entry) => entry,
            None => (
                source.to_owned(),
                crate::util::parse_svg_image(source.as_bytes())?,
            ),
        };
        if self.recent.len() >= GENERATION_SIZE {
            self.older = std::mem::take(&mut self.recent);
        }
        self.recent.insert(source, image.clone());
        Ok(image)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn icon(size: usize) -> String {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="8"><path d="M0 0h4v4z"/></svg>"#
        )
    }

    #[test]
    fn equal_sources_share_one_tree() {
        let mut cache = InlineSvgCache::default();
        let first = cache.parse(&icon(1)).expect("valid icon");
        let again = cache.parse(&icon(1)).expect("valid icon");
        let other = cache.parse(&icon(2)).expect("valid icon");
        assert!(Arc::ptr_eq(&first.tree, &again.tree));
        assert!(!Arc::ptr_eq(&first.tree, &other.tree));
        assert_eq!(other.intrinsic_width(), Some(2.0));
    }

    #[test]
    fn icons_in_use_outlive_a_flood_and_the_cache_stays_bounded() {
        let mut cache = InlineSvgCache::default();
        let kept = cache.parse(&icon(1)).expect("valid icon");
        for size in 2..GENERATION_SIZE * 5 {
            cache.parse(&icon(size)).expect("valid icon");
            let again = cache.parse(&icon(1)).expect("valid icon");
            assert!(Arc::ptr_eq(&kept.tree, &again.tree));
            assert!(cache.recent.len() + cache.older.len() <= GENERATION_SIZE * 2);
        }
    }

    #[test]
    fn broken_sources_keep_failing() {
        let mut cache = InlineSvgCache::default();
        for _ in 0..2 {
            assert!(cache.parse("<svg").is_err());
        }
        assert!(cache.recent.is_empty());
    }
}
