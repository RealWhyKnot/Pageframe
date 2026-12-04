use num_traits::ToPrimitive as _;

const NO_BLUR_SIGMA: f64 = 1.0 / 3.0;
const SMALL_SIGMA: f64 = 2.0;
const MAX_SIGMA: f64 = 135.0;
const GOOD_ENOUGH: f64 = 0.01;
const MAX_TAPS: usize = 6;

pub(super) fn mask_blur(mask: &mut [u8], width: usize, height: usize, sigma: f64) {
    if sigma < NO_BLUR_SIGMA || width == 0 || height == 0 {
        return;
    }
    if sigma < SMALL_SIGMA {
        let kernel = gauss_kernel(sigma);
        columns(mask, width, height, |line, out| {
            gauss_line(line, out, &kernel);
        });
        rows(mask, width, |line, out| gauss_line(line, out, &kernel));
    } else {
        let plan = BoxPlan::new(sigma.min(MAX_SIGMA));
        rows(mask, width, |line, out| plan.blur(line, out));
        columns(mask, width, height, |line, out| plan.blur(line, out));
    }
}

fn rows(mask: &mut [u8], width: usize, blur: impl Fn(&[u8], &mut [u8])) {
    let mut out = vec![0; width];
    for row in mask.chunks_exact_mut(width) {
        blur(row, &mut out);
        row.copy_from_slice(&out);
    }
}

fn columns(mask: &mut [u8], width: usize, height: usize, blur: impl Fn(&[u8], &mut [u8])) {
    let mut line = vec![0; height];
    let mut out = vec![0; height];
    for col in 0..width {
        for (row, value) in line.iter_mut().enumerate() {
            *value = mask[row * width + col];
        }
        blur(&line, &mut out);
        for (row, value) in out.iter().enumerate() {
            mask[row * width + col] = *value;
        }
    }
}

fn bessel(arg: f64, first: f64, next: impl Fn(f64) -> f64) -> f64 {
    let quarter = arg * arg / 4.0;
    let (mut sum, mut factor, mut step) = (first, first, 1.0);
    while factor > 1e-6 {
        factor *= quarter / next(step);
        sum += factor;
        step += 1.0;
    }
    sum
}

fn gauss_kernel(sigma: f64) -> Vec<u32> {
    let variance = sigma * sigma;
    let scale = variance.exp();
    let mut bessels = [0.0; MAX_TAPS];
    bessels[0] = bessel(variance, 1.0, |step| step * step);
    bessels[1] = bessel(variance, variance / 2.0, |step| step * (step + 1.0));
    let mut taps = vec![bessels[0] / scale, bessels[1] / scale];
    let mut order: usize = 1;
    while taps[order] > GOOD_ENOUGH && order + 1 < MAX_TAPS {
        let order_f64 = f64::from(u32::try_from(order).unwrap_or(0));
        bessels[order + 1] = -(2.0 * order_f64 / variance) * bessels[order] + bessels[order - 1];
        taps.push(bessels[order + 1] / scale);
        order += 1;
    }
    taps.truncate(order);
    let sides = |taps: &[f64]| taps.iter().skip(1).rev().map(|tap| 2.0 * tap).sum::<f64>();
    let total = sides(&taps) + taps[0];
    for tap in &mut taps {
        *tap /= total;
    }
    taps[0] = 1.0 - sides(&taps);
    taps.iter()
        .map(|tap| (tap * 65536.0).round().to_u32().unwrap_or(0))
        .collect()
}

fn gauss_line(line: &[u8], out: &mut [u8], kernel: &[u32]) {
    let radius = kernel.len().saturating_sub(1);
    for (idx, slot) in out.iter_mut().enumerate() {
        let start = idx.saturating_sub(radius);
        let end = (idx + radius + 1).min(line.len());
        let sum: u32 = line[start..end]
            .iter()
            .enumerate()
            .map(|(pos, &sample)| {
                let offset = (start + pos).abs_diff(idx);
                ((u32::from(sample) << 8) * kernel[offset]) >> 16
            })
            .sum();
        *slot = u8::try_from(((sum + 0x80) >> 8).min(255)).unwrap_or(255);
    }
}

struct BoxPlan {
    windows: [usize; 3],
    border: usize,
    weight: u64,
}

impl BoxPlan {
    fn new(sigma: f64) -> Self {
        let window = (sigma * 3.0 * (2.0 * std::f64::consts::PI).sqrt() / 4.0 + 0.5)
            .floor()
            .to_usize()
            .unwrap_or(1)
            .max(1);
        let odd = window % 2 == 1;
        let border = if odd {
            3 * ((window - 1) / 2)
        } else {
            3 * (window / 2) - 1
        };
        let window_f64 = f64::from(u32::try_from(window).unwrap_or(1));
        let cube = window_f64 * window_f64 * window_f64;
        let divisor = if odd {
            cube
        } else {
            cube + window_f64 * window_f64
        };
        Self {
            windows: [window, window, if odd { window } else { window + 1 }],
            border,
            weight: (4_294_967_296.0 / divisor).round().to_u64().unwrap_or(0),
        }
    }

    fn blur(&self, line: &[u8], out: &mut [u8]) {
        let mut sums: Vec<u64> = line.iter().map(|&value| u64::from(value)).collect();
        sums.resize(line.len() + 2 * self.border, 0);
        for window in self.windows {
            let source = sums.clone();
            let mut running = 0;
            for (idx, slot) in sums.iter_mut().enumerate() {
                running += source[idx];
                if idx >= window {
                    running -= source[idx - window];
                }
                *slot = running;
            }
        }
        for (slot, &sum) in out.iter_mut().zip(&sums[self.border..]) {
            *slot = u8::try_from(((self.weight * sum + (1 << 31)) >> 32).min(255)).unwrap_or(255);
        }
    }
}
