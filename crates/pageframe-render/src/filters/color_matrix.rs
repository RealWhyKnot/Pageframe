// Copyright 2025 the Vello Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

pub mod color_transformation {
    const LUMA_R: f32 = 0.213;
    const LUMA_G: f32 = 0.715;
    const LUMA_B: f32 = 0.072;

    #[derive(Debug, Clone, PartialEq)]
    pub struct ColorMatrix(pub [f32; 20]);

    impl ColorMatrix {
        #[must_use]
        pub const fn opacity(amount: f32) -> Self {
            Self([
                1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0,
                0.0, 0.0, amount, 0.0,
            ])
        }

        #[must_use]
        pub fn invert(amount: f32) -> Self {
            let slope = 1.0 - 2.0 * amount;
            Self([
                slope, 0.0, 0.0, 0.0, amount, 0.0, slope, 0.0, 0.0, amount, 0.0, 0.0, slope, 0.0,
                amount, 0.0, 0.0, 0.0, 1.0, 0.0,
            ])
        }

        #[must_use]
        pub const fn brightness(amount: f32) -> Self {
            Self([
                amount, 0.0, 0.0, 0.0, 0.0, 0.0, amount, 0.0, 0.0, 0.0, 0.0, 0.0, amount, 0.0, 0.0,
                0.0, 0.0, 0.0, 1.0, 0.0,
            ])
        }

        #[must_use]
        pub fn contrast(amount: f32) -> Self {
            let intercept = 0.5 - 0.5 * amount;
            Self([
                amount, 0.0, 0.0, 0.0, intercept, 0.0, amount, 0.0, 0.0, intercept, 0.0, 0.0,
                amount, 0.0, intercept, 0.0, 0.0, 0.0, 1.0, 0.0,
            ])
        }

        #[must_use]
        pub fn hue_rotate(angle_radians: f32) -> Self {
            let sin = angle_radians.sin();
            let cos = angle_radians.cos();

            Self([
                LUMA_R + cos * (1.0 - LUMA_R) - sin * LUMA_R,
                LUMA_G - cos * LUMA_G - sin * LUMA_G,
                LUMA_B - cos * LUMA_B + sin * (1.0 - LUMA_B),
                0.0,
                0.0,
                LUMA_R - cos * LUMA_R + sin * 0.143,
                LUMA_G + cos * (1.0 - LUMA_G) + sin * 0.140,
                LUMA_B - cos * LUMA_B - sin * 0.283,
                0.0,
                0.0,
                LUMA_R - cos * LUMA_R - sin * (1.0 - LUMA_R),
                LUMA_G - cos * LUMA_G + sin * LUMA_G,
                LUMA_B + cos * (1.0 - LUMA_B) + sin * LUMA_B,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                0.0,
            ])
        }

        #[must_use]
        pub fn saturate(amount: f32) -> Self {
            Self([
                LUMA_R + amount * (1.0 - LUMA_R),
                LUMA_G - amount * LUMA_G,
                LUMA_B - amount * LUMA_B,
                0.0,
                0.0,
                LUMA_R - amount * LUMA_R,
                LUMA_G + amount * (1.0 - LUMA_G),
                LUMA_B - amount * LUMA_B,
                0.0,
                0.0,
                LUMA_R - amount * LUMA_R,
                LUMA_G - amount * LUMA_G,
                LUMA_B + amount * (1.0 - LUMA_B),
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                0.0,
            ])
        }

        #[must_use]
        pub fn sepia(amount: f32) -> Self {
            Self([
                0.393 + 0.607 * (1.0 - amount),
                0.769 - 0.769 * (1.0 - amount),
                0.189 - 0.189 * (1.0 - amount),
                0.0,
                0.0,
                0.349 - 0.349 * (1.0 - amount),
                0.686 + 0.314 * (1.0 - amount),
                0.168 - 0.168 * (1.0 - amount),
                0.0,
                0.0,
                0.272 - 0.272 * (1.0 - amount),
                0.534 - 0.534 * (1.0 - amount),
                0.131 + 0.869 * (1.0 - amount),
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                0.0,
            ])
        }

        #[must_use]
        pub fn grayscale(amount: f32) -> Self {
            Self([
                0.2126 + 0.7874 * (1.0 - amount),
                0.7152 - 0.7152 * (1.0 - amount),
                0.0722 - 0.0722 * (1.0 - amount),
                0.0,
                0.0,
                0.2126 - 0.2126 * (1.0 - amount),
                0.7152 + 0.2848 * (1.0 - amount),
                0.0722 - 0.0722 * (1.0 - amount),
                0.0,
                0.0,
                0.2126 - 0.2126 * (1.0 - amount),
                0.7152 - 0.7152 * (1.0 - amount),
                0.0722 + 0.9278 * (1.0 - amount),
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                0.0,
            ])
        }

