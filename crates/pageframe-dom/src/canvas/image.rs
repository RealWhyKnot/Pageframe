use kurbo::{Affine, Point, Rect, Shape};
use num_traits::ToPrimitive as _;

use super::paint::{CompositeOp, Source};
use super::raster::{FillRule, rasterize};
use super::{Canvas2D, ClipState};

fn f64_to_i64_saturating(value: f64) -> i64 {
    value.to_i64().unwrap_or_else(|| {
        if value.is_nan() {
            0
        } else if value.is_sign_negative() {
            i64::MIN
        } else {
            i64::MAX
        }
    })
}

struct BlitPlan {
    visible: Rect,
    dst: Rect,
    map: Affine,
    inverse: Affine,
    texels: (i64, i64, i64, i64),
    kind: SourceKind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SourceKind {
    AlphaRgba,
    OpaqueRgba,
    OpaqueBgra,
}

impl SourceKind {
    fn is_opaque(self) -> bool {
        matches!(self, Self::OpaqueRgba | Self::OpaqueBgra)
    }

    fn is_bgra(self) -> bool {
        matches!(self, Self::OpaqueBgra)
    }
}

const COORD_EPS: f64 = 1e-5;
const ZERO_EPS: f64 = 1e-6;

fn is_near_int(value: f64) -> bool {
    (value - value.round()).abs() <= COORD_EPS
}

#[derive(Clone, Copy, Debug)]
pub struct ImageSource<'a> {
    pub width: u32,
    pub height: u32,
    pub premultiplied: &'a [u8],
}

impl ImageSource<'_> {
    #[must_use]
    pub fn premultiply(straight: &[u8]) -> Vec<u8> {
        let mut out = straight.to_vec();
        for px in out.as_chunks_mut::<4>().0 {
            let alpha = u32::from(px[3]);
            if alpha != 255 {
                for channel in &mut px[..3] {
                    *channel =
                        u8::try_from((u32::from(*channel) * alpha + 127) / 255).unwrap_or(255);
                }
            }
        }
        out
    }

    #[must_use]
    pub fn from_bgra(bytes: &[u8], opaque: bool) -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len());
        for px in bytes.as_chunks::<4>().0 {
            if opaque {
                out.extend_from_slice(&[px[2], px[1], px[0], 255]);
            } else {
                let alpha = u32::from(px[3]);
                if alpha == 255 {
                    out.extend_from_slice(&[px[2], px[1], px[0], 255]);
                } else {
                    let premul = |channel: u8| {
                        u8::try_from((u32::from(channel) * alpha + 127) / 255).unwrap_or(255)
                    };
                    out.extend_from_slice(&[premul(px[2]), premul(px[1]), premul(px[0]), px[3]]);
                }
            }
        }
        out
    }

    fn texel(
        &self,
        pos_x: i64,
        pos_y: i64,
        bounds: (i64, i64, i64, i64),
        kind: SourceKind,
    ) -> [f32; 4] {
        let clamped_x = usize::try_from(pos_x.clamp(bounds.0, bounds.2 - 1)).unwrap_or(0);
        let clamped_y = usize::try_from(pos_y.clamp(bounds.1, bounds.3 - 1)).unwrap_or(0);
        let width = usize::try_from(self.width).unwrap_or(0);
        let offset = (clamped_y * width + clamped_x) * 4;
        if kind.is_bgra() {
            [
                f32::from(self.premultiplied[offset + 2]) / 255.0,
                f32::from(self.premultiplied[offset + 1]) / 255.0,
                f32::from(self.premultiplied[offset]) / 255.0,
                1.0,
            ]
        } else {
            std::array::from_fn(|ch| f32::from(self.premultiplied[offset + ch]) / 255.0)
        }
    }

    fn sample(
        &self,
        point: Point,
        bounds: (i64, i64, i64, i64),
        smooth: bool,
        kind: SourceKind,
    ) -> [f32; 4] {
        if !smooth {
            return self.texel(
                f64_to_i64_saturating(point.x.floor()),
                f64_to_i64_saturating(point.y.floor()),
                bounds,
                kind,
            );
        }
        let (fx, fy) = (point.x - 0.5, point.y - 0.5);
        let (x0, y0) = (fx.floor(), fy.floor());
        let (tx, ty) = (
            (fx - x0).to_f32().unwrap_or(0.0),
            (fy - y0).to_f32().unwrap_or(0.0),
        );
        let (x0, y0) = (f64_to_i64_saturating(x0), f64_to_i64_saturating(y0));
        let tl = self.texel(x0, y0, bounds, kind);
        let tr = self.texel(x0 + 1, y0, bounds, kind);
        let bl = self.texel(x0, y0 + 1, bounds, kind);
        let br = self.texel(x0 + 1, y0 + 1, bounds, kind);
        std::array::from_fn(|ch| {
            let top = tl[ch] + (tr[ch] - tl[ch]) * tx;
            let bottom = bl[ch] + (br[ch] - bl[ch]) * tx;
            top + (bottom - top) * ty
        })
    }
}

