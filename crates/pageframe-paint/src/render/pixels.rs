use crate::color::Color;
use kurbo::{Affine, Point, Rect, Vec2};
use pageframe_render::PaintScene;
use peniko::Fill;

pub(super) type Pixels = Vec<Span>;

#[derive(Clone, Copy)]
pub(super) struct Span {
    pub(super) row: f64,
    pub(super) rows: f64,
    pub(super) start: f64,
    pub(super) end: f64,
}

const LAYOUT_UNITS: f64 = 64.0;
const UNIT_SLACK: f64 = 1.0 / 32.0;
const NOISE_ULPS: f64 = 4.0;

pub(crate) fn device_round(value: f64) -> f64 {
    let units = value * LAYOUT_UNITS;
    let slack = (units.abs() * NOISE_ULPS * f64::from(f32::EPSILON)).max(UNIT_SLACK);
    let truncated = (units.abs() + slack).floor().copysign(units);
    ((truncated + LAYOUT_UNITS / 2.0) / LAYOUT_UNITS).floor()
}

pub(super) fn snap_offset(transform: Affine, origin: Point) -> Vec2 {
    let [scale_x, skew_y, skew_x, scale_y, _, _] = transform.as_coeffs();
    if (scale_x - 1.0).abs() > f64::EPSILON
        || skew_y != 0.0
        || skew_x != 0.0
        || (scale_y - 1.0).abs() > f64::EPSILON
    {
        return Vec2::ZERO;
    }
    let device = transform * origin;
    Vec2::new(device.x.round() - device.x, device.y.round() - device.y)
}

pub(super) fn device_space(transform: Affine, rect: Rect) -> (Affine, Rect) {
    let [scale_x, skew_y, skew_x, scale_y, tx, ty] = transform.as_coeffs();
    if (scale_x - 1.0).abs() > f64::EPSILON
        || skew_y != 0.0
        || skew_x != 0.0
        || (scale_y - 1.0).abs() > f64::EPSILON
    {
        return (transform, rect);
    }
    let device = rect + Vec2::new(tx, ty);
    let snapped = Rect::new(
        device.x0.round(),
        device.y0.round(),
        device.x1.round(),
        device.y1.round(),
    );
    (Affine::IDENTITY, snapped)
}

pub(super) fn fill_pixels(
    scene: &mut impl PaintScene,
    transform: Affine,
    pixels: &[Span],
    color: Color,
) {
    let mut spans = pixels.to_vec();
    spans.sort_by(|left, right| {
        left.row
            .total_cmp(&right.row)
            .then(left.start.total_cmp(&right.start))
    });
    let mut merged: Vec<Span> = Vec::with_capacity(spans.len());
    for span in spans {
        match merged.last_mut() {
            Some(last)
                if (last.row - span.row).abs() < f64::EPSILON
                    && (last.rows - span.rows).abs() < f64::EPSILON
                    && span.start <= last.end =>
            {
                last.end = last.end.max(span.end);
            }
            _ => merged.push(span),
        }
    }
    merged.sort_by(|left, right| {
        left.start
            .total_cmp(&right.start)
            .then(left.end.total_cmp(&right.end))
            .then(left.row.total_cmp(&right.row))
    });
    let mut rects: Vec<Rect> = Vec::with_capacity(merged.len());
    for span in merged {
        match rects.last_mut() {
            Some(last)
                if (last.x0 - span.start).abs() < f64::EPSILON
                    && (last.x1 - span.end).abs() < f64::EPSILON
                    && (last.y1 - span.row).abs() < f64::EPSILON =>
            {
                last.y1 = span.row + span.rows;
            }
            _ => rects.push(Rect::new(
                span.start,
                span.row,
                span.end,
                span.row + span.rows,
            )),
        }
    }
    for rect in rects {
        scene.fill(Fill::NonZero, transform, color, None, &rect);
    }
}
