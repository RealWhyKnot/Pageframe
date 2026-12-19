use taffy::Point;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AxisKeep {
    pub reach: f32,
    pub clear: bool,
}

impl AxisKeep {
    pub const UNKNOWN: Self = Self {
        reach: f32::INFINITY,
        clear: false,
    };

    #[must_use]
    pub fn is_exact(self) -> bool {
        self.reach.is_finite()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapKeep(u16);

impl SnapKeep {
    pub const UNKNOWN: Self = Self(Self::CLASSES);

    const CLASS_BITS: u32 = 5;
    const UNKNOWN_CLASS: u32 = (1 << Self::CLASS_BITS) - 1;
    const CLASSES: u16 = (1 << (2 * Self::CLASS_BITS)) - 1;
    const CLEAR_X: u16 = 1 << 10;
    const CLEAR_Y: u16 = 1 << 11;
    const PLACED: u16 = 1 << 12;
    const MOVED_X: u16 = 1 << 13;
    const MOVED_Y: u16 = 1 << 14;
    const EXPONENT_BIAS: u32 = 126;
    const LARGEST_CLASS: u32 = 24;

    #[must_use]
    pub fn new(across: AxisKeep, down: AxisKeep) -> Self {
        let classes = Self::class(across.reach) | (Self::class(down.reach) << Self::CLASS_BITS);
        let mut bits = u16::try_from(classes).unwrap_or(Self::CLASSES);
        if across.clear {
            bits |= Self::CLEAR_X;
        }
        if down.clear {
            bits |= Self::CLEAR_Y;
        }
        Self(bits)
    }

    fn class(reach: f32) -> u32 {
        if reach.is_nan() || reach < 0.0 {
            return Self::UNKNOWN_CLASS;
        }
        if reach < 1.0 {
            return 0;
        }
        (reach.to_bits() >> 23)
            .checked_sub(Self::EXPONENT_BIAS)
            .filter(|class| *class <= Self::LARGEST_CLASS)
            .unwrap_or(Self::UNKNOWN_CLASS)
    }

    fn axis(class: u32, clear: bool) -> AxisKeep {
        if class > Self::LARGEST_CLASS {
            return AxisKeep::UNKNOWN;
        }
        AxisKeep {
            reach: f32::from_bits((class + Self::EXPONENT_BIAS + 1) << 23),
            clear,
        }
    }

    #[must_use]
    pub fn across(self) -> AxisKeep {
        let class = u32::from(self.0) & Self::UNKNOWN_CLASS;
        Self::axis(class, self.0 & Self::CLEAR_X != 0)
    }

    #[must_use]
    pub fn down(self) -> AxisKeep {
        let class = (u32::from(self.0) >> Self::CLASS_BITS) & Self::UNKNOWN_CLASS;
        Self::axis(class, self.0 & Self::CLEAR_Y != 0)
    }

    #[must_use]
    pub fn is_placed(self) -> bool {
        self.0 & Self::PLACED != 0
    }

    #[must_use]
    pub fn moved(self) -> Point<bool> {
        Point {
            x: self.0 & Self::MOVED_X != 0,
            y: self.0 & Self::MOVED_Y != 0,
        }
    }

    pub fn place(&mut self, moved: Point<bool>) {
        self.0 |= Self::PLACED;
        if moved.x {
            self.0 |= Self::MOVED_X;
        }
        if moved.y {
            self.0 |= Self::MOVED_Y;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AxisKeep, SnapKeep};
    use taffy::Point;

    fn exact(reach: f32) -> AxisKeep {
        AxisKeep { reach, clear: true }
    }

    #[test]
    fn a_stored_reach_is_never_below_the_reach_it_was_given() {
        for reach in [
            0.0_f32,
            0.5,
            1.0,
            1.5,
            63.0,
            64.0,
            4096.0,
            8_388_607.0,
            16_777_215.0,
        ] {
            let kept = SnapKeep::new(exact(reach), AxisKeep::UNKNOWN);
            let across = kept.across();
            assert!(across.is_exact() && across.clear, "{reach}");
            assert!(across.reach > reach, "{reach}: {}", across.reach);
            assert!(
                across.reach <= (reach * 2.0).max(1.0),
                "{reach}: {}",
                across.reach
            );
            assert_eq!(kept.down(), AxisKeep::UNKNOWN);
        }
    }

    #[test]
    fn a_reach_beyond_the_largest_class_or_not_a_number_is_unknown() {
        for reach in [16_777_216.0_f32, f32::INFINITY, f32::NAN, -1.0] {
            let kept = SnapKeep::new(exact(4.0), exact(reach));
            assert_eq!(kept.down(), AxisKeep::UNKNOWN, "{reach}");
            assert!(kept.across().is_exact(), "{reach}");
        }
        assert_eq!(SnapKeep::UNKNOWN.across(), AxisKeep::UNKNOWN);
        assert_eq!(SnapKeep::UNKNOWN.down(), AxisKeep::UNKNOWN);
        assert!(!SnapKeep::UNKNOWN.is_placed());
    }

    #[test]
    fn placing_keeps_what_was_known_and_adds_up_moves() {
        let mut kept = SnapKeep::new(
            exact(3.0),
            AxisKeep {
                reach: 70.0,
                clear: false,
            },
        );
        let before = (kept.across(), kept.down());
        assert!(!kept.is_placed());
        kept.place(Point { x: false, y: true });
        assert!(kept.is_placed());
        assert_eq!(kept.moved(), Point { x: false, y: true });
        kept.place(Point { x: true, y: false });
        assert_eq!(kept.moved(), Point { x: true, y: true });
        assert_eq!((kept.across(), kept.down()), before);
    }
}