fn overlap(start: i64, len: u32, size: u32) -> std::ops::Range<i64> {
    clip_span(0..i64::from(len), start, size)
}

fn clip_span(span: std::ops::Range<i64>, offset: i64, size: u32) -> std::ops::Range<i64> {
    clip_span_bounds(span, offset, 0, usize::try_from(size).unwrap_or(0))
}

fn clip_span_bounds(
    span: std::ops::Range<i64>,
    offset: i64,
    clip_start: usize,
    clip_end: usize,
) -> std::ops::Range<i64> {
    let start_bound = i64::try_from(clip_start).unwrap_or(i64::MAX);
    let end_bound = i64::try_from(clip_end).unwrap_or(i64::MAX);
    let lo = span.start.max(start_bound.saturating_sub(offset));
    let hi = span.end.min(end_bound.saturating_sub(offset));
    lo..hi.max(lo)
}

fn normalize(rect: Rect) -> Rect {
    Rect::new(
        rect.x0.min(rect.x1),
        rect.y0.min(rect.y1),
        rect.x0.max(rect.x1),
        rect.y0.max(rect.y1),
    )
}

const SAMPLE_SHIFT: u32 = 8;
const SAMPLE_ONE: u32 = 1 << SAMPLE_SHIFT;
const SAMPLE_HALF: u32 = 1 << (SAMPLE_SHIFT * 2 - 1);

struct LinearSample {
    first: usize,
    second: usize,
    fraction: u32,
}

fn linear_samples(
    pixels: std::ops::Range<usize>,
    scale: f64,
    offset: f64,
    bounds: std::ops::Range<i64>,
) -> Vec<LinearSample> {
    pixels
        .map(|pixel| {
            let source = scale * (pixel.to_f64().unwrap_or(0.0) + 0.5) + offset - 0.5;
            let first = source.floor();
            let fraction = ((source - first) * f64::from(SAMPLE_ONE))
                .round()
                .to_u32()
                .unwrap_or(0);
            let first = f64_to_i64_saturating(first);
            LinearSample {
                first: usize::try_from(first.clamp(bounds.start, bounds.end - 1)).unwrap_or(0),
                second: usize::try_from(
                    first.saturating_add(1).clamp(bounds.start, bounds.end - 1),
                )
                .unwrap_or(0),
                fraction,
            }
        })
        .collect()
}

fn nearest_samples(
    pixels: std::ops::Range<usize>,
    scale: f64,
    offset: f64,
    bounds: std::ops::Range<i64>,
) -> Vec<usize> {
    pixels
        .map(|pixel| {
            let source = scale * (pixel.to_f64().unwrap_or(0.0) + 0.5) + offset;
            usize::try_from(
                f64_to_i64_saturating(source.floor()).clamp(bounds.start, bounds.end - 1),
            )
            .unwrap_or(0)
        })
        .collect()
}

fn downsample_half_row(top: &[u8], bottom: &[u8], destination: &mut [u8], bgra: bool) {
    const CHANNELS: u64 = 0x00ff_00ff_00ff_00ff;
    const CHANNEL_SUMS: u64 = 0x01ff_01ff;
    const ROUND: u64 = 0x0002_0002_0002_0002;
    for ((top, bottom), pixel) in top
        .as_chunks::<8>()
        .0
        .iter()
        .zip(bottom.as_chunks::<8>().0)
        .zip(destination.as_chunks_mut::<4>().0)
    {
        let top = u64::from_le_bytes(*top);
        let bottom = u64::from_le_bytes(*bottom);
        let even = (top & CHANNELS) + (bottom & CHANNELS);
        let odd = ((top >> 8) & CHANNELS) + ((bottom >> 8) & CHANNELS);
        let even = ((even + (even >> 32 & CHANNEL_SUMS) + ROUND) >> 2) & CHANNELS;
        let odd = ((odd + (odd >> 32 & CHANNEL_SUMS) + ROUND) >> 2) & CHANNELS;
        let rgba = (even | (odd << 8)).to_le_bytes();
        *pixel = if bgra {
            [rgba[2], rgba[1], rgba[0], 255]
        } else {
            [rgba[0], rgba[1], rgba[2], rgba[3]]
        };
    }
}

impl Canvas2D {
    pub fn draw_image(&mut self, image: &ImageSource<'_>, src: Rect, dst: Rect) {
        self.draw_image_inner(image, src, dst, SourceKind::AlphaRgba);
    }

    pub fn draw_opaque_image(&mut self, image: &ImageSource<'_>, src: Rect, dst: Rect) {
        self.draw_image_inner(image, src, dst, SourceKind::OpaqueRgba);
    }

    pub fn draw_opaque_bgra_image(&mut self, image: &ImageSource<'_>, src: Rect, dst: Rect) {
        self.draw_image_inner(image, src, dst, SourceKind::OpaqueBgra);
    }

