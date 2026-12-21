use std::rc::Rc;

use kurbo::{Affine, BezPath, PathEl, Point, Rect, Shape, Stroke, StrokeOpts};
use num_traits::ToPrimitive as _;
use parley::FontContext;

use super::paint::{Clip, CompositeOp, Paint, Source, Target};
use super::raster::{self, FillRule, Mask, rasterize};
use super::shadow::shadow_mask;
use super::text;
use super::{Canvas2D, ClipState, DrawState};

const STROKE_TOLERANCE: f64 = 0.05;
const MAX_DASHES: f64 = 1_000_000.0;

struct SurfaceMut<'a> {
    pixels: &'a mut [u8],
    width: usize,
    height: usize,
    all_transparent: &'a mut bool,
    known_opaque: &'a mut bool,
    dirty: &'a mut bool,
}

fn state_shadow_active(state: &DrawState) -> bool {
    state.shadow_color.a > 0.0
        && (state.shadow_blur > 0.0 || state.shadow_offset_x != 0.0 || state.shadow_offset_y != 0.0)
}

fn target_for<'a>(pixels: &'a mut [u8], width: usize, clip: &'a ClipState) -> Target<'a> {
    let clip = match clip {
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
        pixels,
        width,
        clip,
    }
}

fn draw_mask_with(
    surface: &mut SurfaceMut<'_>,
    state: &DrawState,
    mask: &Mask,
    source: &Source<'_>,
) {
    let alpha = state.global_alpha.to_f32().unwrap_or(0.0);
    let op = state.composite;
    if state_shadow_active(state) {
        let offset = (state.shadow_offset_x, state.shadow_offset_y);
        if let Some(shadow) = shadow_mask(
            mask,
            state.shadow_blur,
            offset,
            surface.width,
            surface.height,
        ) {
            let color = Source::Solid(state.shadow_color.premultiplied(source.alpha_hint()));
            target_for(surface.pixels, surface.width, &state.clip)
                .composite(&shadow, &color, alpha, op);
        }
    }
    target_for(surface.pixels, surface.width, &state.clip).composite(mask, source, alpha, op);
    *surface.all_transparent = false;
    if matches!(op, CompositeOp::DestinationOut | CompositeOp::Xor) {
        *surface.known_opaque = false;
    }
    *surface.dirty = true;
}

fn paint_path_with(
    surface: &mut SurfaceMut<'_>,
    state: &DrawState,
    device: &BezPath,
    rule: FillRule,
    paint: &Paint,
) {
    let Some(mask) = rasterize(device, rule, surface.width, surface.height) else {
        return;
    };
    let Some(source) = Source::from_paint(paint, state.transform) else {
        return;
    };
    draw_mask_with(surface, state, &mask, &source);
}

fn clamp_coord_to_usize(value: f64, limit: u32) -> usize {
    value.clamp(0.0, f64::from(limit)).to_usize().unwrap_or(0)
}

fn approx_eq(lhs: f64, rhs: f64) -> bool {
    (lhs - rhs).abs() < f64::EPSILON
}

impl Canvas2D {
    fn size(&self) -> (usize, usize) {
        (
            usize::try_from(self.width).unwrap_or(0),
            usize::try_from(self.height).unwrap_or(0),
        )
    }

