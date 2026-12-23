use std::sync::Arc;

use peniko::{Blob, ImageAlphaType, ImageData, ImageFormat, ImageSampler};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Nv12ColorSpace {
    #[default]
    Bt709Limited,
    Bt709Full,
    Bt601Limited,
    Bt601Full,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Nv12Image {
    pub data: Blob<u8>,
    pub width: u32,
    pub height: u32,
    pub color_space: Nv12ColorSpace,
    pub sampler: ImageSampler,
}

#[must_use]
pub fn nv12_expected_len(width: u32, height: u32) -> Option<usize> {
    if width == 0 || height == 0 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
        return None;
    }
    let y_bytes = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?;
    y_bytes.checked_add(y_bytes / 2)
}

impl Nv12Image {
    #[must_use]
    pub fn to_rgba_image_data(&self) -> ImageData {
        let rgba = nv12_to_rgba(self.data.data(), self.width, self.height, self.color_space);
        ImageData {
            data: Blob::new(Arc::new(rgba)),
            format: ImageFormat::Rgba8,
            alpha_type: ImageAlphaType::Alpha,
            width: self.width,
            height: self.height,
        }
    }
}

#[inline]
fn clamp_channel(value: i32) -> u8 {
    u8::try_from(value.clamp(0, 255)).unwrap_or(0)
}

#[must_use]
pub fn nv12_to_rgba(data: &[u8], width: u32, height: u32, color_space: Nv12ColorSpace) -> Vec<u8> {
    let Some(expected) = nv12_expected_len(width, height) else {
        return Vec::new();
    };
    if data.len() < expected {
        return Vec::new();
    }
    let width_px = usize::try_from(width).unwrap_or(0);
    let height_px = usize::try_from(height).unwrap_or(0);
    let y_plane = &data[..width_px * height_px];
    let uv_plane = &data[width_px * height_px..expected];

    let (luma_bias, luma_scale, red_v, green_u, green_v, blue_u): (i32, i32, i32, i32, i32, i32) =
        match color_space {
            Nv12ColorSpace::Bt709Limited => (16, 1192, 1836, -218, -546, 2163),
            Nv12ColorSpace::Bt709Full => (0, 1024, 1613, -192, -479, 1900),
            Nv12ColorSpace::Bt601Limited => (16, 1192, 1634, -401, -833, 2066),
            Nv12ColorSpace::Bt601Full => (0, 1024, 1436, -352, -731, 1815),
        };

    let mut rgba = vec![0_u8; width_px * height_px * 4];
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
    fn expected_len_rejects_zero_and_odd() {
        assert_eq!(nv12_expected_len(0, 2), None);
        assert_eq!(nv12_expected_len(3, 2), None);
        assert_eq!(nv12_expected_len(2, 3), None);
        assert_eq!(nv12_expected_len(4, 2), Some(12));
        assert_eq!(nv12_expected_len(1920, 1080), Some(3_110_400));
    }

    #[test]
    fn converts_bt709_limited_black_and_white() {
        let mut data = vec![16_u8; 4];
        data.extend_from_slice(&[128, 128]);
        assert_eq!(
            nv12_to_rgba(&data, 2, 2, Nv12ColorSpace::Bt709Limited),
            [0, 0, 0, 255].repeat(4)
        );

        let mut white = vec![235_u8; 4];
        white.extend_from_slice(&[128, 128]);
        assert_eq!(
            nv12_to_rgba(&white, 2, 2, Nv12ColorSpace::Bt709Limited),
            [255, 255, 255, 255].repeat(4)
        );
    }

    #[test]
    fn converts_bt709_limited_primaries() {
        let mut red = vec![63_u8; 4];
        red.extend_from_slice(&[102, 240]);
        let pixels = nv12_to_rgba(&red, 2, 2, Nv12ColorSpace::Bt709Limited);
        assert!(pixels[0] >= 250 && pixels[1] <= 5 && pixels[2] <= 5 && pixels[3] == 255);
    }

    #[test]
    fn converts_full_range_endpoints() {
        let mut data = vec![0_u8, 255, 0, 255, 128, 128];
        let pixels = nv12_to_rgba(&data, 2, 2, Nv12ColorSpace::Bt709Full);
        assert_eq!(&pixels[0..4], &[0, 0, 0, 255]);
        assert_eq!(&pixels[4..8], &[255, 255, 255, 255]);
        data[0] = 128;
        let mid = nv12_to_rgba(&data, 2, 2, Nv12ColorSpace::Bt601Full);
        assert_eq!(&mid[0..4], &[128, 128, 128, 255]);
    }
}
