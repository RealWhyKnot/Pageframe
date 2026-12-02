use std::rc::Rc;

use kurbo::{Affine, BezPath, PathEl, Point, Rect, Shape, Stroke, StrokeOpts};
use parley::FontContext;

use super::paint::{Clip, CompositeOp, Paint, Source, Target};
use super::raster::{self, FillRule, Mask, rasterize};
use super::shadow::shadow_mask;
use super::text;
use super::{Canvas2D, ClipState};

const STROKE_TOLERANCE: f64 = 0.05;
const MAX_DASHES: f64 = 1_000_000.0;

impl Canvas2D {
    fn size(&self) -> (usize, usize) {
        (self.width as usize, self.height as usize)
    }

    pub(crate) fn target(&mut self) -> Target<'_> {
        let clip = match &self.state.clip {
            ClipState::None => Clip::None,
            ClipState::Rect { x0, y0, x1, y1 } => Clip::Rect {
                x0: *x0,
                y0: *y0,
                x1: *x1,
                y1: *y1,
            },
            ClipState::Mask(mask) => Clip::Mask(mask.as_slice()),
        };
        Target {
            pixels: &mut self.pixels,
            width: self.width as usize,
            clip,
        }
    }

    pub(super) fn shadow_active(&self) -> bool {
        let s = &self.state;
        s.shadow_color.a > 0.0
            && (s.shadow_blur > 0.0 || s.shadow_offset_x != 0.0 || s.shadow_offset_y != 0.0)
    }

    pub(crate) fn draw_mask(&mut self, mask: &Mask, source: &Source<'_>) {
        let alpha = self.state.global_alpha as f32;
        let op = self.state.composite;
        if self.shadow_active() {
            let (w, h) = self.size();
            let offset = (self.state.shadow_offset_x, self.state.shadow_offset_y);
            if let Some(shadow) = shadow_mask(mask, self.state.shadow_blur, offset, w, h) {
                let color =
                    Source::Solid(self.state.shadow_color.premultiplied(source.alpha_hint()));
                self.target().composite(&shadow, &color, alpha, op);
            }
        }
        self.target().composite(mask, source, alpha, op);
        self.all_transparent = false;
        if matches!(op, CompositeOp::DestinationOut | CompositeOp::Xor) {
            self.known_opaque = false;
        }
        self.touch();
    }

    fn paint_path(&mut self, device: &BezPath, rule: FillRule, paint: &Paint) {
        let (w, h) = self.size();
        let Some(mask) = rasterize(device, rule, w, h) else {
            return;
        };
        let Some(source) = Source::from_paint(paint, self.state.transform) else {
            return;
        };
        self.draw_mask(&mask, &source);
    }

    fn stroke_outline(&self, device: &BezPath) -> Option<BezPath> {
        let t = self.state.transform;
        let det = t.determinant();
        if det.abs() < 1e-12 || device.is_empty() {
            return None;
        }
        let user = t.inverse() * device.clone();
        let s = &self.state;
        let mut style = Stroke::new(s.line_width)
            .with_join(s.line_join)
            .with_miter_limit(s.miter_limit)
            .with_caps(s.line_cap);
        let tolerance = raster::tolerance_for(&user, STROKE_TOLERANCE / det.abs().sqrt())?;
        let period = s.dash.iter().sum::<f64>();
        if period > 0.0 {
            let dashes = user.perimeter(tolerance) / period * s.dash.len() as f64;
            if dashes <= MAX_DASHES {
                style = style.with_dashes(s.dash_offset, s.dash.iter().copied());
            }
        }
        let outline = kurbo::stroke(user.iter(), &style, &StrokeOpts::default(), tolerance);
        Some(t * outline)
    }

    fn stroke_device(&mut self, device: &BezPath) {
        if let Some(outline) = self.stroke_outline(device) {
            let paint = self.state.stroke.clone();
            self.paint_path(&outline, FillRule::NonZero, &paint);
        }
    }

    pub fn fill(&mut self, rule: FillRule) {
        let path = self.path.bez.clone();
        let paint = self.state.fill.clone();
        self.paint_path(&path, rule, &paint);
    }

    pub fn stroke(&mut self) {
        let path = self.path.bez.clone();
        self.stroke_device(&path);
    }

    pub fn clip(&mut self, rule: FillRule) {
        let (w, h) = self.size();
        if let Some((x0, y0, x1, y1)) = aligned_clip_rect(&self.path.bez, w, h) {
            if x0 >= x1 || y0 >= y1 {
                self.state.clip = ClipState::Rect {
                    x0: 0,
                    y0: 0,
                    x1: 0,
                    y1: 0,
                };
                return;
            }
            match &mut self.state.clip {
                ClipState::None => {
                    self.state.clip = ClipState::Rect { x0, y0, x1, y1 };
                }
                ClipState::Rect {
                    x0: ox0,
                    y0: oy0,
                    x1: ox1,
                    y1: oy1,
                } => {
                    let ix0 = (*ox0).max(x0);
                    let iy0 = (*oy0).max(y0);
                    let ix1 = (*ox1).min(x1);
                    let iy1 = (*oy1).min(y1);
                    self.state.clip = if ix0 >= ix1 || iy0 >= iy1 {
                        ClipState::Rect {
                            x0: 0,
                            y0: 0,
                            x1: 0,
                            y1: 0,
                        }
                    } else {
                        ClipState::Rect {
                            x0: ix0,
                            y0: iy0,
                            x1: ix1,
                            y1: iy1,
                        }
                    };
                }
                ClipState::Mask(old) => {
                    let clip = Rc::make_mut(old);
                    clip[..y0 * w].fill(0.0);
                    clip[y1 * w..].fill(0.0);
                    for row in y0..y1 {
                        let start = row * w;
                        clip[start..start + x0].fill(0.0);
                        clip[start + x1..start + w].fill(0.0);
                    }
                }
            }
            return;
        }

        let Some(mask) = rasterize(&self.path.bez, rule, w, h) else {
            self.state.clip = ClipState::Rect {
                x0: 0,
                y0: 0,
                x1: 0,
                y1: 0,
            };
            return;
        };
        match &mut self.state.clip {
            ClipState::None => {
                let mut clip = vec![0.0; w * h];
                for row in 0..mask.h {
                    let dst_start = (mask.y + row) * w + mask.x;
                    let src_start = row * mask.w;
                    clip[dst_start..dst_start + mask.w]
                        .copy_from_slice(&mask.cov[src_start..src_start + mask.w]);
                }
                self.state.clip = ClipState::Mask(Rc::new(clip));
            }
            ClipState::Rect { x0, y0, x1, y1 } => {
                let ix0 = (*x0).max(mask.x);
                let iy0 = (*y0).max(mask.y);
                let ix1 = (*x1).min(mask.x + mask.w);
                let iy1 = (*y1).min(mask.y + mask.h);
                if ix0 >= ix1 || iy0 >= iy1 {
                    self.state.clip = ClipState::Rect {
                        x0: 0,
                        y0: 0,
                        x1: 0,
                        y1: 0,
                    };
                } else {
                    let mut clip = vec![0.0; w * h];
                    let len = ix1 - ix0;
                    for y in iy0..iy1 {
                        let src_start = (y - mask.y) * mask.w + (ix0 - mask.x);
                        let dst_start = y * w + ix0;
                        clip[dst_start..dst_start + len]
                            .copy_from_slice(&mask.cov[src_start..src_start + len]);
                    }
                    self.state.clip = ClipState::Mask(Rc::new(clip));
                }
            }
            ClipState::Mask(old) => {
                let clip = Rc::make_mut(old);
                clip[..mask.y * w].fill(0.0);
                clip[(mask.y + mask.h) * w..].fill(0.0);
                for row in 0..mask.h {
                    let start = (mask.y + row) * w;
                    clip[start..start + mask.x].fill(0.0);
                    clip[start + mask.x + mask.w..start + w].fill(0.0);
                    let src = &mask.cov[row * mask.w..(row + 1) * mask.w];
                    let dst = &mut clip[start + mask.x..start + mask.x + mask.w];
                    for (c, m) in dst.iter_mut().zip(src) {
                        *c *= *m;
                    }
                }
            }
        }
    }

    fn rect_path(&self, x: f64, y: f64, w: f64, h: f64) -> Option<BezPath> {
        [x, y, w, h]
            .iter()
            .all(|v| v.is_finite())
            .then(|| self.state.transform * Rect::new(x, y, x + w, y + h).to_path(0.1))
    }

    fn aligned_device_rect(
        &self,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    ) -> Option<(usize, usize, usize, usize)> {
        if ![x, y, w, h].iter().all(|v| v.is_finite()) {
            return None;
        }
        let (cw, ch) = self.size();
        if cw == 0 || ch == 0 {
            return Some((0, 0, 0, 0));
        }
        let (cx0, cy0, cx1, cy1) = match self.state.clip {
            ClipState::None => (0, 0, cw, ch),
            ClipState::Rect { x0, y0, x1, y1 } => (x0, y0, x1, y1),
            ClipState::Mask(_) => return None,
        };
        let [_, b, c, _, _, _] = self.state.transform.as_coeffs();
        if b != 0.0 || c != 0.0 {
            return None;
        }
        let p0 = self.state.transform * Point::new(x, y);
        let p1 = self.state.transform * Point::new(x + w, y + h);
        if ![p0.x, p0.y, p1.x, p1.y]
            .iter()
            .all(|v| v.is_finite() && v.fract() == 0.0)
        {
            return None;
        }
        let x0 = p0.x.min(p1.x).clamp(0.0, cw as f64) as usize;
        let y0 = p0.y.min(p1.y).clamp(0.0, ch as f64) as usize;
        let x1 = p0.x.max(p1.x).clamp(0.0, cw as f64) as usize;
        let y1 = p0.y.max(p1.y).clamp(0.0, ch as f64) as usize;
        let x0 = x0.max(cx0);
        let y0 = y0.max(cy0);
        let x1 = x1.min(cx1);
        let y1 = y1.min(cy1);
        if x0 >= x1 || y0 >= y1 {
            Some((0, 0, 0, 0))
        } else {
            Some((x0, y0, x1, y1))
        }
    }

    pub fn fill_rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        if !self.shadow_active()
            && self.state.composite == CompositeOp::SourceOver
            && let Paint::Color(color) = self.state.fill
            && let Some((x0, y0, x1, y1)) = self.aligned_device_rect(x, y, w, h)
        {
            if x0 >= x1 || y0 >= y1 {
                return;
            }
            let alpha = self.state.global_alpha as f32;
            let s = color.premultiplied(alpha);
            let a_eff = s[3];
            if !a_eff.is_finite() || a_eff <= 0.0 {
                return;
            }
            let (cw, ch) = self.size();
            let stride = cw * 4;
            if a_eff >= 1.0 || self.all_transparent {
                let px = [0, 1, 2, 3].map(|i| (s[i].clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
                if x0 == 0 && x1 == cw {
                    self.pixels[y0 * stride..y1 * stride]
                        .as_chunks_mut::<4>()
                        .0
                        .fill(px);
                } else {
                    for row in self.pixels[y0 * stride..y1 * stride].chunks_exact_mut(stride) {
                        row[x0 * 4..x1 * 4].as_chunks_mut::<4>().0.fill(px);
                    }
                }
                if a_eff >= 1.0 && x0 == 0 && y0 == 0 && x1 == cw && y1 == ch {
                    self.known_opaque = true;
                }
            } else {
                let inv = ((1.0 - a_eff) * 65536.0).round() as u32;
                let add =
                    [0, 1, 2, 3].map(|c| (s[c].clamp(0.0, 1.0) * 255.0 * 65536.0 + 32768.0) as u32);
                for row in self.pixels[y0 * stride..y1 * stride].chunks_exact_mut(stride) {
                    for dst in row[x0 * 4..x1 * 4].as_chunks_mut::<4>().0 {
                        dst[0] = ((add[0] + u32::from(dst[0]) * inv) >> 16).min(255) as u8;
                        dst[1] = ((add[1] + u32::from(dst[1]) * inv) >> 16).min(255) as u8;
                        dst[2] = ((add[2] + u32::from(dst[2]) * inv) >> 16).min(255) as u8;
                        dst[3] = ((add[3] + u32::from(dst[3]) * inv) >> 16).min(255) as u8;
                    }
                }
            }
            self.all_transparent = false;
            self.touch();
            return;
        }
        if let Some(path) = self.rect_path(x, y, w, h) {
            let paint = self.state.fill.clone();
            self.paint_path(&path, FillRule::NonZero, &paint);
        }
    }

    pub fn stroke_rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        if w == 0.0 && h == 0.0 {
            return;
        }
        if let Some(path) = self.rect_path(x, y, w, h) {
            self.stroke_device(&path);
        }
    }

    pub fn clear_rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        if let Some((x0, y0, x1, y1)) = self.aligned_device_rect(x, y, w, h) {
            if x0 >= x1 || y0 >= y1 {
                return;
            }
            let (cw, ch) = self.size();
            if !self.all_transparent {
                let stride = cw * 4;
                if x0 == 0 && x1 == cw {
                    self.pixels[y0 * stride..y1 * stride].fill(0);
                } else {
                    for row in self.pixels[y0 * stride..y1 * stride].chunks_exact_mut(stride) {
                        row[x0 * 4..x1 * 4].fill(0);
                    }
                }
            }
            if x0 == 0 && y0 == 0 && x1 == cw && y1 == ch {
                self.all_transparent = true;
            }
            self.known_opaque = false;
            self.touch();
            return;
        }
        let (cw, ch) = self.size();
        let Some(path) = self.rect_path(x, y, w, h) else {
            return;
        };
        if let Some(mask) = rasterize(&path, FillRule::NonZero, cw, ch) {
            if !self.all_transparent {
                self.target().erase(&mask);
            }
            self.known_opaque = false;
            self.touch();
        }
    }

    pub fn set_line_dash(&mut self, segments: &[f64]) -> bool {
        if segments.iter().any(|v| !v.is_finite() || *v < 0.0) {
            return false;
        }
        let mut dash = segments.to_vec();
        if dash.len() % 2 == 1 {
            dash.extend_from_slice(segments);
        }
        self.state.dash = dash.into();
        true
    }

    fn text_path(
        &self,
        fonts: &mut FontContext,
        text: &str,
        (x, y): (f64, f64),
        max_width: Option<f64>,
    ) -> Option<BezPath> {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        if let Some(max) = max_width {
            if !max.is_finite() || max <= 0.0 {
                return None;
            }
        }
        let shaped = text::shape(fonts, &self.state.font, &text::prepare(text));
        if shaped.outline.is_empty() {
            return None;
        }
        let width = shaped.width;
        let squeeze = match max_width {
            Some(max) if width > max && width > 0.0 => max / width,
            _ => 1.0,
        };
        let dx = text::align_offset(self.state.text_align, width);
        let dy = shaped.metrics.baseline(self.state.text_baseline);
        let snap = baseline_snap(self.state.transform, x, y + dy);
        let place = Affine::translate((x, y + dy + snap))
            * Affine::scale_non_uniform(squeeze, 1.0)
            * Affine::translate((dx, 0.0));
        Some(self.state.transform * place * shaped.outline.clone())
    }

    pub fn fill_text(
        &mut self,
        fonts: &mut FontContext,
        text: &str,
        at: (f64, f64),
        max_width: Option<f64>,
    ) {
        let Some(path) = self.text_path(fonts, text, at, max_width) else {
            return;
        };
        let (w, h) = self.size();
        let Some(mask) = rasterize(&path, FillRule::NonZero, w, h) else {
            return;
        };
        let paint = self.state.fill.clone();
        let Some(source) = Source::from_paint(&paint, self.state.transform) else {
            return;
        };
        self.draw_mask(&mask.text_contrast(w), &source);
    }

    pub fn stroke_text(
        &mut self,
        fonts: &mut FontContext,
        text: &str,
        at: (f64, f64),
        max_width: Option<f64>,
    ) {
        if let Some(path) = self.text_path(fonts, text, at, max_width) {
            self.stroke_device(&path);
        }
    }
}

