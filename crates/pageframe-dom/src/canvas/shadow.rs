use num_traits::ToPrimitive as _;

use super::raster::Mask;

const MAX_SIGMA: f64 = 512.0;

#[inline]
fn usize_to_i64(value: usize) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

#[inline]
fn usize_to_f64(value: usize) -> f64 {
    f64::from(u32::try_from(value).unwrap_or(u32::MAX))
}

pub(crate) fn shadow_mask(
    mask: &Mask,
    blur: f64,
    offset: (f64, f64),
    width: usize,
    height: usize,
) -> Option<Mask> {
    let sigma = (blur / 2.0).min(MAX_SIGMA);
    let radius = if sigma > 0.0 {
        (sigma * 3.0).ceil().to_usize().unwrap_or(0)
    } else {
        0
    };
    let limit = usize_to_f64(width + height + radius);
    let shift_x = offset.0.clamp(-limit, limit).round().to_i64().unwrap_or(0);
    let shift_y = offset.1.clamp(-limit, limit).round().to_i64().unwrap_or(0);
    let mask_left = usize_to_i64(mask.x);
    let mask_top = usize_to_i64(mask.y);
    let mask_width = usize_to_i64(mask.w);
    let mask_height = usize_to_i64(mask.h);
    let rad = usize_to_i64(radius);
    let width_i = usize_to_i64(width);
    let height_i = usize_to_i64(height);
    let x0 = usize::try_from((mask_left + shift_x - rad).clamp(0, width_i)).unwrap_or(0);
    let y0 = usize::try_from((mask_top + shift_y - rad).clamp(0, height_i)).unwrap_or(0);
    let x1 =
        usize::try_from((mask_left + mask_width + shift_x + rad).clamp(0, width_i)).unwrap_or(0);
    let y1 =
        usize::try_from((mask_top + mask_height + shift_y + rad).clamp(0, height_i)).unwrap_or(0);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let (out_width, out_height) = (x1 - x0, y1 - y0);
    let mut cov = vec![0.0f32; out_width * out_height];
    for row in 0..out_height {
        for col in 0..out_width {
            let sx = usize_to_i64(x0 + col) - shift_x;
            let sy = usize_to_i64(y0 + row) - shift_y;
            if let (Ok(src_x), Ok(src_y)) = (usize::try_from(sx), usize::try_from(sy)) {
                cov[row * out_width + col] = mask.at(src_x, src_y);
            }
        }
    }
    if radius > 0 {
        if radius <= 2 {
            let kernel = gaussian(sigma, radius);
            cov = convolve(&cov, out_width, out_height, &kernel, true);
            cov = convolve(&cov, out_width, out_height, &kernel, false);
        } else {
            blur_boxes(&mut cov, out_width, out_height, sigma);
        }
    }
    Some(Mask {
        x: x0,
        y: y0,
        w: out_width,
        h: out_height,
        cov,
    })
}

fn boxes_for_gauss(sigma: f64) -> [usize; 3] {
    let w_ideal = (4.0 * sigma * sigma + 1.0).sqrt();
    let mut wl = w_ideal.floor().to_usize().unwrap_or(1).max(1);
    if wl.is_multiple_of(2) {
        wl = wl.saturating_sub(1).max(1);
    }
    let wu = wl + 2;
    let wl_f = usize_to_f64(wl);
    let m_ideal =
        (12.0 * sigma * sigma - 3.0 * wl_f * wl_f - 12.0 * wl_f - 9.0) / (-4.0 * wl_f - 4.0);
    let count_low = m_ideal.round().clamp(0.0, 3.0).to_usize().unwrap_or(0);
    std::array::from_fn(|idx| (if idx < count_low { wl } else { wu }) / 2)
}