    fn draw_image_inner(
        &mut self,
        image: &ImageSource<'_>,
        src: Rect,
        dst: Rect,
        kind: SourceKind,
    ) {
        let values = [
            src.x0, src.y0, src.x1, src.y1, dst.x0, dst.y0, dst.x1, dst.y1,
        ];
        if values.iter().any(|val| !val.is_finite()) || image.width == 0 || image.height == 0 {
            return;
        }
        let byte_count = u64::from(image.width) * u64::from(image.height);
        if usize::try_from(byte_count).map_or(true, |pixels| pixels > image.premultiplied.len() / 4)
        {
            return;
        }
        let (src, dst) = (normalize(src), normalize(dst));
        if src.width() == 0.0 || src.height() == 0.0 || dst.width() == 0.0 || dst.height() == 0.0 {
            return;
        }
        let bounds = Rect::new(0.0, 0.0, f64::from(image.width), f64::from(image.height));
        let visible = src.intersect(bounds);
        if visible.width() <= 0.0 || visible.height() <= 0.0 {
            return;
        }
        let (sx, sy) = (dst.width() / src.width(), dst.height() / src.height());
        let dst = Rect::new(
            dst.x0 + (visible.x0 - src.x0) * sx,
            dst.y0 + (visible.y0 - src.y0) * sy,
            dst.x0 + (visible.x1 - src.x0) * sx,
            dst.y0 + (visible.y1 - src.y0) * sy,
        );
        let map = self.state.transform
            * Affine::translate((dst.x0, dst.y0))
            * Affine::scale_non_uniform(sx, sy)
            * Affine::translate((-visible.x0, -visible.y0));
        if map.determinant().abs() < 1e-12 {
            return;
        }
        let inverse = map.inverse();
        let texels = (
            f64_to_i64_saturating(visible.x0.floor()),
            f64_to_i64_saturating(visible.y0.floor()),
            f64_to_i64_saturating(visible.x1.ceil()),
            f64_to_i64_saturating(visible.y1.ceil()),
        );
        let plan = BlitPlan {
            visible,
            dst,
            map,
            inverse,
            texels,
            kind,
        };
        if self.try_fast_draw_image(image, &plan) {
            return;
        }
        let device = self.state.transform * dst.to_path(0.1);
        let width = usize::try_from(self.width).unwrap_or(0);
        let height = usize::try_from(self.height).unwrap_or(0);
        let Some(mask) = rasterize(&device, FillRule::NonZero, width, height) else {
            return;
        };
        let smooth = self.state.image_smoothing;
        let sampler = |pt: Point| image.sample(inverse * pt, texels, smooth, kind);
        self.draw_mask(&mask, &Source::Image(&sampler));
    }

    fn try_fast_draw_image(&mut self, image: &ImageSource<'_>, plan: &BlitPlan) -> bool {
        let BlitPlan {
            visible,
            dst,
            map,
            inverse,
            texels,
            kind,
        } = *plan;
        let [scale_x, skew_y, skew_x, scale_y, tx, ty] = map.as_coeffs();
        let rect_clip = matches!(self.state.clip, ClipState::None | ClipState::Rect { .. });
        let axis_aligned = skew_y.abs() <= ZERO_EPS && skew_x.abs() <= ZERO_EPS;
        let quarter_turn = scale_x.abs() <= ZERO_EPS && scale_y.abs() <= ZERO_EPS;
        let simple_state = (self.state.global_alpha - 1.0).abs() < f64::EPSILON
            && self.state.composite == CompositeOp::SourceOver
            && rect_clip
            && !self.shadow_active();
        if !simple_state || (!axis_aligned && !quarter_turn) {
            return false;
        }
        if axis_aligned
            && (scale_x - 1.0).abs() <= ZERO_EPS
            && (scale_y - 1.0).abs() <= ZERO_EPS
            && [tx, ty, visible.x0, visible.y0, visible.x1, visible.y1]
                .iter()
                .all(|&coordinate| is_near_int(coordinate))
        {
            let offset_x = f64_to_i64_saturating(tx.round());
            let offset_y = f64_to_i64_saturating(ty.round());
            let rounded = Rect::new(
                visible.x0.round(),
                visible.y0.round(),
                visible.x1.round(),
                visible.y1.round(),
            );
            if kind.is_opaque() || self.all_transparent {
                self.copy_image_rows(image, rounded, offset_x, offset_y, kind);
            } else {
                self.blend_image_rows(image, rounded, offset_x, offset_y);
            }
            return true;
        }
        if !kind.is_opaque() {
            return false;
        }
        let device = self.state.transform.transform_rect_bbox(dst);
        if ![device.x0, device.y0, device.x1, device.y1]
            .iter()
            .all(|&coordinate| is_near_int(coordinate))
            || !inverse.as_coeffs().iter().all(|value| value.is_finite())
        {
            return false;
        }
        let device = Rect::new(
            device.x0.round(),
            device.y0.round(),
            device.x1.round(),
            device.y1.round(),
        );
        if axis_aligned {
            let expected = map.transform_rect_bbox(visible);
            let same_bbox = (device.x0 - expected.x0).abs() <= COORD_EPS
                && (device.y0 - expected.y0).abs() <= COORD_EPS
                && (device.x1 - expected.x1).abs() <= COORD_EPS
                && (device.y1 - expected.y1).abs() <= COORD_EPS;
            let half_size = (scale_x - 0.5).abs() <= ZERO_EPS
                && (scale_y - 0.5).abs() <= ZERO_EPS
                && [tx, ty, visible.x0, visible.y0, visible.x1, visible.y1]
                    .iter()
                    .all(|&coordinate| is_near_int(coordinate))
                && same_bbox;
            self.scale_opaque_image(image, device, inverse, texels, half_size, kind);
        } else {
            self.scale_opaque_rotated_image(image, device, inverse, texels, kind);
        }
        true
    }

