use color::{AlphaColor, DynamicColor, Srgb};
use pageframe_dom::CopyStyleGetters as _;
use style::color::AbsoluteColor;
use style::properties::ComputedValues;
use style::values::computed::{BorderStyle, Color as CssColor};
use style::values::specified::box_::{DisplayInside, DisplayOutside};

pub(crate) type Color = AlphaColor<Srgb>;

const BEVELED_CURRENT_COLOR: u8 = 238;

pub(crate) fn border_side_color(
    style: &ComputedValues,
    color: &CssColor,
    line: BorderStyle,
) -> Color {
    let beveled = matches!(
        line,
        BorderStyle::Inset | BorderStyle::Outset | BorderStyle::Groove | BorderStyle::Ridge
    );
    let display = style.clone_display();
    let in_table = display.outside() == DisplayOutside::TableCaption
        || matches!(
            display.inside(),
            DisplayInside::Table | DisplayInside::TableCell
        );
    let current_color = if beveled && !in_table {
        let gray = BEVELED_CURRENT_COLOR;
        AbsoluteColor::srgb_legacy(gray, gray, gray, 1.0)
    } else {
        style.clone_color()
    };
    color.resolve_to_absolute(&current_color).as_srgb_color()
}

pub(crate) trait ToColorColor {
    /// Converts a color into the `AlphaColor<Srgb>` type from the `color` crate
    fn as_srgb_color(&self) -> Color;

    /// Converts a color into the `DynamicColor` type from the `color` crate
    fn as_dynamic_color(&self) -> DynamicColor;
}
impl ToColorColor for AbsoluteColor {
    fn as_srgb_color(&self) -> Color {
        Color::new(
            *self
                .to_color_space(style::color::ColorSpace::Srgb)
                .raw_components(),
        )
    }

    fn as_dynamic_color(&self) -> DynamicColor {
        DynamicColor::from_alpha_color(self.as_srgb_color())
    }
}

/// The WCAG contrast ratio (>= 1) between two colours, matching Chrome's
/// `color_utils::GetContrastRatio`.
pub(crate) fn contrast_ratio(first: Color, second: Color) -> f32 {
    // `relative_luminance` is defined on `OpaqueColor`; discard the alpha (which
    // it ignores anyway) with `split`.
    let lum_first = first.split().0.relative_luminance() + 0.05;
    let lum_second = second.split().0.relative_luminance() + 0.05;
    if lum_first > lum_second {
        lum_first / lum_second
    } else {
        lum_second / lum_first
    }
}

/// Blend `color` towards black or white (whichever has contrast headroom)
/// just far enough to reach `target` contrast with the original, so the
/// result is visibly distinct for any input. Transparent colours pass
/// through unchanged; alpha is preserved.
#[cfg(feature = "scrollbars")]
pub(crate) fn blend_for_contrast(color: Color, target: f32) -> Color {
    let alpha = color.components[3];
    if alpha == 0.0 {
        return color;
    }
    let white = Color::new([1.0, 1.0, 1.0, alpha]);
    let black = Color::new([0.0, 0.0, 0.0, alpha]);
    let pole = if contrast_ratio(color, white) >= contrast_ratio(color, black) {
        white
    } else {
        black
    };
    // Contrast grows monotonically towards the pole: bisect the blend
    // fraction to land just past the target ratio.
    let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
    for _ in 0..8 {
        let mid = f32::midpoint(lo, hi);
        if contrast_ratio(color, color.lerp_rect(pole, mid)) < target {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    color.lerp_rect(pole, hi)
}
