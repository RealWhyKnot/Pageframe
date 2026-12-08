use std::sync::{Arc, Mutex};

use peniko::{Blob, ImageAlphaType, ImageData, ImageFormat};

use super::dynamic_textures::MIN_DYNAMIC_DIM;
use super::shared::lock;

const MAX_CACHED: usize = 64;

static CONVERTED: Mutex<Vec<(u64, Blob<u8>)>> = Mutex::new(Vec::new());

pub(super) fn opaque_rgba(image: &ImageData) -> ImageData {
    let data = if image.width < MIN_DYNAMIC_DIM && image.height < MIN_DYNAMIC_DIM {
        cached_or_converted(&image.data)
    } else {
        convert(image.data.data())
    };
    ImageData {
        data,
        format: ImageFormat::Rgba8,
        alpha_type: ImageAlphaType::Alpha,
        width: image.width,
        height: image.height,
    }
}

fn cached_or_converted(source: &Blob<u8>) -> Blob<u8> {
    let id = source.id();
    if let Some(blob) = lookup(id) {
        return blob;
    }
    let blob = convert(source.data());
    remember(id, &blob);
    blob
}

fn lookup(id: u64) -> Option<Blob<u8>> {
    let mut converted = lock(&CONVERTED);
    let index = converted.iter().position(|(key, _)| *key == id)?;
    converted[..=index].rotate_right(1);
    Some(converted[0].1.clone())
}

fn remember(id: u64, blob: &Blob<u8>) {
    let mut converted = lock(&CONVERTED);
    if converted.iter().any(|(key, _)| *key == id) {
        return;
    }
    converted.insert(0, (id, blob.clone()));
    converted.truncate(MAX_CACHED);
}

fn convert(bgra: &[u8]) -> Blob<u8> {
    let mut rgba = Vec::with_capacity(bgra.len());
    for px in bgra.as_chunks::<4>().0 {
        rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
    }
    Blob::new(Arc::new(rgba))
}