    fn rect_clip_bounds(&self) -> (usize, usize, usize, usize) {
        match self.state.clip {
            ClipState::None => (
                0,
                0,
                usize::try_from(self.width).unwrap_or(0),
                usize::try_from(self.height).unwrap_or(0),
            ),
            ClipState::Rect { x0, y0, x1, y1 } => (x0, y0, x1, y1),
            ClipState::Mask(_) => (0, 0, 0, 0),
        }
    }

    fn clipped_image_spans(
        &self,
        src: Rect,
        offset_x: i64,
        offset_y: i64,
    ) -> Option<(std::ops::Range<i64>, std::ops::Range<i64>)> {
        let (cx0, cy0, cx1, cy1) = self.rect_clip_bounds();
        let columns = clip_span_bounds(
            f64_to_i64_saturating(src.x0)..f64_to_i64_saturating(src.x1),
            offset_x,
            cx0,
            cx1,
        );
        let rows = clip_span_bounds(
            f64_to_i64_saturating(src.y0)..f64_to_i64_saturating(src.y1),
            offset_y,
            cy0,
            cy1,
        );
        if columns.is_empty() || rows.is_empty() {
            None
        } else {
            Some((columns, rows))
        }
    }

    fn scale_opaque_image(
        &mut self,
        image: &ImageSource<'_>,
        device: Rect,
        inverse: Affine,
        texels: (i64, i64, i64, i64),
        half_size: bool,
        kind: SourceKind,
    ) {
        let (cx0, cy0, cx1, cy1) = self.rect_clip_bounds();
        let clip_rect = Rect::new(
            cx0.to_f64().unwrap_or(0.0),
            cy0.to_f64().unwrap_or(0.0),
            cx1.to_f64().unwrap_or(0.0),
            cy1.to_f64().unwrap_or(0.0),
        );
        let device = device.intersect(clip_rect);
        if device.width() <= 0.0 || device.height() <= 0.0 {
            return;
        }
        let columns = device.x0.to_usize().unwrap_or(0)..device.x1.to_usize().unwrap_or(0);
        let rows = device.y0.to_usize().unwrap_or(0)..device.y1.to_usize().unwrap_or(0);
        let [x_scale, _, _, y_scale, x_offset, y_offset] = inverse.as_coeffs();
        let self_width = usize::try_from(self.width).unwrap_or(0);
        let self_height = usize::try_from(self.height).unwrap_or(0);
        let source_stride = usize::try_from(image.width).unwrap_or(0) * 4;
        let stride = self_width * 4;
        let row_start = columns.start * 4;
        let row_end = columns.end * 4;
        let full_cover = columns.start == 0
            && columns.end == self_width
            && rows.start == 0
            && rows.end == self_height;
        let destination = self.pixels[rows.start * stride..rows.end * stride]
            .chunks_exact_mut(stride)
            .map(|row| &mut row[row_start..row_end]);
        let bgra = kind.is_bgra();
        if self.state.image_smoothing && half_size {
            let source_x = (x_scale * columns.start.to_f64().unwrap_or(0.0) + x_offset)
                .round()
                .to_usize()
                .unwrap_or(0)
                * 4;
            let source_y = (y_scale * rows.start.to_f64().unwrap_or(0.0) + y_offset)
                .round()
                .to_usize()
                .unwrap_or(0);
            let source_end = source_x + (row_end - row_start) * 2;
            for (row, out) in destination.enumerate() {
                let top = (source_y + row * 2) * source_stride;
                let bottom = top + source_stride;
                downsample_half_row(
                    &image.premultiplied[top + source_x..top + source_end],
                    &image.premultiplied[bottom + source_x..bottom + source_end],
                    out,
                    bgra,
                );
            }
        } else if self.state.image_smoothing {
            let xs = linear_samples(columns, x_scale, x_offset, texels.0..texels.2);
            let ys = linear_samples(rows, y_scale, y_offset, texels.1..texels.3);
            let (r_idx, b_idx) = if bgra { (2, 0) } else { (0, 2) };
            for (out, y_sample) in destination.zip(ys) {
                let top = &image.premultiplied[y_sample.first * source_stride..][..source_stride];
                let bottom =
                    &image.premultiplied[y_sample.second * source_stride..][..source_stride];
                let top = top.as_chunks::<4>().0;
                let bottom = bottom.as_chunks::<4>().0;
                let lower = y_sample.fraction;
                let upper = SAMPLE_ONE - lower;
                for (pixel, x_sample) in out.as_chunks_mut::<4>().0.iter_mut().zip(&xs) {
                    let right = x_sample.fraction;
                    let left = SAMPLE_ONE - right;
                    let tl = top[x_sample.first];
                    let tr = top[x_sample.second];
                    let bl = bottom[x_sample.first];
                    let br = bottom[x_sample.second];
                    let blend = |ch: usize| -> u8 {
                        let top_mix = u32::from(tl[ch]) * left + u32::from(tr[ch]) * right;
                        let bot_mix = u32::from(bl[ch]) * left + u32::from(br[ch]) * right;
                        u8::try_from(
                            (top_mix * upper + bot_mix * lower + SAMPLE_HALF) >> (SAMPLE_SHIFT * 2),
                        )
                        .unwrap_or(255)
                    };
                    *pixel = [blend(r_idx), blend(1), blend(b_idx), 255];
                }
            }
        } else {
            let xs = nearest_samples(columns, x_scale, x_offset, texels.0..texels.2);
            let ys = nearest_samples(rows, y_scale, y_offset, texels.1..texels.3);
            for (out, row_idx) in destination.zip(ys) {
                let source = &image.premultiplied[row_idx * source_stride..][..source_stride];
                let source = source.as_chunks::<4>().0;
                for (pixel, &col_idx) in out.as_chunks_mut::<4>().0.iter_mut().zip(&xs) {
                    let px = source[col_idx];
                    *pixel = if bgra { [px[2], px[1], px[0], 255] } else { px };
                }
            }
        }
        self.all_transparent = false;
        if full_cover {
            self.known_opaque = true;
        }
        self.touch();
    }

