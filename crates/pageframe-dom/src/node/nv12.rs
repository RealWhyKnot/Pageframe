#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Nv12Color {
    #[default]
    Bt709Limited,
    Bt709Full,
    Bt601Limited,
    Bt601Full,
}

#[inline]
fn clamp_channel(value: i32) -> u8 {
    u8::try_from(value.clamp(0, 255)).unwrap_or(0)
}

#[must_use]
pub fn nv12_to_rgba(data: &[u8], width: u32, height: u32, color: Nv12Color) -> Vec<u8> {
    if width == 0 || height == 0 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
        return Vec::new();
    }
    let Some(width_px) = usize::try_from(width).ok() else {
        return Vec::new();
    };
    let Some(height_px) = usize::try_from(height).ok() else {
        return Vec::new();
    };
    let Some(y_bytes) = width_px.checked_mul(height_px) else {
        return Vec::new();
    };
    let Some(expected) = y_bytes.checked_add(y_bytes / 2) else {
        return Vec::new();
    };
    if data.len() < expected {
        return Vec::new();
    }
    let y_plane = &data[..y_bytes];
    let uv_plane = &data[y_bytes..expected];

    let (luma_bias, luma_scale, red_v, green_u, green_v, blue_u): (i32, i32, i32, i32, i32, i32) =
        match color {
            Nv12Color::Bt709Limited => (16, 1192, 1836, -218, -546, 2163),
            Nv12Color::Bt709Full => (0, 1024, 1613, -192, -479, 1900),
            Nv12Color::Bt601Limited => (16, 1192, 1634, -401, -833, 2066),
            Nv12Color::Bt601Full => (0, 1024, 1436, -352, -731, 1815),
        };

    let mut rgba = vec![0_u8; y_bytes * 4];
    for row in 0..height_px {
        let y_row = &y_plane[row * width_px..(row + 1) * width_px];
        let uv_row = &uv_plane[(row / 2) * width_px..(row / 2 + 1) * width_px];
        let dst_row = &mut rgba[row * width_px * 4..(row + 1) * width_px * 4];
        for (pair_idx, (y_pair, uv_pair)) in y_row
            .as_chunks::<2>()
            .0
            .iter()
            .zip(uv_row.as_chunks::<2>().0.iter())
            .enumerate()
        {
            let blue_diff = i32::from(uv_pair[0]) - 128;
            let red_diff = i32::from(uv_pair[1]) - 128;
            let red_delta = red_v * red_diff + 512;
            let green_delta = green_u * blue_diff + green_v * red_diff + 512;
            let blue_delta = blue_u * blue_diff + 512;

            let luma_left = (i32::from(y_pair[0]) - luma_bias) * luma_scale;
            let luma_right = (i32::from(y_pair[1]) - luma_bias) * luma_scale;

            let dst = &mut dst_row[pair_idx * 8..pair_idx * 8 + 8];
            dst[0] = clamp_channel((luma_left + red_delta) >> 10);
            dst[1] = clamp_channel((luma_left + green_delta) >> 10);
            dst[2] = clamp_channel((luma_left + blue_delta) >> 10);
            dst[3] = 255;
            dst[4] = clamp_channel((luma_right + red_delta) >> 10);
            dst[5] = clamp_channel((luma_right + green_delta) >> 10);
            dst[6] = clamp_channel((luma_right + blue_delta) >> 10);
            dst[7] = 255;
        }
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_bt709_limited_black_and_white() {
        let mut black = vec![16_u8; 4];
        black.extend_from_slice(&[128, 128]);
        assert_eq!(
            nv12_to_rgba(&black, 2, 2, Nv12Color::Bt709Limited),
            [0, 0, 0, 255].repeat(4)
        );
        let mut white = vec![235_u8; 4];
        white.extend_from_slice(&[128, 128]);
        assert_eq!(
            nv12_to_rgba(&white, 2, 2, Nv12Color::Bt709Limited),
            [255, 255, 255, 255].repeat(4)
        );
    }

    #[test]
    fn rejects_odd_or_short_input() {
        assert_eq!(
            nv12_to_rgba(&[16; 6], 3, 2, Nv12Color::Bt709Limited),
            Vec::<u8>::new()
        );
        assert_eq!(
            nv12_to_rgba(&[16; 5], 2, 2, Nv12Color::Bt709Limited),
            Vec::<u8>::new()
        );
    }
}
