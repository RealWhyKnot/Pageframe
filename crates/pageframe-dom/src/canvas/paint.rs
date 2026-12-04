use std::cell::RefCell;
use std::f64::consts::TAU;
use std::rc::Rc;

use kurbo::{Affine, Point};
use num_traits::ToPrimitive as _;

use super::color::Rgba;
use super::raster::Mask;

const RAMP: usize = 1024;
const RAMP_MAX_F32: f32 = 1023.0;
const RAMP_MAX_F64: f64 = 1023.0;

#[inline]
fn usize_to_f64(value: usize) -> f64 {
    f64::from(u32::try_from(value).unwrap_or(u32::MAX))
}

#[inline]
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped normalized gradient position in 0..=1023 converts directly to LUT index"
)]
fn ramp_index(pos: f64) -> usize {
    (pos.clamp(0.0, 1.0) * RAMP_MAX_F64).round() as usize
}

#[inline]
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "rounded channel value in 0..=255.5 converts to premultiplied u8"
)]
fn f32_to_u8(value: f32) -> u8 {
    value as u8
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GradientKind {
    Linear {
        x0: f64,
        y0: f64,
        x1: f64,
        y1: f64,
    },
    Radial {
        x0: f64,
        y0: f64,
        r0: f64,
        x1: f64,
        y1: f64,
        r1: f64,
    },
    #[expect(
        clippy::min_ident_chars,
        reason = "public GradientKind::Conic coordinate fields"
    )]
    Conic {
        angle: f64,
        x: f64,
        y: f64,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    pub kind: GradientKind,
    stops: Vec<(f32, Rgba)>,
}

impl Gradient {
    #[must_use]
    pub fn new(kind: GradientKind) -> Self {
        Self {
            kind,
            stops: Vec::new(),
        }
    }

    pub fn add_stop(&mut self, offset: f64, color: Rgba) {
        let offset = offset.clamp(0.0, 1.0).to_f32().unwrap_or(0.0);
        let index = self
            .stops
            .partition_point(|(stop_offset, _)| *stop_offset <= offset);
        self.stops.insert(index, (offset, color));
    }

    fn ramp(&self) -> Option<Box<[[f32; 4]]>> {
        let first = self.stops.first()?;
        let last = self.stops.last()?;
        let mut lut = vec![[0.0; 4]; RAMP].into_boxed_slice();
        for (idx, slot) in lut.iter_mut().enumerate() {
            let pos = f32::from(u16::try_from(idx).unwrap_or(u16::MAX)) / RAMP_MAX_F32;
            let color = if pos <= first.0 {
                first.1
            } else if pos >= last.0 {
                last.1
            } else {
                let next = self
                    .stops
                    .partition_point(|(stop_offset, _)| *stop_offset <= pos);
                let (o0, c0) = self.stops[next - 1];
                let (o1, c1) = self.stops[next];
                let factor = if o1 > o0 { (pos - o0) / (o1 - o0) } else { 1.0 };
                let mix = |from: f32, to: f32| from + (to - from) * factor;
                Rgba {
                    r: mix(c0.r, c1.r),
                    g: mix(c0.g, c1.g),
                    b: mix(c0.b, c1.b),
                    a: mix(c0.a, c1.a),
                }
            };
            *slot = color.premultiplied(1.0);
        }
        Some(lut)
    }
}

#[derive(Clone, Debug)]
pub enum Paint {
    Color(Rgba),
    Gradient(Rc<RefCell<Gradient>>),
}