    fn scale_opaque_rotated_image(
        &mut self,
        image: &ImageSource<'_>,
        device: Rect,
        inverse: Affine,
        texels: (i64, i64, i64, i64),
        kind: SourceKind,
    ) {
        let (cx0, cy0, cx1, cy1) = self.rect_clip_bounds();
        let clip_rect = Rect::new(
            cx0.to_f64().unwrap_or(0.0),
            cy0.to_f64().unwrap_or(0.0),
            cx1.to_f64().unwrap_or(0.0),
            cy1.to_f64().unwrap_or(0.0),
        );
        let device = device.intersect(clip_rect);
        if device.width() <= 0.0 || device.height() <= 0.0 {
            return;
        }
        let columns = device.x0.to_usize().unwrap_or(0)..device.x1.to_usize().unwrap_or(0);
        let rows = device.y0.to_usize().unwrap_or(0)..device.y1.to_usize().unwrap_or(0);
        let [_, y_from_col, x_from_row, _, x_offset, y_offset] = inverse.as_coeffs();
        let self_width = usize::try_from(self.width).unwrap_or(0);
        let self_height = usize::try_from(self.height).unwrap_or(0);
        let source_width = usize::try_from(image.width).unwrap_or(0);
        let stride = self_width * 4;
        let row_start = columns.start * 4;
        let row_end = columns.end * 4;
        let full_cover = columns.start == 0
            && columns.end == self_width
            && rows.start == 0
            && rows.end == self_height;
        let src_pxs = image.premultiplied.as_chunks::<4>().0;
        let destination = self.pixels[rows.start * stride..rows.end * stride]
            .chunks_exact_mut(stride)
            .map(|row| &mut row[row_start..row_end]);
        let bgra = kind.is_bgra();
        if self.state.image_smoothing {
            let col_ys = linear_samples(columns, y_from_col, y_offset, texels.1..texels.3);
            let row_xs = linear_samples(rows, x_from_row, x_offset, texels.0..texels.2);
            let (r_idx, b_idx) = if bgra { (2, 0) } else { (0, 2) };
            for (out, x_sample) in destination.zip(row_xs) {
                let right = x_sample.fraction;
                let left = SAMPLE_ONE - right;
                let x0 = x_sample.first;
                let x1 = x_sample.second;
                for (pixel, y_sample) in out.as_chunks_mut::<4>().0.iter_mut().zip(&col_ys) {
                    let lower = y_sample.fraction;
                    let upper = SAMPLE_ONE - lower;
                    let top_off = y_sample.first * source_width;
                    let bot_off = y_sample.second * source_width;
                    let tl = src_pxs[top_off + x0];
                    let tr = src_pxs[top_off + x1];
                    let bl = src_pxs[bot_off + x0];
                    let br = src_pxs[bot_off + x1];
                    let blend = |ch: usize| -> u8 {
                        let top_mix = u32::from(tl[ch]) * left + u32::from(tr[ch]) * right;
                        let bot_mix = u32::from(bl[ch]) * left + u32::from(br[ch]) * right;
                        u8::try_from(
                            (top_mix * upper + bot_mix * lower + SAMPLE_HALF) >> (SAMPLE_SHIFT * 2),
                        )
                        .unwrap_or(255)
                    };
                    *pixel = [blend(r_idx), blend(1), blend(b_idx), 255];
                }
            }
        } else {
            let col_ys = nearest_samples(columns, y_from_col, y_offset, texels.1..texels.3);
            let row_xs = nearest_samples(rows, x_from_row, x_offset, texels.0..texels.2);
            for (out, col_idx) in destination.zip(row_xs) {
                for (pixel, &row_idx) in out.as_chunks_mut::<4>().0.iter_mut().zip(&col_ys) {
                    let px = src_pxs[row_idx * source_width + col_idx];
                    *pixel = if bgra { [px[2], px[1], px[0], 255] } else { px };
                }
            }
        }
        self.all_transparent = false;
        if full_cover {
            self.known_opaque = true;
        }
        self.touch();
    }

