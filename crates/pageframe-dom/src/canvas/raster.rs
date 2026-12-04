use kurbo::{BezPath, PathEl, Point};

const TOLERANCE: f64 = 0.05;
const TEXT_SPREAD: f32 = 0.2;
const TEXT_GAMMA: f32 = 1.0 / 1.2;

#[inline]
fn usize_to_f64(value: usize) -> f64 {
    f64::from(u32::try_from(value).unwrap_or(u32::MAX))
}

#[inline]
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped non-negative canvas pixel coordinate converts to usize index"
)]
fn f64_to_usize(value: f64) -> usize {
    value as usize
}

#[inline]
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "sub-pixel coverage arithmetic narrows from f64 to f32"
)]
fn f64_to_f32(value: f64) -> f32 {
    value as f32
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum FillRule {
    #[default]
    NonZero,
    EvenOdd,
}

#[derive(Clone, Debug)]
#[expect(
    clippy::min_ident_chars,
    reason = "cross-module Mask coordinate and dimension fields"
)]
pub(crate) struct Mask {
    pub(crate) x: usize,
    pub(crate) y: usize,
    pub(crate) w: usize,
    pub(crate) h: usize,
    pub(crate) cov: Vec<f32>,
}

impl Mask {
    pub(crate) fn at(&self, px: usize, py: usize) -> f32 {
        if px < self.x || py < self.y || px >= self.x + self.w || py >= self.y + self.h {
            return 0.0;
        }
        self.cov[(py - self.y) * self.w + (px - self.x)]
    }

    pub(crate) fn text_contrast(&self, width: usize) -> Mask {
        let x0 = self.x.saturating_sub(1);
        let x1 = (self.x + self.w + 1).min(width);
        let out_width = x1 - x0;
        let mut cov = Vec::with_capacity(out_width * self.h);
        for row in self.y..self.y + self.h {
            for col in x0..x1 {
                let left = col.checked_sub(1).map_or(0.0, |prev| self.at(prev, row));
                let spread = self.at(col, row) + TEXT_SPREAD * (left + self.at(col + 1, row));
                cov.push(spread.min(1.0).powf(TEXT_GAMMA));
            }
        }
        Mask {
            x: x0,
            y: self.y,
            w: out_width,
            h: self.h,
            cov,
        }
    }
}

pub(crate) fn rasterize(
    path: &BezPath,
    rule: FillRule,
    width: usize,
    height: usize,
) -> Option<Mask> {
    if width == 0 || height == 0 {
        return None;
    }
    let lines = flatten_lines(path, tolerance_for(path, TOLERANCE)?);
    if lines.is_empty() {
        return None;
    }
    let mut min = Point::new(f64::INFINITY, f64::INFINITY);
    let mut max = Point::new(f64::NEG_INFINITY, f64::NEG_INFINITY);
    for (start, end) in &lines {
        for pt in [start, end] {
            min.x = min.x.min(pt.x);
            min.y = min.y.min(pt.y);
            max.x = max.x.max(pt.x);
            max.y = max.y.max(pt.y);
        }
    }
    if !(min.x.is_finite() && min.y.is_finite() && max.x.is_finite() && max.y.is_finite()) {
        return None;
    }
    let width_f = usize_to_f64(width);
    let height_f = usize_to_f64(height);
    let x0 = f64_to_usize(min.x.floor().clamp(0.0, width_f));
    let y0 = f64_to_usize(min.y.floor().clamp(0.0, height_f));
    let x1 = f64_to_usize(max.x.ceil().clamp(0.0, width_f));
    let y1 = f64_to_usize(max.y.ceil().clamp(0.0, height_f));
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let mask_width = x1 - x0;
    let mask_height = y1 - y0;
    let mut acc = Accumulator::new(mask_width, mask_height);
    let origin = Point::new(usize_to_f64(x0), usize_to_f64(y0)).to_vec2();
    for (start, end) in lines {
        acc.add_clipped(start - origin, end - origin);
    }
    Some(Mask {
        x: x0,
        y: y0,
        w: mask_width,
        h: mask_height,
        cov: acc.coverage(rule),
    })
}

pub(crate) fn tolerance_for(path: &BezPath, base: f64) -> Option<f64> {
    let bounds = path.control_box();
    let coords = [bounds.x0, bounds.y0, bounds.x1, bounds.y1];
    if !coords.iter().all(|coord| coord.is_finite()) {
        return None;
    }
    let extent = coords
        .iter()
        .fold(0.0f64, |acc, coord| acc.max(coord.abs()));
    Some(base.max(extent * 1e-9))
}

