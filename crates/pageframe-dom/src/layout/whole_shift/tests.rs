use super::{
    Edges, LAYOUT_UNITS, NEAR_LIMIT, WHOLE_LIMIT, is_whole, moved_between,
    rounds_just_below_a_half, stays,
};
use crate::layout::round::DeviceSnap;
use crate::node::AxisKeep;
use num_traits::ToPrimitive;
use taffy::{Layout, Point};

const SCALES: [f32; 4] = [0.5, 1.0, 2.0, 4.0];

fn float(units: i64) -> f32 {
    units.to_f32().expect("a test value fits f32")
}

fn whole(value: f32) -> i64 {
    value.to_i64().expect("a test value fits i64")
}

fn device(scale: f32, units: i64) -> i64 {
    let snap = DeviceSnap::new(scale);
    whole(snap.round(float(units) / (scale * LAYOUT_UNITS)) * scale)
}

fn half_up(units: i64) -> i64 {
    (units + 32).div_euclid(64)
}

fn just_below_a_half(units: i64) -> bool {
    (28..32).contains(&units.rem_euclid(64))
}

#[test]
fn only_powers_of_two_have_a_whole_unit() {
    for scale in SCALES {
        assert_eq!(
            DeviceSnap::new(scale).whole_unit(),
            Some(scale * LAYOUT_UNITS)
        );
    }
    for scale in [1.25_f32, 1.5, 1.75, 3.0, 16.0, 0.062_5] {
        assert_eq!(DeviceSnap::new(scale).whole_unit(), None, "{scale}");
    }
}

#[test]
fn whole_units_near_the_origin_round_half_up() {
    let limit = whole(NEAR_LIMIT);
    for (scale, step) in SCALES.into_iter().zip([7_usize, 1, 5, 3]) {
        for units in (1 - limit..limit).step_by(step) {
            assert_eq!(device(scale, units), half_up(units), "{scale} {units}");
        }
    }
}

#[test]
fn whole_units_far_down_round_half_up_unless_just_below_a_half() {
    let (near, limit) = (whole(NEAR_LIMIT), whole(WHOLE_LIMIT));
    let mut differing = 0;
    let mut halves = 0;
    let far = (near..limit).step_by(5).chain(limit - 200_000..limit);
    for units in far {
        if just_below_a_half(units) {
            differing += i32::from(device(1.0, units) != half_up(units));
        } else {
            assert_eq!(device(1.0, units), half_up(units), "{units}");
            halves += i32::from(units.rem_euclid(64) == 32);
        }
    }
    assert!(differing > 1000, "{differing}");
    assert!(halves > 1000, "{halves}");
}

#[test]
fn a_negative_half_far_up_does_not_round_half_up() {
    let units = -(whole(WHOLE_LIMIT) / 2 + 32);
    assert_eq!(units.rem_euclid(64), 32);
    assert_ne!(device(1.0, units), half_up(units));
}

#[test]
fn the_window_test_agrees_with_whole_number_arithmetic() {
    let limit = whole(WHOLE_LIMIT);
    let near = -70_000..70_000_i64;
    let far = (limit - 70_000..limit).chain(1 - limit..70_000 - limit);
    for units in near.chain(far) {
        assert_eq!(
            rounds_just_below_a_half(float(units)),
            just_below_a_half(units),
            "{units}"
        );
    }
}

#[test]
fn whole_means_a_whole_number_below_the_limit() {
    for units in [
        0.0_f32,
        -0.0,
        1.0,
        -1.0,
        63.0,
        4_096.0,
        8_388_607.0,
        -8_388_607.0,
    ] {
        assert!(is_whole(units), "{units}");
    }
    for units in [
        0.5_f32,
        -0.25,
        63.984_375,
        1_048_575.5,
        8_388_608.0,
        16_777_216.0,
        f32::INFINITY,
        f32::NAN,
    ] {
        assert!(!is_whole(units), "{units}");
    }
}

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: i64) -> i64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let high = i64::try_from(self.0 >> 33).expect("31 bits fit");
        high.rem_euclid(sides)
    }
}