    fn copy_image_rows(
        &mut self,
        image: &ImageSource<'_>,
        src: Rect,
        offset_x: i64,
        offset_y: i64,
        kind: SourceKind,
    ) {
        let Some((columns, rows)) = self.clipped_image_spans(src, offset_x, offset_y) else {
            return;
        };
        let full_cover = kind.is_opaque()
            && columns.start + offset_x == 0
            && columns.end + offset_x == i64::from(self.width)
            && rows.start + offset_y == 0
            && rows.end + offset_y == i64::from(self.height);
        let bytes = usize::try_from(columns.end - columns.start).unwrap_or(0) * 4;
        let src_width = usize::try_from(image.width).unwrap_or(0);
        let dst_width = usize::try_from(self.width).unwrap_or(0);
        let col_start = usize::try_from(columns.start).unwrap_or(0);
        let dst_col_start = usize::try_from(columns.start + offset_x).unwrap_or(0);
        if kind.is_bgra() {
            for row in rows {
                let from = (usize::try_from(row).unwrap_or(0) * src_width + col_start) * 4;
                let to =
                    (usize::try_from(row + offset_y).unwrap_or(0) * dst_width + dst_col_start) * 4;
                for (dst_px, src_px) in self.pixels[to..to + bytes]
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(image.premultiplied[from..from + bytes].as_chunks::<4>().0)
                {
                    *dst_px = [src_px[2], src_px[1], src_px[0], 255];
                }
            }
        } else {
            for row in rows {
                let from = (usize::try_from(row).unwrap_or(0) * src_width + col_start) * 4;
                let to =
                    (usize::try_from(row + offset_y).unwrap_or(0) * dst_width + dst_col_start) * 4;
                self.pixels[to..to + bytes]
                    .copy_from_slice(&image.premultiplied[from..from + bytes]);
            }
        }
        self.all_transparent = false;
        if full_cover {
            self.known_opaque = true;
        }
        self.touch();
    }

    fn blend_image_rows(
        &mut self,
        image: &ImageSource<'_>,
        src: Rect,
        offset_x: i64,
        offset_y: i64,
    ) {
        let Some((columns, rows)) = self.clipped_image_spans(src, offset_x, offset_y) else {
            return;
        };
        let bytes = usize::try_from(columns.end - columns.start).unwrap_or(0) * 4;
        let src_width = usize::try_from(image.width).unwrap_or(0);
        let dst_width = usize::try_from(self.width).unwrap_or(0);
        let col_start = usize::try_from(columns.start).unwrap_or(0);
        let dst_col_start = usize::try_from(columns.start + offset_x).unwrap_or(0);
        for row in rows {
            let from = (usize::try_from(row).unwrap_or(0) * src_width + col_start) * 4;
            let to = (usize::try_from(row + offset_y).unwrap_or(0) * dst_width + dst_col_start) * 4;
            let src_pxs = image.premultiplied[from..from + bytes].as_chunks::<4>().0;
            let dst_pxs = self.pixels[to..to + bytes].as_chunks_mut::<4>().0;
            for (src_px, dst_px) in src_pxs.iter().zip(dst_pxs) {
                let sa = src_px[3];
                if sa == 255 {
                    *dst_px = *src_px;
                } else if sa != 0 {
                    let inv = 255 - u32::from(sa);
                    for ch in 0..4 {
                        let blended =
                            u8::try_from((u32::from(dst_px[ch]) * inv + 127) / 255).unwrap_or(255);
                        dst_px[ch] = src_px[ch].saturating_add(blended);
                    }
                }
            }
        }
        self.all_transparent = false;
        self.touch();
    }