fn aligned_clip_rect(bez: &BezPath, w: usize, h: usize) -> Option<(usize, usize, usize, usize)> {
    let els = bez.elements();
    let core = match els.last() {
        Some(PathEl::MoveTo(_)) => &els[..els.len() - 1],
        _ => els,
    };
    if core.is_empty() {
        return Some((0, 0, 0, 0));
    }
    let pts = match core {
        [
            PathEl::MoveTo(p0),
            PathEl::LineTo(p1),
            PathEl::LineTo(p2),
            PathEl::LineTo(p3),
        ]
        | [
            PathEl::MoveTo(p0),
            PathEl::LineTo(p1),
            PathEl::LineTo(p2),
            PathEl::LineTo(p3),
            PathEl::ClosePath,
        ] => Some([*p0, *p1, *p2, *p3]),
        [
            PathEl::MoveTo(p0),
            PathEl::LineTo(p1),
            PathEl::LineTo(p2),
            PathEl::LineTo(p3),
            PathEl::LineTo(p4),
        ]
        | [
            PathEl::MoveTo(p0),
            PathEl::LineTo(p1),
            PathEl::LineTo(p2),
            PathEl::LineTo(p3),
            PathEl::LineTo(p4),
            PathEl::ClosePath,
        ] if *p4 == *p0 => Some([*p0, *p1, *p2, *p3]),
        _ => None,
    }?;
    let [p0, p1, p2, p3] = pts;
    let is_rect = (p0.y == p1.y && p1.x == p2.x && p2.y == p3.y && p3.x == p0.x)
        || (p0.x == p1.x && p1.y == p2.y && p2.x == p3.x && p3.y == p0.y);
    if !is_rect
        || ![p0.x, p0.y, p2.x, p2.y]
            .iter()
            .all(|v| v.is_finite() && v.fract() == 0.0)
    {
        return None;
    }
    let x0 = p0.x.min(p2.x).clamp(0.0, w as f64) as usize;
    let y0 = p0.y.min(p2.y).clamp(0.0, h as f64) as usize;
    let x1 = p0.x.max(p2.x).clamp(0.0, w as f64) as usize;
    let y1 = p0.y.max(p2.y).clamp(0.0, h as f64) as usize;
    if x0 >= x1 || y0 >= y1 {
        Some((0, 0, 0, 0))
    } else {
        Some((x0, y0, x1, y1))
    }
}