#[test]
fn a_shift_that_stays_snaps_every_value_the_same_way() {
    let mut dice = Dice(0x5eed);
    let mut kept = [0_u32; 2];
    for round in 0..400_000 {
        let scale = SCALES[usize::try_from(dice.roll(4)).expect("an index")];
        let unit = scale * LAYOUT_UNITS;
        let spread = [2_000_i64, 200_000, 1_500_000, 9_000_000][round % 4];
        let from = dice.roll(2 * spread) - spread / 4;
        let pixels = dice.roll(4_001) - 2_000;
        let to = if round % 16 == 0 {
            from + dice.roll(129) - 64
        } else {
            from + pixels * 64
        };
        let offsets: Vec<i64> = (0..6)
            .map(|_| dice.roll(40_001) - 20_000)
            .chain([0])
            .collect();
        let reach = float(offsets.iter().map(|offset| offset.abs()).max().unwrap_or(0));
        let clear = !offsets
            .iter()
            .any(|offset| just_below_a_half(from + offset));
        let keep = AxisKeep { reach, clear };
        if !stays(keep, Some(unit), float(from) / unit, float(to) / unit) {
            continue;
        }
        kept[usize::from(float(from.abs().max(to.abs())) + reach >= NEAR_LIMIT)] += 1;
        assert_eq!((to - from).rem_euclid(64), 0, "{from} {to}");
        for offset in offsets.iter().copied() {
            assert_eq!(
                device(scale, to + offset) - device(scale, from + offset),
                (to - from) / 64,
                "scale {scale} from {from} to {to} offset {offset}"
            );
        }
    }
    assert!(kept[0] > 10_000 && kept[1] > 10_000, "{kept:?}");
}

#[test]
fn a_shift_needs_whole_pixels_whole_units_and_a_known_reach() {
    let keep = AxisKeep {
        reach: 640.0,
        clear: true,
    };
    let unit = Some(LAYOUT_UNITS);
    assert!(stays(keep, unit, 10.0, 13.0));
    assert!(stays(keep, None, 10.0, 10.0));
    assert!(stays(AxisKeep::UNKNOWN, unit, 10.5, 10.5));
    assert!(!stays(keep, unit, f32::NAN, f32::NAN));
    assert!(!stays(keep, None, 10.0, 13.0));
    assert!(!stays(keep, unit, 10.0, 13.5));
    assert!(!stays(keep, unit, 10.003, 13.003));
    assert!(!stays(AxisKeep::UNKNOWN, unit, 10.0, 13.0));
    let far = 20_000.0;
    assert!(stays(keep, unit, far, far + 3.0));
    let unclear = AxisKeep {
        clear: false,
        ..keep
    };
    assert!(!stays(unclear, unit, far, far + 3.0));
    assert!(!stays(keep, unit, -far, 3.0 - far));
    assert!(!stays(keep, unit, 140_000.0, 140_003.0));
}

fn edges(at: f32, extent: f32) -> Edges {
    Edges {
        parent: 4.0,
        offset: at - 4.0,
        at,
        extent,
        border: [1.0, 2.0],
        padding: [0.5, 0.25],
        overflow: [0.0, extent],
    }
}

#[test]
fn a_box_is_exact_when_every_edge_is_a_whole_unit() {
    let keep = edges(12.5, 100.0).keep(LAYOUT_UNITS);
    assert!(keep.is_exact() && keep.clear);
    assert!(keep.reach >= 100.0 * LAYOUT_UNITS);
    assert!(!edges(12.5, 100.003).keep(LAYOUT_UNITS).is_exact());
    assert!(!edges(12.503, 100.0).keep(LAYOUT_UNITS).is_exact());
    let below_a_half = edges(12.0, 100.0 + 30.0 / 64.0).keep(LAYOUT_UNITS);
    assert!(below_a_half.is_exact() && !below_a_half.clear);
    assert!(edges(12.5, 100.0).keep(2.0 * LAYOUT_UNITS).is_exact());
    assert!(
        !edges(12.0, 100.0 + 1.0 / 64.0)
            .keep(LAYOUT_UNITS / 2.0)
            .is_exact()
    );
}

#[test]
fn placing_the_same_layout_again_is_not_a_move() {
    let mut layout = Layout::new();
    layout.location = Point { x: 3.0, y: 40.0 };
    layout.size.width = 120.0;
    assert_eq!(moved_between(&layout, &layout), None);
    let mut lower = layout;
    lower.location.y = 43.0;
    assert_eq!(
        moved_between(&layout, &lower),
        Some(Point { x: false, y: true })
    );
    let mut wider = layout;
    wider.size.width = 121.0;
    assert_eq!(
        moved_between(&layout, &wider),
        Some(Point { x: true, y: true })
    );
    let mut padded = layout;
    padded.padding.top = 2.0;
    assert_eq!(
        moved_between(&layout, &padded),
        Some(Point { x: false, y: false })
    );
    let mut signed = layout;
    signed.margin.left = -0.0;
    assert_eq!(
        moved_between(&layout, &signed),
        Some(Point { x: false, y: false })
    );
}
