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
fn clearing_final_layout_keeps_measure_entries() {
    let mut cache = CompactLayoutCache::new();
    cache.store(&perform_layout_input(100.0, 50.0), output(1.0));
    cache.store(&measure_input(1.0), output(2.0));
    assert!(cache.has_final_entry());

    cache.clear_final_layout();
    assert!(!cache.has_final_entry());
    assert_eq!(cache.get(&perform_layout_input(100.0, 50.0)), None);
    assert_eq!(cache.get(&measure_input(1.0)), Some(output(2.0)));

    cache.store(&perform_layout_input(100.0, 50.0), output(3.0));
    assert_eq!(
        cache.get(&perform_layout_input(100.0, 50.0)),
        Some(output(3.0))
    );
}

#[test]
fn hidden_layouts_do_not_affect_cache() {
    let mut cache = CompactLayoutCache::new();
    cache.store(&measure_input(1.0), output(1.0));
    cache.store(&LayoutInput::HIDDEN, output(2.0));
    assert_eq!(cache.get(&measure_input(1.0)), Some(output(1.0)));
}
