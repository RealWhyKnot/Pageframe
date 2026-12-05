// Copyright (c) DioxusLabs and the anyrender contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use ::vello_cpu::Pixmap;
use std::sync::Arc;
use vello_common::pixmap::PixelMetadata;

pub(super) fn convert_image(image: &peniko::ImageData) -> Arc<Pixmap> {
    assert!(
        u16::try_from(image.width).is_ok() && u16::try_from(image.height).is_ok(),
        "The image is too big. Its width and height can be no larger than {} pixels.",
        u16::MAX,
    );
    let width = u16::try_from(image.width).expect("image width fits in u16 after bounds check");
    let height = u16::try_from(image.height).expect("image height fits in u16 after bounds check");

    let data = image.data.data();
    let pixel_bytes = data.len() & !3;
    let mut bytes = Vec::with_capacity(pixel_bytes);
    bytes.extend_from_slice(&data[..pixel_bytes]);

    match image.format {
        peniko::ImageFormat::Rgba8 => {}
        peniko::ImageFormat::Bgra8 => {
            for pixel in bytes.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
        }
        format => panic!("Unsupported image format: {format:?}"),
    }

    let may_have_transparency = match image.alpha_type {
        peniko::ImageAlphaType::AlphaPremultiplied => {
            bytes.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 255)
        }
        peniko::ImageAlphaType::Alpha => true,
    };

    Arc::new(Pixmap::from_parts(
        bytes,
        width,
        height,
        PixelMetadata::new(image.alpha_type, may_have_transparency),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use peniko::{Blob, ImageAlphaType, ImageData, ImageFormat};

    fn image(pixels: &[[u8; 4]]) -> ImageData {
        ImageData {
            data: Blob::new(Arc::new(pixels.concat())),
            format: ImageFormat::Rgba8,
            alpha_type: ImageAlphaType::Alpha,
            width: u32::try_from(pixels.len()).expect("test pixel slice length fits in u32"),
            height: 1,
        }
    }

    #[test]
    fn premultiply() {
        let pixmap = convert_image(&image(&[[100, 150, 200, 128], [10, 20, 30, 255]]));
        assert!(pixmap.may_have_transparency());
        let px = pixmap.data()[0];
        assert_eq!((px.r, px.g, px.b, px.a), (50, 75, 100, 128));
        let px = pixmap.data()[1];
        assert_eq!((px.r, px.g, px.b, px.a), (10, 20, 30, 255));
    }

    #[test]
    fn premultiply_bgra_opaque() {
        let mut img = image(&[[1, 2, 3, 255]; 20]);
        img.format = ImageFormat::Bgra8;
        let pixmap = convert_image(&img);
        assert!(!pixmap.may_have_transparency());
        let px = pixmap.data()[0];
        assert_eq!((px.r, px.g, px.b, px.a), (3, 2, 1, 255));
    }
}