fn baseline_snap(transform: Affine, x: f64, y: f64) -> f64 {
    let [a, b, c, d, _, _] = transform.as_coeffs();
    if b != 0.0 || c != 0.0 || d == 0.0 || a == 0.0 {
        return 0.0;
    }
    let device = (transform * kurbo::Point::new(x, y)).y;
    (device.round() - device) / d
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Rgba;

    fn assert_pixels_close(actual: &[u8], expected: &[u8], tolerance: u8) {
        assert_eq!(actual.len(), expected.len());
        for (i, (&a, &b)) in actual.iter().zip(expected).enumerate() {
            assert!(
                a.abs_diff(b) <= tolerance,
                "byte {i} mismatch: actual={a}, expected={b} (tolerance={tolerance})"
            );
        }
    }

    fn force_mask_clip(canvas: &mut Canvas2D, x: f64, y: f64, w: f64, h: f64) {
        let (cw, ch) = canvas.size();
        let path = canvas.rect_path(x, y, w, h).unwrap();
        let mask = rasterize(&path, FillRule::NonZero, cw, ch).unwrap();
        let mut clip = vec![0.0; cw * ch];
        for row in 0..mask.h {
            let dst = (mask.y + row) * cw + mask.x;
            let src = row * mask.w;
            clip[dst..dst + mask.w].copy_from_slice(&mask.cov[src..src + mask.w]);
        }
        canvas.state.clip = ClipState::Mask(Rc::new(clip));
    }

    #[test]
    fn clip_rect_fast_path_variants_and_save_restore() {
        let mut c = Canvas2D::new(20, 20);
        c.begin_path();
        c.rect(2.0, 3.0, 10.0, 8.0);
        c.clip(FillRule::NonZero);
        assert!(matches!(
            c.state.clip,
            ClipState::Rect {
                x0: 2,
                y0: 3,
                x1: 12,
                y1: 11
            }
        ));

        c.save();
        c.begin_path();
        c.move_to(5.0, 1.0);
        c.line_to(15.0, 1.0);
        c.line_to(15.0, 6.0);
        c.line_to(5.0, 6.0);
        c.clip(FillRule::EvenOdd);
        assert!(matches!(
            c.state.clip,
            ClipState::Rect {
                x0: 5,
                y0: 3,
                x1: 12,
                y1: 6
            }
        ));

        c.begin_path();
        c.move_to(14.0, 14.0);
        c.line_to(14.0, 18.0);
        c.line_to(18.0, 18.0);
        c.line_to(18.0, 14.0);
        c.line_to(14.0, 14.0);
        c.close_path();
        c.clip(FillRule::NonZero);
        assert!(matches!(
            c.state.clip,
            ClipState::Rect {
                x0: 0,
                y0: 0,
                x1: 0,
                y1: 0
            }
        ));
        c.restore();

        assert!(matches!(
            c.state.clip,
            ClipState::Rect {
                x0: 2,
                y0: 3,
                x1: 12,
                y1: 11
            }
        ));
    }

    #[test]
    fn clip_rect_fallback_to_mask_and_target_parity() {
        let mut fast = Canvas2D::new(24, 24);
        fast.begin_path();
        fast.rect(4.0, 4.0, 14.0, 12.0);
        fast.clip(FillRule::NonZero);

        let mut slow = Canvas2D::new(24, 24);
        force_mask_clip(&mut slow, 4.0, 4.0, 14.0, 12.0);

        for c in [&mut fast, &mut slow] {
            c.state_mut().fill = Paint::Color(Rgba {
                r: 0.2,
                g: 0.6,
                b: 0.9,
                a: 0.8,
            });
            c.begin_path();
            c.arc(11.0, 10.0, 8.0, 0.0, std::f64::consts::TAU, false);
            c.fill(FillRule::NonZero);

            c.save();
            c.transform(Affine::rotate(0.3));
            c.clear_rect(6.0, 2.0, 6.0, 6.0);
            c.restore();

            c.begin_path();
            c.arc(12.0, 12.0, 7.0, 0.0, std::f64::consts::TAU, false);
            c.clip(FillRule::NonZero);
            assert!(matches!(c.state.clip, ClipState::Mask(_)));
            c.state_mut().fill = Paint::Color(Rgba {
                r: 1.0,
                g: 0.1,
                b: 0.2,
                a: 0.5,
            });
            c.fill_rect(0.0, 0.0, 24.0, 24.0);
        }

        assert_pixels_close(fast.premultiplied_pixels(), slow.premultiplied_pixels(), 0);
    }

    #[test]
    fn fill_rect_and_clear_rect_match_slow_path() {
        let mut fast = Canvas2D::new(16, 16);
        let mut slow = Canvas2D::new(16, 16);
        force_mask_clip(&mut slow, 0.0, 0.0, 16.0, 16.0);

        let draw_ops = |c: &mut Canvas2D| {
            c.state_mut().fill = Paint::Color(Rgba {
                r: 0.25,
                g: 0.5,
                b: 0.75,
                a: 1.0,
            });
            c.fill_rect(1.0, 2.0, 12.0, 10.0);

            c.state_mut().fill = Paint::Color(Rgba {
                r: 0.9,
                g: 0.2,
                b: 0.1,
                a: 0.6,
            });
            c.state_mut().global_alpha = 0.5;
            c.fill_rect(4.0, 4.0, 10.0, 10.0);

            c.state_mut().global_alpha = 0.0;
            c.fill_rect(0.0, 0.0, 16.0, 16.0);

            c.state_mut().global_alpha = 1.0;
            c.begin_path();
            c.rect(3.0, 3.0, 8.0, 8.0);
            c.clip(FillRule::NonZero);
            c.clear_rect(5.0, 5.0, 6.0, 6.0);
        };

        draw_ops(&mut fast);
        draw_ops(&mut slow);
        assert_pixels_close(fast.premultiplied_pixels(), slow.premultiplied_pixels(), 1);
    }

    #[test]
    fn clear_rect_updates_transparent_and_opaque_flags() {
        let mut c = Canvas2D::new(10, 10);
        assert!(c.all_transparent);
        assert!(!c.known_opaque);

        c.state_mut().fill = Paint::Color(Rgba::BLACK);
        c.fill_rect(0.0, 0.0, 10.0, 10.0);
        assert!(!c.all_transparent);
        assert!(c.known_opaque);

        c.clear_rect(2.0, 2.0, 4.0, 4.0);
        assert!(!c.all_transparent);
        assert!(!c.known_opaque);

        c.clear_rect(0.0, 0.0, 10.0, 10.0);
        assert!(c.all_transparent);
        assert!(!c.known_opaque);
        assert!(c.premultiplied_pixels().iter().all(|&b| b == 0));
    }
}