    #[must_use]
    pub fn get_image_data(&self, pos_x: i64, pos_y: i64, width: u32, height: u32) -> Vec<u8> {
        let self_width = usize::try_from(self.width).unwrap_or(0);
        let out_width = usize::try_from(width).unwrap_or(0);
        let out_height = usize::try_from(height).unwrap_or(0);
        let mut out = vec![0u8; out_width * out_height * 4];
        let rows = overlap(pos_y, height, self.height);
        let cols = overlap(pos_x, width, self.width);
        for row in rows {
            let sy = pos_y + row;
            let row_idx = usize::try_from(row).unwrap_or(0);
            let src_row = usize::try_from(sy).unwrap_or(0);
            for col in cols.clone() {
                let sx = pos_x + col;
                let col_idx = usize::try_from(col).unwrap_or(0);
                let src_col = usize::try_from(sx).unwrap_or(0);
                let src_idx = (src_row * self_width + src_col) * 4;
                let dst_idx = (row_idx * out_width + col_idx) * 4;
                let px = &self.pixels[src_idx..src_idx + 4];
                let alpha = u32::from(px[3]);
                out[dst_idx + 3] = px[3];
                for ch in 0..3 {
                    if let Some(val) = (u32::from(px[ch]) * 255 + alpha / 2).checked_div(alpha) {
                        out[dst_idx + ch] = u8::try_from(val.min(255)).unwrap_or(255);
                    }
                }
            }
        }
        out
    }

