// Copyright (c) DioxusLabs and the anyrender contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use kurbo::Affine;
use num_traits::ToPrimitive as _;

use crate::baseline::hinted_baseline;

#[derive(Clone, Copy)]
pub(super) struct GlyphOriginSnap {
    scale_x: f64,
    offset_x: f64,
    positions_per_px: f64,
    round_x: f64,
    snap_y: Option<(f64, f64)>,
    hinted_y: Option<(f64, f64)>,
    lift_y: f64,
}

impl GlyphOriginSnap {
    pub(super) fn new(
        transform: Affine,
        font_size: f32,
        embolden: kurbo::Vec2,
        hint: bool,
    ) -> Option<Self> {
        if cfg!(any(target_os = "macos", target_os = "ios")) {
            Self::core_graphics(transform, font_size, embolden)
        } else {
            Self::skia(transform, hint)
        }
    }

    fn skia(transform: Affine, hint: bool) -> Option<Self> {
        let [scale_x, skew_y, skew_x, scale_y, tx, ty] = transform.as_coeffs();
        if skew_y != 0.0 || skew_x != 0.0 || scale_x <= 0.0 {
            return None;
        }
        Some(Self {
            scale_x,
            offset_x: tx,
            positions_per_px: 4.0,
            round_x: 0.5,
            snap_y: None,
            hinted_y: (hint && scale_y.to_bits() == scale_x.to_bits()).then_some((scale_y, ty)),
            lift_y: 0.0,
        })
    }

    fn core_graphics(transform: Affine, font_size: f32, embolden: kurbo::Vec2) -> Option<Self> {
        let [scale_x, skew_y, skew_x, scale_y, tx, ty] = transform.as_coeffs();
        let ppem = f64::from(font_size) * scale_y.abs();
        if skew_y != 0.0 || skew_x != 0.0 || scale_x <= 0.0 || !ppem.is_finite() || ppem <= 0.0 {
            return None;
        }
        Some(Self {
            scale_x,
            offset_x: tx,
            positions_per_px: (100.0 / (3.0 * ppem)).ceil().min(5.0),
            round_x: 0.0,
            snap_y: Some((scale_y, ty)),
            hinted_y: None,
            lift_y: embolden.y * scale_y.signum(),
        })
    }

    pub(super) fn snap_x(self, pos_x: f32) -> f32 {
        let device_x = self.scale_x * f64::from(pos_x) + self.offset_x;
        let snapped =
            (device_x * self.positions_per_px + self.round_x).floor() / self.positions_per_px;
        ((snapped - self.offset_x) / self.scale_x)
            .to_f32()
            .unwrap_or(pos_x)
    }

    pub(super) fn snap_y(self, pos_y: f32) -> f32 {
        let mut coord_y = f64::from(pos_y);
        if let Some((scale_y, offset_y)) = self.snap_y {
            let snapped = (scale_y * coord_y + offset_y - 1.0 / 1024.0).ceil();
            coord_y = (snapped - offset_y) / scale_y;
        }
        if let Some((scale_y, offset_y)) = self.hinted_y {
            let whole = hinted_baseline(scale_y * coord_y + offset_y);
            coord_y = (whole - offset_y) / scale_y;
        }
        (coord_y - self.lift_y).to_f32().unwrap_or(pos_y)
    }
}

#[cfg(test)]
mod glyph_origin_snap_tests {
    use super::GlyphOriginSnap;
    use kurbo::Affine;

    fn snapped_device_x(transform: Affine, font_size: f32, pos_x: f32) -> f64 {
        let snap = GlyphOriginSnap::core_graphics(transform, font_size, kurbo::Vec2::ZERO).unwrap();
        transform.as_coeffs()[0] * f64::from(snap.snap_x(pos_x)) + transform.as_coeffs()[4]
    }

    #[test]
    fn grid_depends_on_device_ppem() {
        for (ppem, step) in [
            (8.0, 0.2),
            (11.0, 0.25),
            (12.0, 1.0 / 3.0),
            (16.0, 1.0 / 3.0),
            (17.0, 0.5),
            (33.0, 0.5),
            (34.0, 1.0),
            (72.0, 1.0),
        ] {
            let snap =
                GlyphOriginSnap::core_graphics(Affine::IDENTITY, ppem, kurbo::Vec2::ZERO).unwrap();
            assert_eq!(snap.positions_per_px, (1.0f64 / step).round(), "{ppem}ppem");
        }
    }