impl Default for Paint {
    fn default() -> Self {
        Self::Color(Rgba::BLACK)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CompositeOp {
    #[default]
    SourceOver,
    SourceAtop,
    DestinationOver,
    DestinationOut,
    Lighter,
    Xor,
}

impl CompositeOp {
    pub const NAMES: [&'static str; 26] = [
        "source-over",
        "source-in",
        "source-out",
        "source-atop",
        "destination-over",
        "destination-in",
        "destination-out",
        "destination-atop",
        "lighter",
        "copy",
        "xor",
        "multiply",
        "screen",
        "overlay",
        "darken",
        "lighten",
        "color-dodge",
        "color-burn",
        "hard-light",
        "soft-light",
        "difference",
        "exclusion",
        "hue",
        "saturation",
        "color",
        "luminosity",
    ];

    #[must_use]
    pub fn from_name(name: &str) -> Self {
        match name {
            "source-atop" => Self::SourceAtop,
            "destination-over" => Self::DestinationOver,
            "destination-out" => Self::DestinationOut,
            "lighter" => Self::Lighter,
            "xor" => Self::Xor,
            _ => Self::SourceOver,
        }
    }

    fn blend(self, src: [f32; 4], dst: [f32; 4]) -> [f32; 4] {
        let (sa, da) = (src[3], dst[3]);
        let mix = |fs: f32, fd: f32| std::array::from_fn(|ch| src[ch] * fs + dst[ch] * fd);
        match self {
            Self::SourceOver => mix(1.0, 1.0 - sa),
            Self::SourceAtop => mix(da, 1.0 - sa),
            Self::DestinationOver => mix(1.0 - da, 1.0),
            Self::DestinationOut => mix(0.0, 1.0 - sa),
            Self::Lighter => std::array::from_fn(|ch| (src[ch] + dst[ch]).min(1.0)),
            Self::Xor => mix(1.0 - da, 1.0 - sa),
        }
    }
}

pub(crate) enum Source<'a> {
    Solid([f32; 4]),
    Ramp {
        lut: Box<[[f32; 4]]>,
        inverse: Affine,
        kind: GradientKind,
    },
    Image(&'a dyn Fn(Point) -> [f32; 4]),
}

impl Source<'_> {
    pub(crate) fn from_paint(paint: &Paint, transform: Affine) -> Option<Self> {
        match paint {
            Paint::Color(color) => Some(Source::Solid(color.premultiplied(1.0))),
            Paint::Gradient(gradient) => {
                let gradient = gradient.borrow();
                if transform.determinant().abs() < 1e-12 {
                    return None;
                }
                Some(Source::Ramp {
                    lut: gradient.ramp()?,
                    inverse: transform.inverse(),
                    kind: gradient.kind,
                })
            }
        }
    }

    pub(crate) fn alpha_hint(&self) -> f32 {
        match self {
            Source::Solid(color) => color[3],
            Source::Ramp { .. } | Source::Image(_) => 1.0,
        }
    }

    fn sample(&self, px_x: f64, px_y: f64) -> [f32; 4] {
        match self {
            Source::Solid(color) => *color,
            Source::Image(sample) => sample(Point::new(px_x, px_y)),
            Source::Ramp { lut, inverse, kind } => {
                let point = *inverse * Point::new(px_x, px_y);
                match ramp_position(*kind, point) {
                    Some(pos) => lut[ramp_index(pos)],
                    None => [0.0; 4],
                }
            }
        }
    }
}

fn ramp_position(kind: GradientKind, point: Point) -> Option<f64> {
    match kind {
        GradientKind::Linear { x0, y0, x1, y1 } => {
            let (dx, dy) = (x1 - x0, y1 - y0);
            let len = dx * dx + dy * dy;
            if len == 0.0 {
                return None;
            }
            Some(((point.x - x0) * dx + (point.y - y0) * dy) / len)
        }
        GradientKind::Conic {
            angle,
            x: cx,
            y: cy,
        } => {
            let theta = (point.y - cy).atan2(point.x - cx) - angle;
            Some(theta.rem_euclid(TAU) / TAU)
        }
        GradientKind::Radial {
            x0,
            y0,
            r0,
            x1,
            y1,
            r1,
        } => {
            if (x0 - x1).abs() < f64::EPSILON
                && (y0 - y1).abs() < f64::EPSILON
                && (r0 - r1).abs() < f64::EPSILON
            {
                return None;
            }
            let (cdx, cdy, dr) = (x1 - x0, y1 - y0, r1 - r0);
            let (pdx, pdy) = (point.x - x0, point.y - y0);
            let qa = cdx * cdx + cdy * cdy - dr * dr;
            let qb = pdx * cdx + pdy * cdy + r0 * dr;
            let qc = pdx * pdx + pdy * pdy - r0 * r0;
            let valid = |param: f64| r0 + param * dr >= 0.0;
            if qa.abs() < 1e-9 {
                if qb == 0.0 {
                    return None;
                }
                let param = qc / (2.0 * qb);
                return valid(param).then_some(param);
            }
            let disc = qb * qb - qa * qc;
            if disc < 0.0 {
                return None;
            }
            let root = disc.sqrt();
            let (w1, w2) = ((qb + root) / qa, (qb - root) / qa);
            let (hi, lo) = if w1 > w2 { (w1, w2) } else { (w2, w1) };
            if valid(hi) {
                Some(hi)
            } else if valid(lo) {
                Some(lo)
            } else {
                None
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Clip<'a> {
    None,
    Rect {
        x0: usize,
        y0: usize,
        x1: usize,
        y1: usize,
    },
    Mask(&'a [f32]),
}

pub(crate) struct Target<'a> {
    pub(crate) pixels: &'a mut [u8],
    pub(crate) width: usize,
    pub(crate) clip: Clip<'a>,
}

fn clip_bounds<'a>(clip: Clip<'a>, mask: &Mask) -> (usize, usize, usize, usize, Option<&'a [f32]>) {
    match clip {
        Clip::None => (0, mask.h, 0, mask.w, None),
        Clip::Rect { x0, y0, x1, y1 } => {
            let row_start = y0.saturating_sub(mask.y).min(mask.h);
            let row_end = y1.saturating_sub(mask.y).min(mask.h).max(row_start);
            let col_start = x0.saturating_sub(mask.x).min(mask.w);
            let col_end = x1.saturating_sub(mask.x).min(mask.w).max(col_start);
            (row_start, row_end, col_start, col_end, None)
        }
        Clip::Mask(clip) => (0, mask.h, 0, mask.w, Some(clip)),
    }
}

impl Target<'_> {
    pub(crate) fn composite(
        &mut self,
        mask: &Mask,
        source: &Source<'_>,
        alpha: f32,
        op: CompositeOp,
    ) {
        let (row_start, row_end, col_start, col_end, clip_mask) = clip_bounds(self.clip, mask);
        for row in row_start..row_end {
            let py = mask.y + row;
            for col in col_start..col_end {
                let px_x = mask.x + col;
                let mut cov = mask.cov[row * mask.w + col];
                if let Some(clip) = clip_mask {
                    cov *= clip[py * self.width + px_x];
                }
                if cov <= 0.0 {
                    continue;
                }
                let factor = cov * alpha;
                let src = source
                    .sample(usize_to_f64(px_x) + 0.5, usize_to_f64(py) + 0.5)
                    .map(|ch| ch * factor);
                let offset = (py * self.width + px_x) * 4;
                let px = &mut self.pixels[offset..offset + 4];
                let dst: [f32; 4] = std::array::from_fn(|ch| f32::from(px[ch]) / 255.0);
                let out = op.blend(src, dst);
                for (slot, value) in px.iter_mut().zip(out) {
                    *slot = f32_to_u8(value.clamp(0.0, 1.0) * 255.0 + 0.5);
                }
            }
        }
    }

    pub(crate) fn erase(&mut self, mask: &Mask) {
        let (row_start, row_end, col_start, col_end, clip_mask) = clip_bounds(self.clip, mask);
        for row in row_start..row_end {
            let py = mask.y + row;
            for col in col_start..col_end {
                let px_x = mask.x + col;
                let mut cov = mask.cov[row * mask.w + col];
                if let Some(clip) = clip_mask {
                    cov *= clip[py * self.width + px_x];
                }
                if cov <= 0.0 {
                    continue;
                }
                let offset = (py * self.width + px_x) * 4;
                for slot in &mut self.pixels[offset..offset + 4] {
                    *slot = f32_to_u8(f32::from(*slot) * (1.0 - cov.min(1.0)) + 0.5);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops_with_equal_offsets_keep_insertion_order() {
        let mut gradient = Gradient::new(GradientKind::Linear {
            x0: 0.0,
            y0: 0.0,
            x1: 10.0,
            y1: 0.0,
        });
        gradient.add_stop(0.5, Rgba::BLACK);
        gradient.add_stop(0.5, Rgba::TRANSPARENT);
        gradient.add_stop(0.0, Rgba::BLACK);
        assert_eq!(gradient.stops.len(), 3);
        assert_eq!(gradient.stops[1].1, Rgba::BLACK);
        assert_eq!(gradient.stops[2].1, Rgba::TRANSPARENT);
    }

    #[test]
    fn radial_gradient_centers_at_zero() {
        let kind = GradientKind::Radial {
            x0: 0.0,
            y0: 0.0,
            r0: 0.0,
            x1: 0.0,
            y1: 0.0,
            r1: 10.0,
        };
        let pos = ramp_position(kind, Point::new(5.0, 0.0)).unwrap();
        assert!((pos - 0.5).abs() < 1e-9);
    }
}
