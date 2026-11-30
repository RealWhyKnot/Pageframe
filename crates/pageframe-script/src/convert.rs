use num_traits::{Bounded, NumCast, ToPrimitive, Zero};

pub(crate) fn saturate<Target: Bounded + NumCast + Zero>(value: f64) -> Target {
    Target::from(value).unwrap_or_else(|| {
        if value.is_nan() {
            Target::zero()
        } else if value > 0.0 {
            Target::max_value()
        } else {
            Target::min_value()
        }
    })
}

pub(crate) fn to_f64<Source: ToPrimitive + Copy>(value: Source) -> f64 {
    value.to_f64().unwrap_or(f64::NAN)
}

pub(crate) fn to_f32<Source: ToPrimitive + Copy>(value: Source) -> f32 {
    value.to_f32().unwrap_or(f32::NAN)
}

#[cfg(test)]
mod tests {
    use super::{saturate, to_f32, to_f64};

    #[test]
    fn saturate_matches_float_to_integer_casts() {
        assert_eq!(saturate::<u32>(f64::NAN), 0);
        assert_eq!(saturate::<u32>(-3.5), 0);
        assert_eq!(saturate::<u32>(-0.5), 0);
        assert_eq!(saturate::<u32>(7.9), 7);
        assert_eq!(saturate::<u32>(1e12), u32::MAX);
        assert_eq!(saturate::<i64>(-1e300), i64::MIN);
        assert_eq!(saturate::<i64>(1e300), i64::MAX);
        assert_eq!(saturate::<i64>(-2.7), -2);
        assert_eq!(saturate::<u8>(f64::INFINITY), u8::MAX);
        assert_eq!(saturate::<usize>(f64::NEG_INFINITY), 0);
    }

    #[test]
    fn float_conversions_keep_values() {
        assert_eq!(to_f64(u64::MAX).to_bits(), 2.0_f64.powi(64).to_bits());
        assert_eq!(to_f64(42_usize).to_bits(), 42.0_f64.to_bits());
        assert_eq!(to_f32(1.5_f64).to_bits(), 1.5_f32.to_bits());
        assert_eq!(to_f32(16_777_217_u32).to_bits(), 16_777_216.0_f32.to_bits());
        assert!(to_f32(f64::NAN).is_nan());
        assert_eq!(to_f32(f64::MAX).to_bits(), f32::INFINITY.to_bits());
    }
}