fn flatten_lines(path: &BezPath, tolerance: f64) -> Vec<(Point, Point)> {
    let mut lines = Vec::new();
    let mut start = Point::ZERO;
    let mut current: Option<Point> = None;
    kurbo::flatten(path.iter(), tolerance, |el| match el {
        PathEl::MoveTo(pt) => {
            if let Some(cur) = current {
                lines.push((cur, start));
            }
            start = pt;
            current = Some(pt);
        }
        PathEl::LineTo(pt) => {
            if let Some(cur) = current {
                lines.push((cur, pt));
            }
            current = Some(pt);
        }
        PathEl::ClosePath => {
            if let Some(cur) = current {
                lines.push((cur, start));
            }
            current = Some(start);
        }
        PathEl::QuadTo(..) | PathEl::CurveTo(..) => {}
    });
    if let Some(cur) = current {
        lines.push((cur, start));
    }
    lines.retain(|(p0, p1)| (p0.y - p1.y).abs() > f64::EPSILON);
    lines
}

struct Accumulator {
    width: usize,
    height: usize,
    stride: usize,
    cells: Vec<f32>,
}

impl Accumulator {
    fn new(width: usize, height: usize) -> Self {
        let stride = width + 2;
        Self {
            width,
            height,
            stride,
            cells: vec![0.0; stride * height],
        }
    }

    fn add_clipped(&mut self, start: Point, end: Point) {
        let right = usize_to_f64(self.width);
        let mut cuts = [0.0, 1.0, 1.0, 1.0];
        let mut count = 2;
        let dx = end.x - start.x;
        if dx != 0.0 {
            for edge in [0.0, right] {
                let param = (edge - start.x) / dx;
                if param > 0.0 && param < 1.0 {
                    cuts[count] = param;
                    count += 1;
                }
            }
        }
        let cuts = &mut cuts[..count];
        cuts.sort_by(f64::total_cmp);
        let clamp = |pt: Point| Point::new(pt.x.clamp(0.0, right), pt.y);
        for pair in cuts.windows(2) {
            self.line(
                clamp(start.lerp(end, pair[0])),
                clamp(start.lerp(end, pair[1])),
            );
        }
    }

    fn line(&mut self, p0: Point, p1: Point) {
        if (p0.y - p1.y).abs() < f64::EPSILON {
            return;
        }
        let (dir, p0, p1) = if p0.y < p1.y {
            (1.0f32, p0, p1)
        } else {
            (-1.0f32, p1, p0)
        };
        let height = usize_to_f64(self.height);
        if p1.y <= 0.0 || p0.y >= height {
            return;
        }
        let dxdy = (p1.x - p0.x) / (p1.y - p0.y);
        let top = p0.y.max(0.0);
        let limit = usize_to_f64(self.width);
        let mut cur_x = (p0.x + (top - p0.y) * dxdy).clamp(0.0, limit);
        let row_start = f64_to_usize(top.floor());
        let row_end = f64_to_usize(p1.y.ceil().min(height));
        for row in row_start..row_end {
            let dy = usize_to_f64(row + 1).min(p1.y) - usize_to_f64(row).max(p0.y);
            let xnext = (cur_x + dxdy * dy).clamp(0.0, limit);
            self.span(row * self.stride, cur_x, xnext, f64_to_f32(dy) * dir);
            cur_x = xnext;
        }
    }

    fn span(&mut self, line: usize, start_x: f64, xnext: f64, delta: f32) {
        let (x0, x1) = if start_x < xnext {
            (start_x, xnext)
        } else {
            (xnext, start_x)
        };
        let x0floor = x0.floor();
        let x0i = f64_to_usize(x0floor);
        let x1ceil = x1.ceil();
        let x1i = f64_to_usize(x1ceil);
        let cells = &mut self.cells;
        if x1i <= x0i + 1 {
            let xmf = f64_to_f32(f64::midpoint(start_x, xnext) - x0floor);
            cells[line + x0i] += delta - delta * xmf;
            cells[line + x0i + 1] += delta * xmf;
            return;
        }
        let slope = f64_to_f32(1.0 / (x1 - x0));
        let x0f = f64_to_f32(x0 - x0floor);
        let a0 = 0.5 * slope * (1.0 - x0f) * (1.0 - x0f);
        let x1f = f64_to_f32(x1 - x1ceil + 1.0);
        let am = 0.5 * slope * x1f * x1f;
        cells[line + x0i] += delta * a0;
        if x1i == x0i + 2 {
            cells[line + x0i + 1] += delta * (1.0 - a0 - am);
        } else {
            let a1 = slope * (1.5 - x0f);
            cells[line + x0i + 1] += delta * (a1 - a0);
            for xi in x0i + 2..x1i - 1 {
                cells[line + xi] += delta * slope;
            }
            let a2 = a1 + f64_to_f32(usize_to_f64(x1i - x0i - 3)) * slope;
            cells[line + x1i - 1] += delta * (1.0 - a2 - am);
        }
        cells[line + x1i] += delta * am;
    }

