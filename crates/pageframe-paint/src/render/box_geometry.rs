use super::table_borders;
use crate::kurbo_css::{CssBox, NonUniformRoundedRectRadii};
use crate::text::LineEllipsis;
use kurbo::{Affine, Insets, Rect, Size, Vec2};
use num_traits::ToPrimitive as _;
use style::properties::ComputedValues;
use style::values::computed::{BorderCornerRadius, CSSPixelLength};
use taffy::Layout;

pub(super) fn convert_rect(rect: &parley::BoundingBox) -> kurbo::Rect {
    peniko::kurbo::Rect::new(rect.x0, rect.y0, rect.x1, rect.y1)
}

pub(super) fn whole_device_px(width: f64) -> f64 {
    let whole = width.round();
    if (width - whole).abs() < 1e-3 {
        whole
    } else {
        width
    }
}

pub(super) fn snap_span(start: f64, length: f64) -> (f64, f64) {
    let snapped = start.round();
    (snapped, (start + length).round() - snapped)
}

pub(super) fn whole_px_extent(length: f64) -> u32 {
    whole_device_px(length).floor().to_u32().unwrap_or(0)
}

pub(super) fn insets_from_taffy_rect(input: taffy::Rect<f64>) -> Insets {
    Insets {
        x0: input.left,
        y0: input.top,
        x1: input.right,
        y1: input.bottom,
    }
}

pub(super) fn line_ellipsis(
    computed: &ComputedValues,
    layout: &parley::Layout<pageframe_dom::node::TextBrush>,
    width: f32,
    inherited_line: Option<usize>,
) -> (usize, Option<LineEllipsis>) {
    let clamped_lines = pageframe_dom::util::clamped_line_count(computed, layout);
    let on_overflow = matches!(
        computed.get_text().text_overflow.second,
        style::values::specified::text::TextOverflowSide::Ellipsis
    ) && computed.get_box().overflow_x
        != style::values::computed::Overflow::Visible;
    let on_line = clamped_lines.map(|lines| lines - 1).or(inherited_line);
    let ellipsis = (on_overflow || on_line.is_some()).then(|| LineEllipsis {
        width,
        on_overflow,
        on_line,
        rtl: computed.get_inherited_box().direction == style::computed_values::direction::T::Rtl,
    });
    let visible_lines = clamped_lines
        .filter(|_| pageframe_dom::util::clamp_hides_lines(computed))
        .unwrap_or(usize::MAX);
    (visible_lines, ellipsis)
}

pub(super) fn has_corner_radius(style: &ComputedValues) -> bool {
    let border = style.get_border();
    [
        &border.border_top_left_radius,
        &border.border_top_right_radius,
        &border.border_bottom_right_radius,
        &border.border_bottom_left_radius,
    ]
    .iter()
    .any(|radius| {
        !style::Zero::is_zero(&radius.0.width.0) && !style::Zero::is_zero(&radius.0.height.0)
    })
}

pub(super) fn pixel_phase(transform: Affine) -> Option<f64> {
    let [scale_x, skew_y, skew_x, scale_y, _, ty] = transform.as_coeffs();
    ((scale_x - 1.0).abs() < f64::EPSILON
        && skew_y == 0.0
        && skew_x == 0.0
        && (scale_y - 1.0).abs() < f64::EPSILON)
        .then(|| ty - ty.floor())
}

pub(super) fn snap_vertical_baseline(transform: Affine, base: Affine) -> Affine {
    let [_, base_b, base_c, ..] = base.as_coeffs();
    if base_b != 0.0 || base_c != 0.0 {
        return transform;
    }
    let mut coeffs = transform.as_coeffs();
    coeffs[4] = coeffs[4].round();
    Affine::new(coeffs)
}

pub(super) fn create_css_rect(style: &ComputedValues, layout: &Layout, scale: f64) -> CssBox {
    let width: f64 = f64::from(layout.size.width);
    let height: f64 = f64::from(layout.size.height);
    let border_box = Rect::new(0.0, 0.0, width * scale, height * scale);
    let border = insets_from_taffy_rect(
        layout
            .border
            .map(|width| whole_device_px(f64::from(width) * scale)),
    );
    let padding = insets_from_taffy_rect(layout.padding.map(|pad| f64::from(pad) * scale));
    let outline_width =
        table_borders::device_width(style.get_outline().outline_width.0.to_f64_px() * scale);

    let border_radii = corner_radii(style, border_box.size(), scale);

    CssBox::new(border_box, border, padding, outline_width, border_radii)
}

pub(super) fn corner_radii(
    style: &ComputedValues,
    size: Size,
    scale: f64,
) -> NonUniformRoundedRectRadii {
    if !has_corner_radius(style) {
        return NonUniformRoundedRectRadii::default();
    }
    let resolve_w = CSSPixelLength::new((size.width / scale).to_f32().unwrap_or(0.0));
    let resolve_h = CSSPixelLength::new((size.height / scale).to_f32().unwrap_or(0.0));
    let resolve_radii = |radius: &BorderCornerRadius| -> Vec2 {
        Vec2 {
            x: scale * f64::from(radius.0.width.0.resolve(resolve_w).px()),
            y: scale * f64::from(radius.0.height.0.resolve(resolve_h).px()),
        }
    };
    let s_border = style.get_border();
    NonUniformRoundedRectRadii {
        top_left: resolve_radii(&s_border.border_top_left_radius),
        top_right: resolve_radii(&s_border.border_top_right_radius),
        bottom_right: resolve_radii(&s_border.border_bottom_right_radius),
        bottom_left: resolve_radii(&s_border.border_bottom_left_radius),
    }
}