fn blur_boxes(cov: &mut [f32], width: usize, height: usize, sigma: f64) {
    let radii = boxes_for_gauss(sigma);
    let mut scratch = vec![0.0f32; width * height];
    let mut col_sums = vec![0.0f64; width];
    for radius in radii {
        if radius == 0 {
            continue;
        }
        box_blur_h(cov, &mut scratch, width, height, radius);
        box_blur_v(&scratch, cov, &mut col_sums, width, height, radius);
    }
}

fn box_blur_h(src: &[f32], dst: &mut [f32], width: usize, height: usize, radius: usize) {
    let inv = 1.0 / usize_to_f64(2 * radius + 1);
    let init_end = (radius + 1).min(width);
    for row in 0..height {
        let base = row * width;
        let src_row = &src[base..base + width];
        let dst_row = &mut dst[base..base + width];
        let mut sum = 0.0f64;
        for &val in &src_row[..init_end] {
            sum += f64::from(val);
        }
        for col in 0..width {
            dst_row[col] = (sum.max(0.0) * inv).to_f32().unwrap_or(0.0);
            let add = col + radius + 1;
            if add < width {
                sum += f64::from(src_row[add]);
            }
            if col >= radius {
                sum -= f64::from(src_row[col - radius]);
            }
        }
    }
}

fn box_blur_v(
    src: &[f32],
    dst: &mut [f32],
    col_sums: &mut [f64],
    width: usize,
    height: usize,
    radius: usize,
) {
    let inv = 1.0 / usize_to_f64(2 * radius + 1);
    col_sums.fill(0.0);
    let init_end = (radius + 1).min(height);
    for row in 0..init_end {
        let src_row = &src[row * width..(row + 1) * width];
        for (sum, &val) in col_sums.iter_mut().zip(src_row) {
            *sum += f64::from(val);
        }
    }
    for row in 0..height {
        let dst_row = &mut dst[row * width..(row + 1) * width];
        for (out, &sum) in dst_row.iter_mut().zip(col_sums.iter()) {
            *out = (sum.max(0.0) * inv).to_f32().unwrap_or(0.0);
        }
        let add_row = row + radius + 1;
        if add_row < height {
            let add_slice = &src[add_row * width..(add_row + 1) * width];
            for (sum, &val) in col_sums.iter_mut().zip(add_slice) {
                *sum += f64::from(val);
            }
        }
        if row >= radius {
            let sub_slice = &src[(row - radius) * width..(row - radius + 1) * width];
            for (sum, &val) in col_sums.iter_mut().zip(sub_slice) {
                *sum -= f64::from(val);
            }
        }
    }
}

fn gaussian(sigma: f64, radius: usize) -> Vec<f32> {
    let radius_f = usize_to_f64(radius);
    let weights: Vec<f64> = (0..=2 * radius)
        .map(|idx| {
            let dist = usize_to_f64(idx) - radius_f;
            (-(dist * dist) / (2.0 * sigma * sigma)).exp()
        })
        .collect();
    let sum: f64 = weights.iter().sum();
    weights
        .iter()
        .map(|weight| (weight / sum).to_f32().unwrap_or(0.0))
        .collect()
}

fn convolve(
    src: &[f32],
    width: usize,
    height: usize,
    kernel: &[f32],
    horizontal: bool,
) -> Vec<f32> {
    let radius = usize_to_i64(kernel.len() / 2);
    let mut out = vec![0.0; width * height];
    for row in 0..height {
        let row_i = usize_to_i64(row);
        for col in 0..width {
            let col_i = usize_to_i64(col);
            let mut sum = 0.0;
            for (tap, weight) in kernel.iter().enumerate() {
                let offset = usize_to_i64(tap) - radius;
                let (px, py) = if horizontal {
                    (col_i + offset, row_i)
                } else {
                    (col_i, row_i + offset)
                };
                if let (Ok(src_x), Ok(src_y)) = (usize::try_from(px), usize::try_from(py))
                    && src_x < width
                    && src_y < height
                {
                    sum += src[src_y * width + src_x] * weight;
                }
            }
            out[row * width + col] = sum;
        }
    }
    out
}
