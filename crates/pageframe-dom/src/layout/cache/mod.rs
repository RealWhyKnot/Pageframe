mod content_height;
mod parent_height;
mod replay;

pub(crate) use replay::RecordedLayouts;

use taffy::tree::ClearState;
use taffy::{
    AvailableSpace, Baselines, CollapsibleMarginSet, LayoutInput, LayoutOutput, OofCandidates,
    OofPositioningArea, Point, RequestedAxis, RunMode, ScrollableOverflow, Size, SizingMode,
};

const CACHE_SIZE: usize = 9;
const CACHE_SIZE_U8: u8 = 9;

const INFINITY_BITS: u32 = 0x7F80_0000_u32;
const NEG_INFINITY_BITS: u32 = 0xFF80_0000_u32;

const SIGN_BIT_1: u64 = 1_u64 << 63;
const SIGN_BIT_2: u64 = 1_u64 << 31;
const BOTH_SIGN_BITS_MASK: u64 = SIGN_BIT_1 | SIGN_BIT_2;
const NON_SIGN_BITS_MASK: u64 = !BOTH_SIGN_BITS_MASK;
const X_AXIS_VALUE_MASK: u64 = 0xFFFF_FFFF_0000_0000_u64;
const PARENT_WIDTH_AND_AXIS_MASK: u64 = X_AXIS_VALUE_MASK | BOTH_SIGN_BITS_MASK;

const FINAL_FLAG_PRESENT: u8 = 1 << 0;
const FINAL_FLAG_KD_WIDTH_DEFINITE: u8 = 1 << 1;
const FINAL_FLAG_KD_HEIGHT_DEFINITE: u8 = 1 << 2;
const FINAL_FLAG_HAS_FIRST_BASELINE: u8 = 1 << 3;
const FINAL_FLAG_HAS_LAST_BASELINE: u8 = 1 << 4;
const FINAL_FLAG_MARGINS_COLLAPSE_THROUGH: u8 = 1 << 5;
const FINAL_FLAG_OOF_AREA_SHIFT: u8 = 6;
const FINAL_FLAG_OOF_AREA_MASK: u8 = 0b11 << FINAL_FLAG_OOF_AREA_SHIFT;
const OOF_AREA_NONE: u8 = 0;
const OOF_AREA_OUTER_SIZE: u8 = 1;
const OOF_AREA_CUSTOM: u8 = 2;

#[inline]
fn option_cache_key(input: Option<f32>) -> u32 {
    match input {
        Some(value) => value.to_bits(),
        None => INFINITY_BITS,
    }
}

#[inline]
fn size_option_cache_key(input: Size<Option<f32>>) -> u64 {
    (u64::from(option_cache_key(input.width)) << 32) | u64::from(option_cache_key(input.height))
}

#[inline]
fn available_space_cache_key(input: AvailableSpace) -> u32 {
    match input {
        AvailableSpace::Definite(value) => (-value).to_bits(),
        AvailableSpace::MinContent => NEG_INFINITY_BITS,
        AvailableSpace::MaxContent => INFINITY_BITS,
    }
}

#[inline]
fn mixed_cache_key(known: Option<f32>, available: AvailableSpace) -> u32 {
    known.map_or_else(|| available_space_cache_key(available), f32::to_bits)
}