    pub fn put_image_data(
        &mut self,
        data: &[u8],
        (width, height): (u32, u32),
        (dx, dy): (i64, i64),
        dirty: Rect,
    ) {
        let dirty =
            normalize(dirty).intersect(Rect::new(0.0, 0.0, f64::from(width), f64::from(height)));
        let (x0, y0) = (
            f64_to_i64_saturating(dirty.x0.floor().max(0.0)),
            f64_to_i64_saturating(dirty.y0.floor().max(0.0)),
        );
        let (x1, y1) = (
            f64_to_i64_saturating(dirty.x1.ceil()),
            f64_to_i64_saturating(dirty.y1.ceil()),
        );
        let rows = clip_span(y0..y1, dy, self.height);
        let cols = clip_span(x0..x1, dx, self.width);
        let src_width = usize::try_from(width).unwrap_or(0);
        let dst_width = usize::try_from(self.width).unwrap_or(0);
        let mut wrote_any = false;
        let mut any_non_opaque = false;
        for row in rows {
            let ty = dy + row;
            let row_idx = usize::try_from(row).unwrap_or(0);
            let tile_row = usize::try_from(ty).unwrap_or(0);
            for col in cols.clone() {
                let tx = dx + col;
                let col_idx = usize::try_from(col).unwrap_or(0);
                let tile_col = usize::try_from(tx).unwrap_or(0);
                let src_idx = (row_idx * src_width + col_idx) * 4;
                let dst_idx = (tile_row * dst_width + tile_col) * 4;
                let Some(px) = data.get(src_idx..src_idx + 4) else {
                    continue;
                };
                wrote_any = true;
                if px[3] < 255 {
                    any_non_opaque = true;
                }
                let alpha = u32::from(px[3]);
                for ch in 0..3 {
                    self.pixels[dst_idx + ch] =
                        u8::try_from((u32::from(px[ch]) * alpha + 127) / 255).unwrap_or(255);
                }
                self.pixels[dst_idx + 3] = px[3];
            }
        }
        if wrote_any {
            self.all_transparent = false;
        }
        if any_non_opaque {
            self.known_opaque = false;
        }
        self.touch();
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::canvas::Rgba;
    use crate::canvas::paint::Paint;

    fn assert_pixels_close(actual: &[u8], expected: &[u8], tolerance: u8) {
        assert_eq!(actual.len(), expected.len());
        for (idx, (&act, &exp)) in actual.iter().zip(expected).enumerate() {
            assert!(
                act.abs_diff(exp) <= tolerance,
                "byte {idx} mismatch: actual={act}, expected={exp} (tolerance={tolerance})"
            );
        }
    }

    fn force_full_mask_clip(canvas: &mut Canvas2D) {
        let len = usize::try_from(canvas.width()).unwrap_or(0)
            * usize::try_from(canvas.height()).unwrap_or(0);
        canvas.state.clip = ClipState::Mask(Rc::new(vec![1.0; len]));
    }

    #[test]
    fn one_to_one_draw_image_matches_slow_path_on_empty_nonempty_and_clipped() {
        let straight = vec![
            0, 0, 0, 0, 255, 0, 0, 255, 0, 200, 100, 128, 50, 100, 200, 64, 10, 20, 30, 255, 0, 0,
            0, 0, 200, 50, 150, 180, 255, 255, 255, 200, 100, 150, 200, 255, 40, 80, 120, 90, 0,
            255, 0, 255, 0, 0, 0, 0, 255, 128, 0, 192, 12, 34, 56, 78, 90, 120, 150, 255, 10, 20,
            30, 1,
        ];
        let premul = ImageSource::premultiply(&straight);
        let src_img = ImageSource {
            width: 4,
            height: 4,
            premultiplied: &premul,
        };
        let src_rect = Rect::new(0.0, 0.0, 4.0, 4.0);
        let dst_rect = Rect::new(2.0, 1.0, 6.0, 5.0);

        let mut fast_empty = Canvas2D::new(8, 8);
        fast_empty.draw_image(&src_img, src_rect, dst_rect);
        assert!(!fast_empty.all_transparent);
        assert!(!fast_empty.is_known_opaque());

        let mut slow_empty = Canvas2D::new(8, 8);
        force_full_mask_clip(&mut slow_empty);
        slow_empty.draw_image(&src_img, src_rect, dst_rect);
        assert_pixels_close(
            fast_empty.premultiplied_pixels(),
            slow_empty.premultiplied_pixels(),
            0,
        );

        let mut fast = Canvas2D::new(8, 8);
        fast.state_mut().fill = Paint::Color(Rgba {
            r: 0.2,
            g: 0.4,
            b: 0.6,
            a: 0.8,
        });
        fast.fill_rect(0.0, 0.0, 8.0, 8.0);
        let mut slow = fast.clone();
        force_full_mask_clip(&mut slow);

        fast.draw_image(&src_img, src_rect, dst_rect);
        slow.draw_image(&src_img, src_rect, dst_rect);
        assert_pixels_close(fast.premultiplied_pixels(), slow.premultiplied_pixels(), 1);

        fast.begin_path();
        fast.rect(3.0, 2.0, 2.0, 2.0);
        fast.clip(FillRule::NonZero);
        slow.begin_path();
        slow.rect(3.0, 2.0, 2.0, 2.0);
        slow.clip(FillRule::NonZero);

        fast.draw_image(&src_img, src_rect, Rect::new(1.0, 1.0, 5.0, 5.0));
        slow.draw_image(&src_img, src_rect, Rect::new(1.0, 1.0, 5.0, 5.0));
        assert_pixels_close(fast.premultiplied_pixels(), slow.premultiplied_pixels(), 1);
    }

    #[test]
    fn scale_opaque_image_respects_clip_rect_and_tracks_known_opaque() {
        let mut pixels = Vec::with_capacity(8 * 8 * 4);
        for row in 0..8u8 {
            for col in 0..8u8 {
                pixels.extend_from_slice(&[col * 30, row * 30, 200, 255]);
            }
        }
        let img = ImageSource {
            width: 8,
            height: 8,
            premultiplied: &pixels,
        };

        let mut fast = Canvas2D::new(12, 12);
        fast.begin_path();
        fast.rect(2.0, 2.0, 6.0, 6.0);
        fast.clip(FillRule::NonZero);
        fast.draw_opaque_image(
            &img,
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Rect::new(0.0, 0.0, 10.0, 10.0),
        );
        assert!(!fast.is_known_opaque());

        let mut slow = Canvas2D::new(12, 12);
        slow.begin_path();
        slow.rect(2.0, 2.0, 6.0, 6.0);
        slow.clip(FillRule::NonZero);
        force_full_mask_clip(&mut slow);
        slow.begin_path();
        slow.rect(2.0, 2.0, 6.0, 6.0);
        slow.clip(FillRule::NonZero);
        slow.draw_opaque_image(
            &img,
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Rect::new(0.0, 0.0, 10.0, 10.0),
        );
        assert_pixels_close(fast.premultiplied_pixels(), slow.premultiplied_pixels(), 1);

        let mut half = Canvas2D::new(4, 4);
        half.draw_opaque_image(
            &img,
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Rect::new(0.0, 0.0, 4.0, 4.0),
        );
        assert!(half.is_known_opaque());

        let mut nearest = Canvas2D::new(12, 12);
        nearest.state_mut().image_smoothing = false;
        nearest.begin_path();
        nearest.rect(1.0, 1.0, 5.0, 5.0);
        nearest.clip(FillRule::NonZero);
        nearest.draw_opaque_image(
            &img,
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Rect::new(0.0, 0.0, 10.0, 10.0),
        );
        assert_eq!(nearest.premultiplied_pixels()[0..4], [0, 0, 0, 0]);
        assert_eq!(nearest.premultiplied_pixels()[(2 * 12 + 2) * 4 + 3], 255);
    }

    #[test]
    fn put_image_data_updates_known_opaque() {
        let mut canvas = Canvas2D::new(4, 4);
        canvas.state_mut().fill = Paint::Color(Rgba::BLACK);
        canvas.fill_rect(0.0, 0.0, 4.0, 4.0);
        assert!(canvas.is_known_opaque());

        let opaque = [
            10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 1, 2, 3, 255,
        ];
        canvas.put_image_data(&opaque, (2, 2), (0, 0), Rect::new(0.0, 0.0, 2.0, 2.0));
        assert!(canvas.is_known_opaque());

        let translucent = [10, 20, 30, 128];
        canvas.put_image_data(&translucent, (1, 1), (1, 1), Rect::new(0.0, 0.0, 1.0, 1.0));
        assert!(!canvas.is_known_opaque());
    }

    #[test]
    fn from_bgra_swaps_channels_and_forces_opaque_alpha() {
        let bgra = [40, 120, 220, 0, 10, 20, 30, 128];
        assert_eq!(
            ImageSource::from_bgra(&bgra, true),
            [220, 120, 40, 255, 30, 20, 10, 255]
        );
        assert_eq!(
            ImageSource::from_bgra(&bgra, false),
            [0, 0, 0, 0, 15, 10, 5, 128]
        );
    }
}