    #[test]
    fn floors_device_x() {
        assert_eq!(snapped_device_x(Affine::IDENTITY, 11.0, 10.7), 10.5);
        assert_eq!(snapped_device_x(Affine::IDENTITY, 16.0, 10.3), 10.0);
        assert_eq!(snapped_device_x(Affine::IDENTITY, 40.0, 10.9), 10.0);
        let transform = Affine::translate((3.0, 0.0)) * Affine::scale(2.0);
        assert!((snapped_device_x(transform, 8.0, 5.2) - 13.333_333).abs() < 1e-4);
    }

    #[test]
    fn rounds_device_x_to_quarter_px_for_skia() {
        let device_x = |transform: Affine, pos_x: f32| {
            let snap = GlyphOriginSnap::skia(transform, false).unwrap();
            transform.as_coeffs()[0] * f64::from(snap.snap_x(pos_x)) + transform.as_coeffs()[4]
        };
        assert_eq!(device_x(Affine::IDENTITY, 10.1), 10.0);
        assert_eq!(device_x(Affine::IDENTITY, 10.2), 10.25);
        assert_eq!(device_x(Affine::IDENTITY, 10.9), 11.0);
        let transform = Affine::translate((3.0, 0.0)) * Affine::scale(2.0);
        assert_eq!(device_x(transform, 5.2), 13.5);
        assert!(GlyphOriginSnap::skia(Affine::rotate(0.5), true).is_none());
    }

    #[test]
    fn snaps_device_y_down_to_whole_px() {
        let device_y = |transform: Affine, pos_y: f32| {
            let snap = GlyphOriginSnap::core_graphics(transform, 16.0, kurbo::Vec2::ZERO).unwrap();
            transform.as_coeffs()[3] * f64::from(snap.snap_y(pos_y)) + transform.as_coeffs()[5]
        };
        assert_eq!(device_y(Affine::IDENTITY, 10.0), 10.0);
        assert_eq!(device_y(Affine::IDENTITY, 10.0005), 10.0);
        assert_eq!(device_y(Affine::IDENTITY, 10.1), 11.0);
        assert_eq!(device_y(Affine::IDENTITY, 10.9), 11.0);
        assert!((device_y(Affine::scale(1.5), 7.0) - 11.0).abs() < 1e-6);
        let transform = Affine::translate((0.0, 0.25)) * Affine::scale(2.0);
        assert!((device_y(transform, 5.0) - 11.0).abs() < 1e-6);
        let snap = GlyphOriginSnap::skia(Affine::IDENTITY, false).unwrap();
        assert_eq!(snap.snap_y(10.3), 10.3);
    }

    #[test]
    fn rounds_hinted_device_y_from_whole_layout_units_for_skia() {
        let device_y = |offset: f64, pos_y: f32| {
            let transform = Affine::translate((0.0, offset));
            let snap = GlyphOriginSnap::skia(transform, true).unwrap();
            (f64::from(snap.snap_y(pos_y)) + offset).round()
        };
        assert_eq!(device_y(110.499_999_046_325_68, 23.0), 134.0);
        assert_eq!(device_y(110.5, 23.0), 134.0);
        assert_eq!(device_y(110.48, 23.0), 133.0);
        assert_eq!(device_y(110.0, 23.4), 133.0);
        assert_eq!(device_y(-110.5, -23.0), -133.0);
        let unhinted = GlyphOriginSnap::skia(Affine::translate((0.0, 110.4)), false).unwrap();
        assert_eq!(unhinted.snap_y(23.0), 23.0);
        let stretched = Affine::translate((0.0, 110.4)) * Affine::scale_non_uniform(1.0, 2.0);
        let unhinted = GlyphOriginSnap::skia(stretched, true).unwrap();
        assert_eq!(unhinted.snap_y(23.0), 23.0);
    }

    #[test]
    fn raises_emboldened_glyphs_by_vertical_embolden() {
        let embolden = kurbo::Vec2::new(0.1, 0.3);
        let snap = GlyphOriginSnap::core_graphics(Affine::IDENTITY, 16.0, embolden).unwrap();
        assert!((snap.snap_y(10.0) - 9.7).abs() < 1e-6);
        let snap = GlyphOriginSnap::core_graphics(Affine::scale(2.0), 8.0, embolden).unwrap();
        assert!((snap.snap_y(10.0) - 9.7).abs() < 1e-6);
        let snap = GlyphOriginSnap::core_graphics(Affine::IDENTITY, 16.0, kurbo::Vec2::ZERO);
        assert_eq!(snap.unwrap().snap_y(10.0), 10.0);
    }

    #[test]
    fn skips_rotated_runs() {
        assert!(
            GlyphOriginSnap::core_graphics(Affine::rotate(0.3), 16.0, kurbo::Vec2::ZERO).is_none()
        );
    }
}