    pub(crate) fn target(&mut self) -> Target<'_> {
        let width = usize::try_from(self.width).unwrap_or(0);
        target_for(&mut self.pixels, width, &self.state.clip)
    }

    pub(super) fn shadow_active(&self) -> bool {
        state_shadow_active(&self.state)
    }

    pub(crate) fn draw_mask(&mut self, mask: &Mask, source: &Source<'_>) {
        let (width, height) = self.size();
        let mut surface = SurfaceMut {
            pixels: &mut self.pixels,
            width,
            height,
            all_transparent: &mut self.all_transparent,
            known_opaque: &mut self.known_opaque,
            dirty: &mut self.dirty,
        };
        draw_mask_with(&mut surface, &self.state, mask, source);
    }

    fn stroke_outline(&self, device: &BezPath) -> Option<BezPath> {
        let transform = self.state.transform;
        let det = transform.determinant();
        if det.abs() < 1e-12 || device.is_empty() {
            return None;
        }
        let is_identity = transform == Affine::IDENTITY;
        let user_owned;
        let user: &BezPath = if is_identity {
            device
        } else {
            user_owned = transform.inverse() * device.clone();
            &user_owned
        };
        let state = &self.state;
        let mut style = Stroke::new(state.line_width)
            .with_join(state.line_join)
            .with_miter_limit(state.miter_limit)
            .with_caps(state.line_cap);
        let tolerance = raster::tolerance_for(user, STROKE_TOLERANCE / det.abs().sqrt())?;
        let period = state.dash.iter().sum::<f64>();
        if period > 0.0 {
            let dash_count = u32::try_from(state.dash.len()).map_or(f64::INFINITY, f64::from);
            let dashes = user.perimeter(tolerance) / period * dash_count;
            if dashes <= MAX_DASHES {
                style = style.with_dashes(state.dash_offset, state.dash.iter().copied());
            }
        }
        let outline = kurbo::stroke(user.iter(), &style, &StrokeOpts::default(), tolerance);
        Some(if is_identity {
            outline
        } else {
            transform * outline
        })
    }

    fn stroke_device(&mut self, device: &BezPath) {
        if let Some(outline) = self.stroke_outline(device) {
            let (width, height) = self.size();
            let mut surface = SurfaceMut {
                pixels: &mut self.pixels,
                width,
                height,
                all_transparent: &mut self.all_transparent,
                known_opaque: &mut self.known_opaque,
                dirty: &mut self.dirty,
            };
            paint_path_with(
                &mut surface,
                &self.state,
                &outline,
                FillRule::NonZero,
                &self.state.stroke,
            );
        }
    }

    pub fn fill(&mut self, rule: FillRule) {
        let (width, height) = self.size();
        let mut surface = SurfaceMut {
            pixels: &mut self.pixels,
            width,
            height,
            all_transparent: &mut self.all_transparent,
            known_opaque: &mut self.known_opaque,
            dirty: &mut self.dirty,
        };
        paint_path_with(
            &mut surface,
            &self.state,
            &self.path.bez,
            rule,
            &self.state.fill,
        );
    }

    pub fn stroke(&mut self) {
        if let Some(outline) = self.stroke_outline(&self.path.bez) {
            let (width, height) = self.size();
            let mut surface = SurfaceMut {
                pixels: &mut self.pixels,
                width,
                height,
                all_transparent: &mut self.all_transparent,
                known_opaque: &mut self.known_opaque,
                dirty: &mut self.dirty,
            };
            paint_path_with(
                &mut surface,
                &self.state,
                &outline,
                FillRule::NonZero,
                &self.state.stroke,
            );
        }
    }

    pub fn clip(&mut self, rule: FillRule) {
        let (width, height) = self.size();
        if let Some(rect) = aligned_clip_rect(&self.path.bez, self.width, self.height) {
            self.clip_aligned_rect(rect, width);
            return;
        }
        let Some(mask) = rasterize(&self.path.bez, rule, width, height) else {
            self.state.clip = ClipState::Rect {
                x0: 0,
                y0: 0,
                x1: 0,
                y1: 0,
            };
            return;
        };
        self.clip_mask(&mask, width, height);
    }

    fn clip_aligned_rect(&mut self, (x0, y0, x1, y1): (usize, usize, usize, usize), width: usize) {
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
                clip[..y0 * width].fill(0.0);
                clip[y1 * width..].fill(0.0);
                for row in y0..y1 {
                    let start = row * width;
                    clip[start..start + x0].fill(0.0);
                    clip[start + x1..start + width].fill(0.0);
                }
            }
        }
    }

    fn clip_mask(&mut self, mask: &Mask, width: usize, height: usize) {
        match &mut self.state.clip {
            ClipState::None => {
                let mut clip = vec![0.0; width * height];
                for row in 0..mask.h {
                    let dst_start = (mask.y + row) * width + mask.x;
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
                    let mut clip = vec![0.0; width * height];
                    let len = ix1 - ix0;
                    for row in iy0..iy1 {
                        let src_start = (row - mask.y) * mask.w + (ix0 - mask.x);
                        let dst_start = row * width + ix0;
                        clip[dst_start..dst_start + len]
                            .copy_from_slice(&mask.cov[src_start..src_start + len]);
                    }
                    self.state.clip = ClipState::Mask(Rc::new(clip));
                }
            }
            ClipState::Mask(old) => {
                let clip = Rc::make_mut(old);
                clip[..mask.y * width].fill(0.0);
                clip[(mask.y + mask.h) * width..].fill(0.0);
                for row in 0..mask.h {
                    let start = (mask.y + row) * width;
                    clip[start..start + mask.x].fill(0.0);
                    clip[start + mask.x + mask.w..start + width].fill(0.0);
                    let src = &mask.cov[row * mask.w..(row + 1) * mask.w];
                    let dst = &mut clip[start + mask.x..start + mask.x + mask.w];
                    for (cov_dst, cov_src) in dst.iter_mut().zip(src) {
                        *cov_dst *= *cov_src;
                    }
                }
            }
        }
    }

    fn rect_path(&self, pos_x: f64, pos_y: f64, width: f64, height: f64) -> Option<BezPath> {
        [pos_x, pos_y, width, height]
            .iter()
            .all(|val| val.is_finite())
            .then(|| {
                self.state.transform
                    * Rect::new(pos_x, pos_y, pos_x + width, pos_y + height).to_path(0.1)
            })
    }

    fn aligned_device_rect(
        &self,
        pos_x: f64,
        pos_y: f64,
        width: f64,
        height: f64,
    ) -> Option<(usize, usize, usize, usize)> {
        if ![pos_x, pos_y, width, height]
            .iter()
            .all(|val| val.is_finite())
        {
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
        let [_, skew_y, skew_x, _, _, _] = self.state.transform.as_coeffs();
        if skew_y != 0.0 || skew_x != 0.0 {
            return None;
        }
        let p0 = self.state.transform * Point::new(pos_x, pos_y);
        let p1 = self.state.transform * Point::new(pos_x + width, pos_y + height);
        if ![p0.x, p0.y, p1.x, p1.y]
            .iter()
            .all(|val| val.is_finite() && val.fract() == 0.0)
        {
            return None;
        }
        let x0 = clamp_coord_to_usize(p0.x.min(p1.x), self.width);
        let y0 = clamp_coord_to_usize(p0.y.min(p1.y), self.height);
        let x1 = clamp_coord_to_usize(p0.x.max(p1.x), self.width);
        let y1 = clamp_coord_to_usize(p0.y.max(p1.y), self.height);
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

    pub fn fill_rect(&mut self, pos_x: f64, pos_y: f64, width: f64, height: f64) {
        if !self.shadow_active()
            && self.state.composite == CompositeOp::SourceOver
            && let Paint::Color(color) = self.state.fill
            && let Some((x0, y0, x1, y1)) = self.aligned_device_rect(pos_x, pos_y, width, height)
        {
            if x0 >= x1 || y0 >= y1 {
                return;
            }
            let alpha = self.state.global_alpha.to_f32().unwrap_or(0.0);
            let src_rgba = color.premultiplied(alpha);
            let a_eff = src_rgba[3];
            if !a_eff.is_finite() || a_eff <= 0.0 {
                return;
            }
            let (cw, ch) = self.size();
            let stride = cw * 4;
            if a_eff >= 1.0 || self.all_transparent {
                let px = [0, 1, 2, 3].map(|idx| {
                    (src_rgba[idx].clamp(0.0, 1.0) * 255.0 + 0.5)
                        .floor()
                        .to_u8()
                        .unwrap_or(0)
                });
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
                let inv = ((1.0 - a_eff) * 65536.0).round().to_u32().unwrap_or(0);
                let add = [0, 1, 2, 3].map(|ch| {
                    (src_rgba[ch].clamp(0.0, 1.0) * 255.0 * 65536.0 + 32768.0)
                        .floor()
                        .to_u32()
                        .unwrap_or(0)
                });
                let px = add.map(|ch| u8::try_from((ch >> 16).min(255)).unwrap_or(0));
                for row in self.pixels[y0 * stride..y1 * stride].chunks_exact_mut(stride) {
                    for dst in row[x0 * 4..x1 * 4].as_chunks_mut::<4>().0 {
                        if dst[3] == 0 {
                            *dst = px;
                            continue;
                        }
                        for (dst_ch, &add_ch) in dst.iter_mut().zip(&add) {
                            *dst_ch =
                                u8::try_from(((add_ch + u32::from(*dst_ch) * inv) >> 16).min(255))
                                    .unwrap_or(255);
                        }
                    }
                }
            }
            self.all_transparent = false;
            self.touch();
            return;
        }
        if let Some(path) = self.rect_path(pos_x, pos_y, width, height) {
            let (surface_w, surface_h) = self.size();
            let mut surface = SurfaceMut {
                pixels: &mut self.pixels,
                width: surface_w,
                height: surface_h,
                all_transparent: &mut self.all_transparent,
                known_opaque: &mut self.known_opaque,
                dirty: &mut self.dirty,
            };
            paint_path_with(
                &mut surface,
                &self.state,
                &path,
                FillRule::NonZero,
                &self.state.fill,
            );
        }
    }

    pub fn stroke_rect(&mut self, pos_x: f64, pos_y: f64, width: f64, height: f64) {
        if width == 0.0 && height == 0.0 {
            return;
        }
        if let Some(path) = self.rect_path(pos_x, pos_y, width, height) {
            self.stroke_device(&path);
        }
    }

    pub fn clear_rect(&mut self, pos_x: f64, pos_y: f64, width: f64, height: f64) {
        if self.all_transparent {
            return;
        }
        if let Some((x0, y0, x1, y1)) = self.aligned_device_rect(pos_x, pos_y, width, height) {
            if x0 >= x1 || y0 >= y1 {
                return;
            }
            let (cw, ch) = self.size();
            let stride = cw * 4;
            if x0 == 0 && x1 == cw {
                self.pixels[y0 * stride..y1 * stride].fill(0);
            } else {
                for row in self.pixels[y0 * stride..y1 * stride].chunks_exact_mut(stride) {
                    row[x0 * 4..x1 * 4].fill(0);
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
        let Some(path) = self.rect_path(pos_x, pos_y, width, height) else {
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
        if segments.iter().any(|seg| !seg.is_finite() || *seg < 0.0) {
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
        (pos_x, pos_y): (f64, f64),
        max_width: Option<f64>,
    ) -> Option<BezPath> {
        if !pos_x.is_finite() || !pos_y.is_finite() {
            return None;
        }
        if let Some(max) = max_width
            && (!max.is_finite() || max <= 0.0)
        {
            return None;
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
        let snap = baseline_snap(self.state.transform, pos_x, pos_y + dy);
        let place = Affine::translate((pos_x, pos_y + dy + snap))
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
        let (width, height) = self.size();
        let Some(mask) = rasterize(&path, FillRule::NonZero, width, height) else {
            return;
        };
        let Some(source) = Source::from_paint(&self.state.fill, self.state.transform) else {
            return;
        };
        let mut surface = SurfaceMut {
            pixels: &mut self.pixels,
            width,
            height,
            all_transparent: &mut self.all_transparent,
            known_opaque: &mut self.known_opaque,
            dirty: &mut self.dirty,
        };
        draw_mask_with(
            &mut surface,
            &self.state,
            &mask.text_contrast(width),
            &source,
        );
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

fn aligned_clip_rect(
    bez: &BezPath,
    width: u32,
    height: u32,
) -> Option<(usize, usize, usize, usize)> {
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
    let is_rect = (approx_eq(p0.y, p1.y)
        && approx_eq(p1.x, p2.x)
        && approx_eq(p2.y, p3.y)
        && approx_eq(p3.x, p0.x))
        || (approx_eq(p0.x, p1.x)
            && approx_eq(p1.y, p2.y)
            && approx_eq(p2.x, p3.x)
            && approx_eq(p3.y, p0.y));
    if !is_rect
        || ![p0.x, p0.y, p2.x, p2.y]
            .iter()
            .all(|val| val.is_finite() && val.fract() == 0.0)
    {
        return None;
    }
    let x0 = clamp_coord_to_usize(p0.x.min(p2.x), width);
    let y0 = clamp_coord_to_usize(p0.y.min(p2.y), height);
    let x1 = clamp_coord_to_usize(p0.x.max(p2.x), width);
    let y1 = clamp_coord_to_usize(p0.y.max(p2.y), height);
    if x0 >= x1 || y0 >= y1 {
        Some((0, 0, 0, 0))
    } else {
        Some((x0, y0, x1, y1))
    }
}

fn baseline_snap(transform: Affine, pos_x: f64, pos_y: f64) -> f64 {
    let [scale_x, skew_y, skew_x, scale_y, _, _] = transform.as_coeffs();
    if skew_y != 0.0 || skew_x != 0.0 || scale_y == 0.0 || scale_x == 0.0 {
        return 0.0;
    }
    let device = (transform * kurbo::Point::new(pos_x, pos_y)).y;
    (device.round() - device) / scale_y
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Rgba;

    fn assert_pixels_close(actual: &[u8], expected: &[u8], tolerance: u8) {
        assert_eq!(actual.len(), expected.len());
        for (idx, (&act, &exp)) in actual.iter().zip(expected).enumerate() {
            assert!(
                act.abs_diff(exp) <= tolerance,
                "byte {idx} mismatch: actual={act}, expected={exp} (tolerance={tolerance})"
            );
        }
    }

    fn force_mask_clip(canvas: &mut Canvas2D, pos_x: f64, pos_y: f64, width: f64, height: f64) {
        let (cw, ch) = canvas.size();
        let path = canvas.rect_path(pos_x, pos_y, width, height).unwrap();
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
        let mut canvas = Canvas2D::new(20, 20);
        canvas.begin_path();
        canvas.rect(2.0, 3.0, 10.0, 8.0);
        canvas.clip(FillRule::NonZero);
        assert!(matches!(
            canvas.state.clip,
            ClipState::Rect {
                x0: 2,
                y0: 3,
                x1: 12,
                y1: 11
            }
        ));

        canvas.save();
        canvas.begin_path();
        canvas.move_to(5.0, 1.0);
        canvas.line_to(15.0, 1.0);
        canvas.line_to(15.0, 6.0);
        canvas.line_to(5.0, 6.0);
        canvas.clip(FillRule::EvenOdd);
        assert!(matches!(
            canvas.state.clip,
            ClipState::Rect {
                x0: 5,
                y0: 3,
                x1: 12,
                y1: 6
            }
        ));

        canvas.begin_path();
        canvas.move_to(14.0, 14.0);
        canvas.line_to(14.0, 18.0);
        canvas.line_to(18.0, 18.0);
        canvas.line_to(18.0, 14.0);
        canvas.line_to(14.0, 14.0);
        canvas.close_path();
        canvas.clip(FillRule::NonZero);
        assert!(matches!(
            canvas.state.clip,
            ClipState::Rect {
                x0: 0,
                y0: 0,
                x1: 0,
                y1: 0
            }
        ));
        canvas.restore();

        assert!(matches!(
            canvas.state.clip,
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

        for canvas in [&mut fast, &mut slow] {
            canvas.state_mut().fill = Paint::Color(Rgba {
                r: 0.2,
                g: 0.6,
                b: 0.9,
                a: 0.8,
            });
            canvas.begin_path();
            canvas.arc(11.0, 10.0, 8.0, 0.0, std::f64::consts::TAU, false);
            canvas.fill(FillRule::NonZero);

            canvas.save();
            canvas.transform(Affine::rotate(0.3));
            canvas.clear_rect(6.0, 2.0, 6.0, 6.0);
            canvas.restore();

            canvas.begin_path();
            canvas.arc(12.0, 12.0, 7.0, 0.0, std::f64::consts::TAU, false);
            canvas.clip(FillRule::NonZero);
            assert!(matches!(canvas.state.clip, ClipState::Mask(_)));
            canvas.state_mut().fill = Paint::Color(Rgba {
                r: 1.0,
                g: 0.1,
                b: 0.2,
                a: 0.5,
            });
            canvas.fill_rect(0.0, 0.0, 24.0, 24.0);
        }

        assert_pixels_close(fast.premultiplied_pixels(), slow.premultiplied_pixels(), 0);
    }

    #[test]
    fn fill_rect_and_clear_rect_match_slow_path() {
        let mut fast = Canvas2D::new(16, 16);
        let mut slow = Canvas2D::new(16, 16);
        force_mask_clip(&mut slow, 0.0, 0.0, 16.0, 16.0);

        let draw_ops = |canvas: &mut Canvas2D| {
            canvas.state_mut().fill = Paint::Color(Rgba {
                r: 0.25,
                g: 0.5,
                b: 0.75,
                a: 1.0,
            });
            canvas.fill_rect(1.0, 2.0, 12.0, 10.0);

            canvas.state_mut().fill = Paint::Color(Rgba {
                r: 0.9,
                g: 0.2,
                b: 0.1,
                a: 0.6,
            });
            canvas.state_mut().global_alpha = 0.5;
            canvas.fill_rect(4.0, 4.0, 10.0, 10.0);

            canvas.state_mut().global_alpha = 0.0;
            canvas.fill_rect(0.0, 0.0, 16.0, 16.0);

            canvas.state_mut().global_alpha = 1.0;
            canvas.begin_path();
            canvas.rect(3.0, 3.0, 8.0, 8.0);
            canvas.clip(FillRule::NonZero);
            canvas.clear_rect(5.0, 5.0, 6.0, 6.0);
        };

        draw_ops(&mut fast);
        draw_ops(&mut slow);
        assert_pixels_close(fast.premultiplied_pixels(), slow.premultiplied_pixels(), 1);
    }

    #[test]
    fn clear_rect_updates_transparent_and_opaque_flags() {
        let mut canvas = Canvas2D::new(10, 10);
        assert!(canvas.all_transparent);
        assert!(!canvas.known_opaque);

        canvas.state_mut().fill = Paint::Color(Rgba::BLACK);
        canvas.fill_rect(0.0, 0.0, 10.0, 10.0);
        assert!(!canvas.all_transparent);
        assert!(canvas.known_opaque);

        canvas.clear_rect(2.0, 2.0, 4.0, 4.0);
        assert!(!canvas.all_transparent);
        assert!(!canvas.known_opaque);

        canvas.clear_rect(0.0, 0.0, 10.0, 10.0);
        assert!(canvas.all_transparent);
        assert!(!canvas.known_opaque);
        assert!(canvas.premultiplied_pixels().iter().all(|&byte| byte == 0));
    }
}