#[inline]
fn size_mixed_cache_key(known: Size<Option<f32>>, available: Size<AvailableSpace>) -> u64 {
    (u64::from(mixed_cache_key(known.width, available.width)) << 32)
        | u64::from(mixed_cache_key(known.height, available.height))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CacheKey {
    kd_available_space: u64,
    parent_size: u64,
    known_dimensions_are_definite: Size<bool>,
    mode: CacheMode,
}

impl CacheKey {
    #[inline]
    fn x_axis_parent_size(&self) -> u64 {
        self.parent_size & (X_AXIS_VALUE_MASK & NON_SIGN_BITS_MASK)
    }

    #[inline]
    fn requested_axis_bits(&self) -> u64 {
        self.parent_size & BOTH_SIGN_BITS_MASK
    }

    #[inline]
    fn size_is_valid_for(&self, other: &Self) -> bool {
        let entry_axis = self.requested_axis_bits();
        entry_axis == BOTH_SIGN_BITS_MASK || entry_axis == other.requested_axis_bits()
    }
}

impl From<&LayoutInput> for CacheKey {
    fn from(input: &LayoutInput) -> Self {
        let extra_bits = match input.axis {
            RequestedAxis::Horizontal => SIGN_BIT_1,
            RequestedAxis::Vertical => SIGN_BIT_2,
            RequestedAxis::Both => SIGN_BIT_1 | SIGN_BIT_2,
        };

        Self {
            kd_available_space: size_mixed_cache_key(input.known_dimensions, input.available_space),
            parent_size: (size_option_cache_key(input.parent_size) & NON_SIGN_BITS_MASK)
                | extra_bits,
            known_dimensions_are_definite: input
                .known_dimensions_are_definite
                .zip_map(input.known_dimensions, |is_definite, known| {
                    is_definite || known.is_none()
                }),
            mode: CacheMode::from(input),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CacheMode(u8);

impl CacheMode {
    const INHERENT_SIZE_BIT: u8 = 0b001;
    const COLLAPSIBLE_START_MARGIN_BIT: u8 = 0b010;
    const COLLAPSIBLE_END_MARGIN_BIT: u8 = 0b100;
    const INITIAL: Self = Self(0);
}

impl From<&LayoutInput> for CacheMode {
    #[inline]
    fn from(input: &LayoutInput) -> Self {
        let mut bits = 0_u8;
        if matches!(input.sizing_mode, SizingMode::InherentSize) {
            bits |= Self::INHERENT_SIZE_BIT;
        }
        if input.vertical_margins_are_collapsible.start {
            bits |= Self::COLLAPSIBLE_START_MARGIN_BIT;
        }
        if input.vertical_margins_are_collapsible.end {
            bits |= Self::COLLAPSIBLE_END_MARGIN_BIT;
        }
        Self(bits)
    }
}

#[derive(Debug, Clone, PartialEq)]
struct MeasureEntry {
    key: CacheKey,
    content: Size<f32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct CompactCacheExtra {
    measure_entries: Option<Box<[Option<MeasureEntry>; CACHE_SIZE]>>,
    oof_candidates: OofCandidates,
    oof_positioning_area: Option<OofPositioningArea>,
}

impl CompactCacheExtra {
    #[inline]
    fn is_empty(&self) -> bool {
        self.measure_entries.is_none()
            && self.oof_candidates.is_empty()
            && self.oof_positioning_area.is_none()
    }
}

#[inline]
fn is_outer_size_oof_area(area: OofPositioningArea, size: Size<f32>) -> bool {
    area.size.width.to_bits() == size.width.to_bits()
        && area.size.height.to_bits() == size.height.to_bits()
        && area.offset.x.to_bits() == 0
        && area.offset.y.to_bits() == 0
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompactLayoutCache {
    kd_available_space: u64,
    parent_size: u64,
    extra: Option<Box<CompactCacheExtra>>,
    size: Size<f32>,
    scrollable_overflow_rect: ScrollableOverflow,
    top_margin: CollapsibleMarginSet,
    bottom_margin: CollapsibleMarginSet,
    first_baseline: f32,
    last_baseline: f32,
    recently_used_entries: u16,
    next_measure_entry: u8,
    is_empty: bool,
    unverifiable: bool,
    float_dependence: FloatDependence,
    mode: CacheMode,
    final_flags: u8,
}

bitflags::bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) struct FloatDependence: u8 {
        const PLACES_FLOATS = 1;
        const REACHES_ABOVE_ITS_TOP = 1 << 1;
    }
}

impl Default for CompactLayoutCache {
    fn default() -> Self {
        Self::new()
    }
}

impl CompactLayoutCache {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            kd_available_space: 0,
            parent_size: 0,
            extra: None,
            size: Size::ZERO,
            scrollable_overflow_rect: ScrollableOverflow::ZERO,
            top_margin: CollapsibleMarginSet::ZERO,
            bottom_margin: CollapsibleMarginSet::ZERO,
            first_baseline: 0.0,
            last_baseline: 0.0,
            recently_used_entries: 0,
            next_measure_entry: 0,
            is_empty: true,
            unverifiable: false,
            float_dependence: FloatDependence::empty(),
            mode: CacheMode::INITIAL,
            final_flags: 0,
        }
    }

    #[must_use]
    #[inline]
    pub(crate) fn float_dependence(&self) -> FloatDependence {
        self.float_dependence
    }

    pub(crate) fn add_float_dependence(&mut self, dependence: FloatDependence) {
        self.float_dependence = self.float_dependence.union(dependence);
    }

    #[must_use]
    #[inline]
    pub(crate) fn has_final_entry(&self) -> bool {
        (self.final_flags & FINAL_FLAG_PRESENT) != 0
    }

    #[inline]
    fn final_key(&self) -> CacheKey {
        CacheKey {
            kd_available_space: self.kd_available_space,
            parent_size: self.parent_size,
            known_dimensions_are_definite: Size {
                width: (self.final_flags & FINAL_FLAG_KD_WIDTH_DEFINITE) != 0,
                height: (self.final_flags & FINAL_FLAG_KD_HEIGHT_DEFINITE) != 0,
            },
            mode: self.mode,
        }
    }

    #[inline]
    fn reconstruct_final_output(&self) -> LayoutOutput {
        let first = ((self.final_flags & FINAL_FLAG_HAS_FIRST_BASELINE) != 0)
            .then_some(self.first_baseline);
        let last =
            ((self.final_flags & FINAL_FLAG_HAS_LAST_BASELINE) != 0).then_some(self.last_baseline);
        let oof_candidates = self
            .extra
            .as_deref()
            .map_or(OofCandidates::NONE, |extra| extra.oof_candidates.clone());
        let oof_area_kind =
            (self.final_flags & FINAL_FLAG_OOF_AREA_MASK) >> FINAL_FLAG_OOF_AREA_SHIFT;
        let oof_positioning_area = match oof_area_kind {
            OOF_AREA_OUTER_SIZE => Some(OofPositioningArea {
                size: self.size,
                offset: Point::ZERO,
            }),
            OOF_AREA_CUSTOM => self
                .extra
                .as_deref()
                .and_then(|extra| extra.oof_positioning_area),
            _ => None,
        };

        LayoutOutput {
            size: self.size,
            scrollable_overflow_rect: self.scrollable_overflow_rect,
            baselines: Baselines { first, last },
            top_margin: self.top_margin,
            bottom_margin: self.bottom_margin,
            margins_can_collapse_through: (self.final_flags & FINAL_FLAG_MARGINS_COLLAPSE_THROUGH)
                != 0,
            oof_candidates,
            oof_positioning_area,
        }
    }

    #[inline]
    fn prune_extra_if_empty(&mut self) {
        if self
            .extra
            .as_deref()
            .is_some_and(CompactCacheExtra::is_empty)
        {
            self.extra = None;
        }
    }

    #[inline]
    pub fn get(&mut self, input: &LayoutInput) -> Option<LayoutOutput> {
        let key = CacheKey::from(input);
        match input.run_mode {
            RunMode::PerformLayout => {
                if self.has_final_entry() && self.final_key() == key {
                    Some(self.reconstruct_final_output())
                } else {
                    None
                }
            }
            RunMode::ComputeSize => {
                let entries = self.extra.as_deref()?.measure_entries.as_deref()?;
                for (index, entry) in entries.iter().enumerate() {
                    let Some(entry) = entry else { continue };
                    if entry.key.kd_available_space == key.kd_available_space
                        && entry.key.mode == key.mode
                        && entry.key.known_dimensions_are_definite
                            == key.known_dimensions_are_definite
                        && entry.key.x_axis_parent_size() == key.x_axis_parent_size()
                        && entry.key.size_is_valid_for(&key)
                    {
                        self.recently_used_entries |= 1_u16 << index;
                        return Some(LayoutOutput::from_outer_size(entry.content));
                    }
                }
                None
            }
            RunMode::PerformHiddenLayout => None,
        }
    }

    #[must_use]
    pub(crate) fn final_layout_at_any_parent_height(
        &self,
        input: &LayoutInput,
    ) -> Option<LayoutOutput> {
        if input.run_mode != RunMode::PerformLayout
            || !self.has_final_entry()
            || self.mode != CacheMode::from(input)
        {
            return None;
        }
        let key = CacheKey::from(input);
        let cached = self.final_key();
        let matches = cached.kd_available_space == key.kd_available_space
            && cached.known_dimensions_are_definite == key.known_dimensions_are_definite
            && cached.parent_size & PARENT_WIDTH_AND_AXIS_MASK
                == key.parent_size & PARENT_WIDTH_AND_AXIS_MASK;
        matches.then(|| self.reconstruct_final_output())
    }

    pub fn store(&mut self, input: &LayoutInput, layout_output: LayoutOutput) {
        if input.run_mode == RunMode::PerformHiddenLayout {
            return;
        }
        let key = CacheKey::from(input);
        match input.run_mode {
            RunMode::PerformLayout => {
                self.mode = key.mode;
                self.store_final_layout(key, layout_output);
            }
            RunMode::ComputeSize => self.store_measure_entry(key, &layout_output),
            RunMode::PerformHiddenLayout => {}
        }
    }

    fn store_final_layout(&mut self, key: CacheKey, layout_output: LayoutOutput) {
        self.is_empty = false;
        self.kd_available_space = key.kd_available_space;
        self.parent_size = key.parent_size;
        self.size = layout_output.size;
        self.scrollable_overflow_rect = layout_output.scrollable_overflow_rect;
        self.top_margin = layout_output.top_margin;
        self.bottom_margin = layout_output.bottom_margin;

        let mut flags = FINAL_FLAG_PRESENT;
        if key.known_dimensions_are_definite.width {
            flags |= FINAL_FLAG_KD_WIDTH_DEFINITE;
        }
        if key.known_dimensions_are_definite.height {
            flags |= FINAL_FLAG_KD_HEIGHT_DEFINITE;
        }
        if let Some(first) = layout_output.baselines.first {
            flags |= FINAL_FLAG_HAS_FIRST_BASELINE;
            self.first_baseline = first;
        } else {
            self.first_baseline = 0.0;
        }
        if let Some(last) = layout_output.baselines.last {
            flags |= FINAL_FLAG_HAS_LAST_BASELINE;
            self.last_baseline = last;
        } else {
            self.last_baseline = 0.0;
        }
        if layout_output.margins_can_collapse_through {
            flags |= FINAL_FLAG_MARGINS_COLLAPSE_THROUGH;
        }

        let custom_oof_area = match layout_output.oof_positioning_area {
            None => {
                flags |= OOF_AREA_NONE << FINAL_FLAG_OOF_AREA_SHIFT;
                None
            }
            Some(area) if is_outer_size_oof_area(area, layout_output.size) => {
                flags |= OOF_AREA_OUTER_SIZE << FINAL_FLAG_OOF_AREA_SHIFT;
                None
            }
            Some(area) => {
                flags |= OOF_AREA_CUSTOM << FINAL_FLAG_OOF_AREA_SHIFT;
                Some(area)
            }
        };
        self.final_flags = flags;

        let has_candidates = !layout_output.oof_candidates.is_empty();
        if has_candidates || custom_oof_area.is_some() {
            let extra = self.extra.get_or_insert_default();
            extra.oof_candidates = layout_output.oof_candidates;
            extra.oof_positioning_area = custom_oof_area;
        } else if self.extra.is_some() {
            if let Some(extra) = self.extra.as_deref_mut() {
                extra.oof_candidates.clear();
                extra.oof_positioning_area = None;
            }
            self.prune_extra_if_empty();
        }
    }

    fn store_measure_entry(&mut self, key: CacheKey, layout_output: &LayoutOutput) {
        if layout_output.margins_can_collapse_through
            || layout_output.top_margin != CollapsibleMarginSet::ZERO
            || layout_output.bottom_margin != CollapsibleMarginSet::ZERO
        {
            self.unverifiable = true;
            return;
        }
        self.is_empty = false;
        let extra = self.extra.get_or_insert_default();
        let entries = extra.measure_entries.get_or_insert_with(|| {
            const NONE_MEASURE_ENTRY: Option<MeasureEntry> = None;
            Box::new([NONE_MEASURE_ENTRY; CACHE_SIZE])
        });
        if let Some((index, Some(slot))) = entries
            .iter_mut()
            .enumerate()
            .find(|(_, entry)| entry.as_ref().is_some_and(|item| item.key == key))
        {
            slot.content = layout_output.size;
            self.recently_used_entries |= 1_u16 << index;
            return;
        }
        while (self.recently_used_entries & (1_u16 << self.next_measure_entry)) != 0 {
            self.recently_used_entries &= !(1_u16 << self.next_measure_entry);
            self.next_measure_entry += 1;
            if self.next_measure_entry == CACHE_SIZE_U8 {
                self.next_measure_entry = 0;
            }
        }
        let entry_index = usize::from(self.next_measure_entry);
        self.unverifiable |= entries[entry_index].is_some();
        entries[entry_index] = Some(MeasureEntry {
            key,
            content: layout_output.size,
        });
        self.recently_used_entries |= 1_u16 << entry_index;
        self.next_measure_entry += 1;
        if self.next_measure_entry == CACHE_SIZE_U8 {
            self.next_measure_entry = 0;
        }
    }

    pub fn clear(&mut self) -> ClearState {
        self.float_dependence = FloatDependence::empty();
        if self.is_empty {
            return ClearState::AlreadyEmpty;
        }
        self.is_empty = true;
        self.unverifiable = false;
        self.kd_available_space = 0;
        self.parent_size = 0;
        self.size = Size::ZERO;
        self.scrollable_overflow_rect = ScrollableOverflow::ZERO;
        self.top_margin = CollapsibleMarginSet::ZERO;
        self.bottom_margin = CollapsibleMarginSet::ZERO;
        self.first_baseline = 0.0;
        self.last_baseline = 0.0;
        self.extra = None;
        self.recently_used_entries = 0;
        self.next_measure_entry = 0;
        self.final_flags = 0;
        ClearState::Cleared
    }

    #[inline]
    pub(crate) fn clear_final_layout(&mut self) {
        self.final_flags &= !FINAL_FLAG_PRESENT;
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        !self.has_final_entry()
            && !self
                .extra
                .as_deref()
                .and_then(|extra| extra.measure_entries.as_deref())
                .is_some_and(|entries| entries.iter().any(Option::is_some))
    }
}

#[cfg(test)]
mod tests;
