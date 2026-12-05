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
    mode: CacheMode,
    final_flags: u8,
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
            mode: CacheMode::INITIAL,
            final_flags: 0,
        }
    }

    #[inline]
    fn has_final_entry(&self) -> bool {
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
        if self.mode != CacheMode::from(input) {
            return None;
        }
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

    pub fn store(&mut self, input: &LayoutInput, layout_output: LayoutOutput) {
        if input.run_mode == RunMode::PerformHiddenLayout {
            return;
        }
        let mode = CacheMode::from(input);
        if self.mode != mode {
            self.clear();
            self.mode = mode;
        }
        let key = CacheKey::from(input);
        match input.run_mode {
            RunMode::PerformLayout => self.store_final_layout(key, layout_output),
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
        if self.is_empty {
            return ClearState::AlreadyEmpty;
        }
        self.is_empty = true;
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
mod tests {
    use super::*;
    use taffy::{AxisStaticEdge, AxisStaticPosition, Line, NodeId, OofCandidate, Position, Rect};

    fn measure_input(width: f32) -> LayoutInput {
        LayoutInput {
            run_mode: RunMode::ComputeSize,
            sizing_mode: SizingMode::InherentSize,
            axis: RequestedAxis::Both,
            known_dimensions: Size {
                width: Some(width),
                height: None,
            },
            known_dimensions_are_definite: Size {
                width: true,
                height: true,
            },
            parent_size: Size::NONE,
            available_space: Size {
                width: AvailableSpace::MaxContent,
                height: AvailableSpace::MaxContent,
            },
            vertical_margins_are_collapsible: Line::FALSE,
        }
    }

    fn perform_layout_input(width: f32, height: f32) -> LayoutInput {
        LayoutInput {
            run_mode: RunMode::PerformLayout,
            known_dimensions: Size {
                width: Some(width),
                height: Some(height),
            },
            parent_size: Size {
                width: Some(width),
                height: Some(height),
            },
            ..measure_input(width)
        }
    }

    fn output(width: f32) -> LayoutOutput {
        LayoutOutput::from_outer_size(Size {
            width,
            height: width,
        })
    }

    fn other_modes(input: LayoutInput) -> [LayoutInput; 4] {
        [
            LayoutInput {
                sizing_mode: SizingMode::ContentSize,
                ..input
            },
            LayoutInput {
                vertical_margins_are_collapsible: Line::TRUE,
                ..input
            },
            LayoutInput {
                vertical_margins_are_collapsible: Line {
                    start: true,
                    end: false,
                },
                ..input
            },
            LayoutInput {
                vertical_margins_are_collapsible: Line {
                    start: false,
                    end: true,
                },
                ..input
            },
        ]
    }

    #[test]
    fn compact_cache_size_guard() {
        assert!(
            std::mem::size_of::<CompactLayoutCache>() <= 80,
            "CompactLayoutCache grew to {} bytes",
            std::mem::size_of::<CompactLayoutCache>(),
        );
    }

    #[test]
    fn final_layout_round_trips_without_extra_allocation_for_common_blocks() {
        let mut cache = CompactLayoutCache::new();
        assert!(cache.is_empty());

        let input = perform_layout_input(120.0, 48.0);
        let mut expected = output(120.0);
        expected.size = Size {
            width: 120.0,
            height: 48.0,
        };
        expected.baselines = Baselines {
            first: Some(14.5),
            last: Some(38.0),
        };
        expected.top_margin = CollapsibleMarginSet::from_margin(8.0);
        expected.bottom_margin = CollapsibleMarginSet::from_margin(-4.0);
        expected.margins_can_collapse_through = true;
        expected.scrollable_overflow_rect = ScrollableOverflow::new(
            Rect {
                left: -2.0,
                right: 140.0,
                top: 0.0,
                bottom: 60.0,
            },
            Point { x: true, y: false },
        );
        expected.oof_positioning_area = Some(OofPositioningArea {
            size: expected.size,
            offset: Point::ZERO,
        });

        cache.store(&input, expected.clone());
        assert!(!cache.is_empty());
        assert!(cache.extra.is_none());
        assert_eq!(cache.get(&input), Some(expected));

        assert!(matches!(cache.clear(), ClearState::Cleared));
        assert!(matches!(cache.clear(), ClearState::AlreadyEmpty));
        assert!(cache.is_empty());
        assert_eq!(cache.get(&input), None);
    }

    #[test]
    fn final_layout_round_trips_custom_oof_area_and_candidates_and_prunes_on_overwrite() {
        let mut cache = CompactLayoutCache::new();
        let input = perform_layout_input(200.0, 100.0);

        let mut candidates = OofCandidates::new();
        candidates.push(OofCandidate {
            node: NodeId::from(42_u64),
            order: 3,
            position: Position::Absolute,
            static_position: Point {
                x: AxisStaticPosition::from_edge(10.0, AxisStaticEdge::Start),
                y: AxisStaticPosition::from_edge(20.0, AxisStaticEdge::End),
            },
        });
        let mut custom = output(200.0);
        custom.oof_candidates = candidates;
        custom.oof_positioning_area = Some(OofPositioningArea {
            size: Size {
                width: 196.0,
                height: 96.0,
            },
            offset: Point { x: 2.0, y: 2.0 },
        });

        cache.store(&input, custom.clone());
        assert!(cache.extra.is_some());
        assert_eq!(cache.get(&input), Some(custom));

        let plain = output(200.0);
        cache.store(&input, plain.clone());
        assert!(cache.extra.is_none());
        assert_eq!(cache.get(&input), Some(plain));
    }

    #[test]
    fn recently_used_measure_entries_get_a_second_chance() {
        let mut cache = CompactLayoutCache::new();
        for width in 0..CACHE_SIZE {
            let width_f32 = f32::from(u16::try_from(width).expect("fits u16"));
            cache.store(&measure_input(width_f32), output(width_f32));
        }
        let overflow_width = f32::from(u16::try_from(CACHE_SIZE).expect("fits u16"));
        cache.store(&measure_input(overflow_width), output(overflow_width));

        assert_eq!(cache.get(&measure_input(1.0)), Some(output(1.0)));
        let next_width = f32::from(u16::try_from(CACHE_SIZE + 1).expect("fits u16"));
        cache.store(&measure_input(next_width), output(next_width));

        assert_eq!(cache.get(&measure_input(1.0)), Some(output(1.0)));
        assert_eq!(cache.get(&measure_input(2.0)), None);
    }

    #[test]
    fn storing_an_existing_measurement_updates_it_in_place() {
        let mut cache = CompactLayoutCache::new();
        cache.store(&measure_input(1.0), output(1.0));
        cache.store(&measure_input(2.0), output(2.0));
        cache.store(&measure_input(1.0), output(3.0));

        let populated = cache
            .extra
            .as_deref()
            .and_then(|extra| extra.measure_entries.as_deref())
            .map_or(0, |entries| entries.iter().flatten().count());
        assert_eq!(populated, 2);
        assert_eq!(cache.get(&measure_input(1.0)), Some(output(3.0)));
    }

    #[test]
    fn measurements_with_margin_collapse_metadata_are_not_cached() {
        let mut cache = CompactLayoutCache::new();

        let mut collapse_through = output(1.0);
        collapse_through.margins_can_collapse_through = true;
        cache.store(&measure_input(1.0), collapse_through);
        assert_eq!(cache.get(&measure_input(1.0)), None);
        assert!(cache.extra.is_none());

        let mut carried_margin = output(2.0);
        carried_margin.top_margin = CollapsibleMarginSet::from_margin(10.0);
        cache.store(&measure_input(2.0), carried_margin);
        assert_eq!(cache.get(&measure_input(2.0)), None);
        assert!(cache.extra.is_none());
    }

    #[test]
    fn retrieving_with_a_different_mode_misses_and_keeps_entries() {
        let mut cache = CompactLayoutCache::new();
        cache.store(&perform_layout_input(100.0, 50.0), output(1.0));
        cache.store(&measure_input(1.0), output(2.0));

        for other in other_modes(perform_layout_input(100.0, 50.0)) {
            assert_eq!(cache.get(&other), None);
        }
        for other in other_modes(measure_input(1.0)) {
            assert_eq!(cache.get(&other), None);
        }

        assert_eq!(
            cache.get(&perform_layout_input(100.0, 50.0)),
            Some(output(1.0))
        );
        assert_eq!(cache.get(&measure_input(1.0)), Some(output(2.0)));
    }

    #[test]
    fn storing_with_a_different_mode_drops_existing_entries() {
        for other in other_modes(measure_input(3.0)) {
            let mut cache = CompactLayoutCache::new();
            cache.store(&perform_layout_input(100.0, 50.0), output(1.0));
            cache.store(&measure_input(1.0), output(2.0));

            cache.store(&other, output(3.0));
            assert_eq!(cache.get(&other), Some(output(3.0)));
            assert!(!cache.has_final_entry());

            cache.store(&measure_input(4.0), output(4.0));
            assert_eq!(cache.get(&perform_layout_input(100.0, 50.0)), None);
            assert_eq!(cache.get(&measure_input(1.0)), None);
            assert_eq!(cache.get(&other), None);
            assert_eq!(cache.get(&measure_input(4.0)), Some(output(4.0)));
        }

        for other in other_modes(perform_layout_input(100.0, 50.0)) {
            let mut cache = CompactLayoutCache::new();
            cache.store(&perform_layout_input(100.0, 50.0), output(1.0));
            cache.store(&measure_input(1.0), output(2.0));

            cache.store(&other, output(3.0));
            assert_eq!(cache.get(&other), Some(output(3.0)));
            assert!(cache.extra.is_none());
            assert_eq!(cache.get(&perform_layout_input(100.0, 50.0)), None);
        }
    }

    #[test]
    fn hidden_layouts_do_not_affect_cache() {
        let mut cache = CompactLayoutCache::new();
        cache.store(&measure_input(1.0), output(1.0));
        cache.store(&LayoutInput::HIDDEN, output(2.0));
        assert_eq!(cache.get(&measure_input(1.0)), Some(output(1.0)));
    }
}
