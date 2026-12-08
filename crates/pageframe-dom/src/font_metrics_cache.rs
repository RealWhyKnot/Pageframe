use std::hash::{BuildHasher, Hash, Hasher};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use style::FxHashMap;
use style::properties::style_structs::Font as FontStyles;
use style::values::computed::font::{FontFamily, FontOpticalSizing, FontStyle, XLang};

use crate::font_metrics::FormControlMetrics;

const MAX_ENTRIES: usize = 256;

#[derive(Clone, Copy)]
pub(crate) struct MetricsProbe<'a> {
    styles: &'a FontStyles,
    font_size: u32,
    scale: u32,
}

impl<'a> MetricsProbe<'a> {
    pub(crate) fn new(styles: &'a FontStyles, font_size: f32, scale: f32) -> Self {
        Self {
            styles,
            font_size: font_size.to_bits(),
            scale: scale.to_bits(),
        }
    }

    fn weight(self) -> u32 {
        self.styles.font_weight.value().to_bits()
    }

    fn width(self) -> u32 {
        self.styles.font_width.0.to_float().to_bits()
    }

    fn variation_settings(self) -> impl Iterator<Item = (u32, u32)> + 'a {
        self.styles
            .font_variation_settings
            .0
            .iter()
            .map(|setting| (setting.tag.0, setting.value.to_bits()))
    }
}

impl Hash for MetricsProbe<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.styles.font_family.hash(state);
        self.styles._x_lang.hash(state);
        self.weight().hash(state);
        self.width().hash(state);
        self.styles.font_style.hash(state);
        self.styles.font_optical_sizing.hash(state);
        for setting in self.variation_settings() {
            setting.hash(state);
        }
        self.font_size.hash(state);
        self.scale.hash(state);
    }
}

struct MetricsKey {
    family: FontFamily,
    lang: XLang,
    weight: u32,
    width: u32,
    style: FontStyle,
    optical_sizing: FontOpticalSizing,
    variation_settings: Box<[(u32, u32)]>,
    font_size: u32,
    scale: u32,
}

impl MetricsKey {
    fn new(probe: MetricsProbe<'_>) -> Self {
        Self {
            family: probe.styles.font_family.clone(),
            lang: probe.styles._x_lang.clone(),
            weight: probe.weight(),
            width: probe.width(),
            style: probe.styles.font_style,
            optical_sizing: probe.styles.font_optical_sizing,
            variation_settings: probe.variation_settings().collect(),
            font_size: probe.font_size,
            scale: probe.scale,
        }
    }

    fn matches(&self, probe: MetricsProbe<'_>) -> bool {
        self.font_size == probe.font_size
            && self.scale == probe.scale
            && self.weight == probe.weight()
            && self.width == probe.width()
            && self.style == probe.styles.font_style
            && self.optical_sizing == probe.styles.font_optical_sizing
            && self.family == probe.styles.font_family
            && self.lang == probe.styles._x_lang
            && self
                .variation_settings
                .iter()
                .copied()
                .eq(probe.variation_settings())
    }
}

#[derive(Clone, Copy)]
pub(crate) struct QueriedMetrics {
    pub(crate) ascent: f32,
    pub(crate) x_height: Option<f32>,
    pub(crate) cap_height: Option<f32>,
    pub(crate) zero_advance: Option<f32>,
    pub(crate) ic_advance: Option<f32>,
}

struct BoundedCache<V> {
    generation: u64,
    entries: FxHashMap<u64, (MetricsKey, V)>,
}

impl<V> Default for BoundedCache<V> {
    fn default() -> Self {
        Self {
            generation: 0,
            entries: FxHashMap::default(),
        }
    }
}

impl<V: Copy> BoundedCache<V> {
    fn get(&mut self, generation: u64, probe: MetricsProbe<'_>) -> Option<V> {
        if generation > self.generation {
            self.entries.clear();
            self.generation = generation;
        }
        let hash = self.entries.hasher().hash_one(probe);
        self.entries
            .get(&hash)
            .filter(|(key, _)| key.matches(probe))
            .map(|(_, value)| *value)
    }

    fn insert(&mut self, generation: u64, probe: MetricsProbe<'_>, value: V) {
        if generation < self.generation {
            return;
        }
        if generation > self.generation || self.entries.len() >= MAX_ENTRIES {
            self.entries.clear();
            self.generation = generation;
        }
        let hash = self.entries.hasher().hash_one(probe);
        self.entries.insert(hash, (MetricsKey::new(probe), value));
    }
}

#[derive(Default)]
pub(crate) struct FontMetricsCache {
    generation: AtomicU64,
    queried: Mutex<BoundedCache<QueriedMetrics>>,
    form_control: Mutex<BoundedCache<FormControlMetrics>>,
}

impl FontMetricsCache {
    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub(crate) fn bump_generation(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    pub(crate) fn queried(&self, probe: MetricsProbe<'_>) -> Option<QueriedMetrics> {
        let generation = self.generation();
        self.queried
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(generation, probe)
    }

    pub(crate) fn store_queried(
        &self,
        generation: u64,
        probe: MetricsProbe<'_>,
        value: QueriedMetrics,
    ) {
        self.queried
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(generation, probe, value);
    }

    pub(crate) fn form_control(&self, probe: MetricsProbe<'_>) -> Option<FormControlMetrics> {
        let generation = self.generation();
        self.form_control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(generation, probe)
    }

    pub(crate) fn store_form_control(
        &self,
        generation: u64,
        probe: MetricsProbe<'_>,
        value: FormControlMetrics,
    ) {
        self.form_control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(generation, probe, value);
    }
}
