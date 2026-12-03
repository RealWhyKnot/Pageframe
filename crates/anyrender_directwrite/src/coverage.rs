use num_traits::ToPrimitive as _;
use std::sync::LazyLock;

fn linear(value: f32) -> f32 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn srgb(value: f32) -> f32 {
    if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

fn canonical(value: u8) -> u8 {
    let high = value & 0xe0;
    high | high >> 3 | high >> 6
}

static TABLES: LazyLock<[[u8; 256]; 8]> = LazyLock::new(|| {
    std::array::from_fn(|bucket| {
        let src = f32::from(canonical(u8::try_from(bucket).unwrap_or(0) << 5)) / 255.0;
        let dst = 1.0 - src;
        let (src_linear, dst_linear) = (linear(src), linear(dst));
        std::array::from_fn(|level| {
            let raw = f32::from(u8::try_from(level).unwrap_or(u8::MAX)) / 255.0;
            let alpha = raw + ((1.0 - raw) * dst_linear * raw);
            let corrected =
                (srgb(src_linear * alpha + (1.0 - alpha) * dst_linear) - dst) / (src - dst);
            (255.0 * corrected)
                .round()
                .clamp(0.0, 255.0)
                .to_u8()
                .unwrap_or(0)
        })
    })
});

pub(super) fn table(red: u8, green: u8, blue: u8) -> &'static [u8; 256] {
    let luminance = (54 * u32::from(canonical(red))
        + 183 * u32::from(canonical(green))
        + 19 * u32::from(canonical(blue)))
        >> 8;
    &TABLES[usize::try_from(luminance >> 5).unwrap_or(0)]
}