        pub const IDENTITY: Self = Self([
            1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0,
        ]);

        pub const ALPHA_TO_BLACK: Self = Self([
            0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0,
        ]);
    }
}

#[cfg(test)]
mod css_color_matrix_tests {
    use super::color_transformation::ColorMatrix;
    use crate::filters::FilterEffect;

    const EPSILON: f32 = 1e-6;

    const COLORS: [[f32; 4]; 5] = [
        [0.0, 0.0, 0.0, 1.0],
        [1.0, 1.0, 1.0, 1.0],
        [0.2, 0.5, 0.8, 1.0],
        [0.9, 0.1, 0.4, 0.5],
        [0.3, 0.7, 0.0, 0.0],
    ];

    fn apply(matrix: &ColorMatrix, color: [f32; 4]) -> [f32; 4] {
        let coeffs = &matrix.0;
        let [red, green, blue, alpha] = color;
        std::array::from_fn(|row| {
            let row_slice = &coeffs[row * 5..row * 5 + 5];
            row_slice[0] * red
                + row_slice[1] * green
                + row_slice[2] * blue
                + row_slice[3] * alpha
                + row_slice[4]
        })
    }

    fn check(matrix: &ColorMatrix, expected: impl Fn([f32; 4]) -> [f32; 4]) {
        for color in COLORS {
            let actual = apply(matrix, color);
            let expected = expected(color);
            for (actual_ch, expected_ch) in actual.iter().zip(expected) {
                assert!(
                    (actual_ch - expected_ch).abs() < EPSILON,
                    "input {color:?}: got {actual:?}, expected {expected:?}"
                );
            }
        }
    }

    #[test]
    fn brightness_matches_spec() {
        for amount in [0.0, 0.3, 1.0, 1.5, 2.0] {
            check(
                &ColorMatrix::brightness(amount),
                |[red, green, blue, alpha]| [amount * red, amount * green, amount * blue, alpha],
            );
        }
    }

    #[test]
    fn contrast_matches_spec() {
        for amount in [0.0, 0.3, 1.0, 1.5, 2.0] {
            let map = |channel: f32| amount * channel + 0.5 - 0.5 * amount;
            check(
                &ColorMatrix::contrast(amount),
                |[red, green, blue, alpha]| [map(red), map(green), map(blue), alpha],
            );
        }
    }

    #[test]
    fn invert_matches_spec() {
        for amount in [0.0, 0.3, 0.5, 1.0] {
            let map = |channel: f32| amount + (1.0 - 2.0 * amount) * channel;
            check(&ColorMatrix::invert(amount), |[red, green, blue, alpha]| {
                [map(red), map(green), map(blue), alpha]
            });
        }
    }

    #[test]
    fn opacity_matches_spec() {
        for amount in [0.0, 0.3, 1.0] {
            check(
                &ColorMatrix::opacity(amount),
                |[red, green, blue, alpha]| [red, green, blue, amount * alpha],
            );
        }
    }

    #[test]
    fn identity_values_produce_identity_matrix() {
        assert_eq!(ColorMatrix::brightness(1.0), ColorMatrix::IDENTITY);
        assert_eq!(ColorMatrix::contrast(1.0), ColorMatrix::IDENTITY);
        assert_eq!(ColorMatrix::invert(0.0), ColorMatrix::IDENTITY);
        assert_eq!(ColorMatrix::opacity(1.0), ColorMatrix::IDENTITY);
    }

    #[test]
    fn css_filter_effects_lower_to_color_matrix() {
        assert_eq!(
            FilterEffect::brightness(1.5),
            FilterEffect::ColorMatrix(ColorMatrix::brightness(1.5))
        );
        assert_eq!(
            FilterEffect::contrast(1.5),
            FilterEffect::ColorMatrix(ColorMatrix::contrast(1.5))
        );
        assert_eq!(
            FilterEffect::invert(0.3),
            FilterEffect::ColorMatrix(ColorMatrix::invert(0.3))
        );
        assert_eq!(
            FilterEffect::opacity(0.3),
            FilterEffect::ColorMatrix(ColorMatrix::opacity(0.3))
        );
    }
}