    fn coverage(&self, rule: FillRule) -> Vec<f32> {
        let mut out = vec![0.0; self.width * self.height];
        for row in 0..self.height {
            let mut sum = 0.0f32;
            let cells = &self.cells[row * self.stride..row * self.stride + self.width];
            let dest = &mut out[row * self.width..(row + 1) * self.width];
            for (slot, cell) in dest.iter_mut().zip(cells) {
                sum += cell;
                *slot = coverage(sum, rule);
            }
        }
        out
    }
}

fn coverage(sum: f32, rule: FillRule) -> f32 {
    let abs_sum = sum.abs();
    match rule {
        FillRule::NonZero => abs_sum.min(1.0),
        FillRule::EvenOdd => {
            let rem = abs_sum % 2.0;
            if rem > 1.0 { 2.0 - rem } else { rem }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::Shape;
    use std::f64::consts::{PI, TAU};

    fn total(mask: &Mask) -> f32 {
        mask.cov.iter().sum()
    }

    #[test]
    fn aligned_rect_has_exact_coverage() {
        let rect = kurbo::Rect::new(2.0, 3.0, 12.0, 8.0).to_path(0.1);
        let mask = rasterize(&rect, FillRule::NonZero, 20, 20).unwrap();
        assert_eq!((mask.x, mask.y, mask.w, mask.h), (2, 3, 10, 5));
        assert!(mask.cov.iter().all(|cov| (*cov - 1.0).abs() < 1e-5));
    }

    #[test]
    fn half_pixel_rect_has_half_coverage() {
        let rect = kurbo::Rect::new(0.5, 0.0, 4.5, 2.0).to_path(0.1);
        let mask = rasterize(&rect, FillRule::NonZero, 10, 10).unwrap();
        assert!((mask.at(0, 0) - 0.5).abs() < 1e-5);
        assert!((mask.at(2, 1) - 1.0).abs() < 1e-5);
        assert!((mask.at(4, 1) - 0.5).abs() < 1e-5);
        assert!((total(&mask) - 8.0).abs() < 1e-4);
    }

    #[test]
    fn circle_area_matches() {
        let circle = kurbo::Circle::new((50.0, 50.0), 20.0).to_path(0.01);
        let mask = rasterize(&circle, FillRule::NonZero, 100, 100).unwrap();
        let area = PI * 400.0;
        let got = f64::from(total(&mask));
        assert!(
            (got - area).abs() < TAU * 20.0 * TOLERANCE,
            "{got} vs {area}"
        );
    }

    #[test]
    fn offscreen_edges_still_fill() {
        let rect = kurbo::Rect::new(-10.0, -3.0, 15.0, 4.0).to_path(0.1);
        let mask = rasterize(&rect, FillRule::NonZero, 10, 10).unwrap();
        assert!((total(&mask) - 40.0).abs() < 1e-4);
    }

    #[test]
    fn even_odd_cuts_hole() {
        let mut path = kurbo::Rect::new(0.0, 0.0, 10.0, 10.0).to_path(0.1);
        path.extend(kurbo::Rect::new(2.0, 2.0, 8.0, 8.0).to_path(0.1));
        let mask = rasterize(&path, FillRule::EvenOdd, 10, 10).unwrap();
        assert!(mask.at(5, 5) < 1e-5);
        assert!((mask.at(1, 1) - 1.0).abs() < 1e-5);
        let mask = rasterize(&path, FillRule::NonZero, 10, 10).unwrap();
        assert!((mask.at(5, 5) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn text_contrast_spreads_stems_within_the_canvas() {
        let stem = kurbo::Rect::new(0.0, 0.0, 1.0, 4.0).to_path(0.1);
        let mask = rasterize(&stem, FillRule::NonZero, 3, 4).unwrap();
        let bold = mask.text_contrast(3);
        assert_eq!((bold.x, bold.w, bold.h), (0, 2, 4));
        assert!((bold.at(0, 2) - 1.0).abs() < 1e-5);
        assert!((bold.at(1, 2) - TEXT_SPREAD.powf(TEXT_GAMMA)).abs() < 1e-5);
        let half = rasterize(
            &kurbo::Rect::new(1.0, 0.0, 2.0, 1.0).to_path(0.1),
            FillRule::NonZero,
            3,
            1,
        )
        .unwrap()
        .text_contrast(3);
        assert_eq!((half.x, half.w), (0, 3));
        assert!(half.at(0, 0) > 0.2 && half.at(2, 0) > 0.2);
    }
}
