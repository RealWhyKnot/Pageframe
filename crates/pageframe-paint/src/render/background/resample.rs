use crate::image_cache::ImageCache;
use kurbo::{Affine, Rect};
use num_traits::ToPrimitive as _;
use pageframe_dom::node::{PixelFormat, RasterImageData};
use pageframe_render::PaintScene;
use peniko::{
    Blob, Extend, Fill, ImageAlphaType, ImageBrush, ImageData, ImageFormat, ImageQuality,
};
use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::sync::Arc;

const MAX_PIXELS: f64 = 4_194_304.0;
const RESAMPLE_CACHE_BYTES: usize = 32 << 20;

thread_local! {
    static RESAMPLE_CACHE: RefCell<ImageCache> = RefCell::new(ImageCache::new(RESAMPLE_CACHE_BYTES));
}
const MAX_COORD: f64 = 16_777_216.0;
const FIXED_ONE: i32 = 1 << 16;
const FIXED_ONE_F32: f32 = 65_536.0;
const FRACTIONAL_ONE: f64 = 4_294_967_296.0;
const RASTER_TILE: i32 = 254;
const SHADE_CHUNK: i32 = 127;
const ALIGN_EPSILON: f64 = 1e-4;

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "Fixed-point pixel resampling intentionally wraps to the low 32 bits"
)]
fn low_i32(value: i64) -> i32 {
    value as i32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "Saturating f32-to-i32 conversion for fixed-point pixel resampling"
)]
fn f32_to_i32(value: f32) -> i32 {
    value as i32
}

struct Axis {
    scale: f64,
    translate: f64,
    one: i32,
    size: i32,
    repeat: bool,
}

impl Axis {
    fn new(scale: f64, translate: f64, size: u32, repeat: bool) -> Self {
        let size = size.cast_signed();
        Self {
            scale,
            translate,
            one: if repeat { FIXED_ONE / size } else { FIXED_ONE },
            size,
            repeat,
        }
    }

    fn map(&self, pixel: i32) -> (f32, f32) {
        let origin = pixel.div_euclid(RASTER_TILE) * RASTER_TILE;
        let inverse = 1.0 / self.scale.to_f32().unwrap_or(1.0);
        let mut step = inverse;
        let mut offset = -(self.translate - f64::from(origin)).to_f32().unwrap_or(0.0) * inverse;
        if self.repeat {
            let normalize = 1.0 / self.size.to_f32().unwrap_or(1.0);
            step *= normalize;
            offset *= normalize;
        }
        let local_pixel = u8::try_from(pixel - origin).map_or(0.0, f32::from);
        (step, (local_pixel + 0.5) * step + offset)
    }

    fn bias(&self) -> i32 {
        self.one >> 1
    }

    fn tile(&self, fixed: i32) -> usize {
        if self.repeat {
            usize::try_from(((fixed.cast_unsigned() & 0xFFFF) * self.size.cast_unsigned()) >> 16)
                .unwrap_or(0)
        } else {
            usize::try_from((fixed >> 16).clamp(0, self.size - 1)).unwrap_or(0)
        }
    }

    fn weight(&self, fixed: i32) -> u32 {
        if self.repeat {
            (((fixed.cast_unsigned() & 0xFFFF) * self.size.cast_unsigned()) >> 12) & 0xF
        } else {
            (fixed >> 12).cast_unsigned() & 0xF
        }
    }

    fn sample(&self, fixed: i32) -> (usize, usize, u32) {
        (
            self.tile(fixed),
            self.tile(fixed.wrapping_add(self.one)),
            self.weight(fixed),
        )
    }

    fn column(&self, pixel: i32, span_start: i32) -> (usize, usize, u32) {
        let origin = pixel.div_euclid(RASTER_TILE) * RASTER_TILE;
        let span_start = span_start.max(origin).min(pixel);
        let anchor = span_start + (pixel - span_start) / SHADE_CHUNK * SHADE_CHUNK;
        let (step, point) = self.map(anchor);
        let step = (f64::from(step) * FRACTIONAL_ONE).to_i64().unwrap_or(0);
        let fractional = (f64::from(point) * FRACTIONAL_ONE).to_i64().unwrap_or(0)
            - (i64::from(self.bias()) << 16)
            + i64::from(pixel - anchor) * step;
        self.sample(low_i32(fractional >> 16))
    }

    fn row(&self, pixel: i32) -> (usize, usize, u32) {
        let fixed = f32_to_i32(self.map(pixel).1 * FIXED_ONE_F32);
        self.sample(fixed.wrapping_sub(self.bias()))
    }
}

fn premultiply(pixel: [u8; 4]) -> [u32; 4] {
    let mul = |channel: u8| {
        let product = u32::from(channel) * u32::from(pixel[3]) + 128;
        (product + (product >> 8)) >> 8
    };
    [
        mul(pixel[0]),
        mul(pixel[1]),
        mul(pixel[2]),
        u32::from(pixel[3]),
    ]
}

fn bounded(values: [f64; 4]) -> bool {
    values.iter().all(|value| value.abs() <= MAX_COORD)
}

fn pixel_aligned(scale_x: f64, scale_y: f64, offset_x: f64, offset_y: f64) -> bool {
    let near = |value: f64, target: f64| (value - target).abs() <= ALIGN_EPSILON;
    near(scale_x, 1.0)
        && near(scale_y, 1.0)
        && near(offset_x, offset_x.round())
        && near(offset_y, offset_y.round())
}

fn render_filtered_pixels(
    source: &[[u8; 4]],
    stride: usize,
    (left, top, interior, right_edge): (i32, i32, i32, Option<i32>),
    (width, height): (u32, u32),
    (axis_x, axis_y): (&Axis, &Axis),
) -> Vec<u8> {
    let columns: Vec<_> = (left..left + width.cast_signed())
        .map(|pixel| {
            let lone = pixel < interior || Some(pixel) == right_edge;
            axis_x.column(pixel, if lone { pixel } else { interior })
        })
        .collect();
    let capacity = usize::try_from(width)
        .unwrap_or(0)
        .saturating_mul(usize::try_from(height).unwrap_or(0))
        .saturating_mul(4);
    let mut pixels = Vec::with_capacity(capacity);
    for row in 0..height.cast_signed() {
        let (y0, y1, wy) = axis_y.row(top + row);
        for &(x0, x1, wx) in &columns {
            let weights = [
                (16 - wx) * (16 - wy),
                wx * (16 - wy),
                (16 - wx) * wy,
                wx * wy,
            ];
            let texels = [
                premultiply(source[y0 * stride + x0]),
                premultiply(source[y0 * stride + x1]),
                premultiply(source[y1 * stride + x0]),
                premultiply(source[y1 * stride + x1]),
            ];
            let blend = |channel: usize| {
                let sum: u32 = texels
                    .iter()
                    .zip(weights)
                    .map(|(texel, weight)| texel[channel] * weight)
                    .sum();
                u8::try_from(sum >> 8).unwrap_or(u8::MAX)
            };
            pixels.extend((0..4).map(blend));
        }
    }
    pixels
}

fn resample_cache_key(
    image: &RasterImageData,
    repeat: bool,
    size: (u32, u32),
    bounds: (i32, i32, i32, Option<i32>),
    transform: [f64; 4],
) -> u64 {
    let mut hasher = DefaultHasher::new();
    (
        image.data.id(),
        image.width,
        image.height,
        repeat,
        size.0,
        size.1,
        bounds.0,
        bounds.1,
        bounds.2,
        bounds.3,
        transform.map(f64::to_bits),
    )
        .hash(&mut hasher);
    hasher.finish()
}

pub(super) fn draw_filtered(
    scene: &mut impl PaintScene,
    image: &RasterImageData,
    transform: Affine,
    tile: Rect,
    dest: Rect,
    extend: Extend,
) -> bool {
    let [scale_x, skew_y, skew_x, scale_y, translate_x, translate_y] = transform.as_coeffs();
    let size_ok =
        image.width > 0 && image.height > 0 && image.width <= 65535 && image.height <= 65535;
    let repeat = match extend {
        Extend::Repeat => true,
        Extend::Pad => false,
        Extend::Reflect => return false,
    };
    if image.format != PixelFormat::Rgba8
        || skew_y != 0.0
        || skew_x != 0.0
        || scale_x < 1.0
        || scale_y < 1.0
        || !size_ok
        || !bounded([scale_x, scale_y, translate_x, translate_y])
        || pixel_aligned(scale_x, scale_y, translate_x, translate_y)
    {
        return false;
    }
    let shape = transform.transform_rect_bbox(tile).intersect(dest.expand());
    if !bounded([shape.x0, shape.y0, shape.x1, shape.y1]) {
        return false;
    }
    if shape.width() <= 0.0 || shape.height() <= 0.0 {
        return true;
    }
    let area = shape.expand();
    if area.area() > MAX_PIXELS {
        return false;
    }
    let (Some(width), Some(height)) = (area.width().to_u32(), area.height().to_u32()) else {
        return false;
    };
    let (Some(left), Some(top), Some(interior)) =
        (area.x0.to_i32(), area.y0.to_i32(), shape.x0.ceil().to_i32())
    else {
        return false;
    };
    let right_edge = (shape.x1.fract() != 0.0)
        .then(|| shape.x1.floor().to_i32())
        .flatten();
    let key = resample_cache_key(
        image,
        repeat,
        (width, height),
        (left, top, interior, right_edge),
        [scale_x, scale_y, translate_x, translate_y],
    );

    let image_data = if let Some(cached) = RESAMPLE_CACHE.with_borrow_mut(|cache| cache.get(key)) {
        cached
    } else {
        let axis_x = Axis::new(scale_x, translate_x, image.width, repeat);
        let axis_y = Axis::new(scale_y, translate_y, image.height, repeat);
        let Ok(stride) = usize::try_from(image.width) else {
            return false;
        };
        let Ok(image_height) = usize::try_from(image.height) else {
            return false;
        };
        let source = image.data.data().as_chunks::<4>().0;
        if source.len() < stride * image_height {
            return false;
        }
        let pixels = render_filtered_pixels(
            source,
            stride,
            (left, top, interior, right_edge),
            (width, height),
            (&axis_x, &axis_y),
        );
        let rendered = ImageData {
            data: Blob::new(Arc::new(pixels)),
            format: ImageFormat::Rgba8,
            alpha_type: ImageAlphaType::AlphaPremultiplied,
            width,
            height,
        };
        RESAMPLE_CACHE.with_borrow_mut(|cache| cache.insert(key, rendered.clone()));
        rendered
    };
    let brush = ImageBrush::new(image_data).with_quality(ImageQuality::Low);
    scene.fill(
        Fill::NonZero,
        Affine::IDENTITY,
        brush.as_ref(),
        Some(Affine::translate((area.x0, area.y0))),
        &shape,
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use pageframe_render::Scene;

    fn draws(transform: Affine, extend: Extend) -> bool {
        let image = RasterImageData::new(4, 4, Arc::new(vec![200; 64]));
        let mut scene = Scene::new();
        let tile = Rect::new(0.0, 0.0, 4.0, 4.0);
        let dest = Rect::new(0.0, 0.0, 40.0, 40.0);
        let drawn = draw_filtered(&mut scene, &image, transform, tile, dest, extend);
        assert_eq!(drawn, !scene.commands.is_empty());
        drawn
    }

    #[test]
    fn whole_pixel_one_to_one_uses_the_cached_image() {
        for extend in [Extend::Pad, Extend::Repeat] {
            assert!(!draws(Affine::translate((3.0, 7.0)), extend));
            assert!(!draws(Affine::translate((3.00001, -2.0)), extend));
        }
    }

    #[test]
    fn scaled_or_offset_tiles_are_resampled() {
        for extend in [Extend::Pad, Extend::Repeat] {
            assert!(draws(Affine::scale(2.0), extend));
            assert!(draws(Affine::translate((0.5, 0.0)), extend));
            assert!(draws(
                Affine::scale_non_uniform(1.0, 1.5).then_translate((1.0, 1.0).into()),
                extend
            ));
        }
    }

    fn emitted_blob_id(scene: &Scene) -> Option<u64> {
        scene.commands.iter().find_map(|command| match command {
            pageframe_render::recording::RenderCommand::Fill(fill) => match &fill.brush {
                pageframe_render::Paint::Image(brush) => Some(brush.image.data.id()),
                _ => None,
            },
            _ => None,
        })
    }

    #[test]
    fn resampled_tile_hits_cache_and_invalidates_on_change() {
        let image = RasterImageData::new(4, 4, Arc::new(vec![200; 64]));
        let tile = Rect::new(0.0, 0.0, 4.0, 4.0);
        let dest = Rect::new(0.0, 0.0, 40.0, 40.0);

        let mut first_scene = Scene::new();
        assert!(draw_filtered(
            &mut first_scene,
            &image,
            Affine::scale(2.0),
            tile,
            dest,
            Extend::Pad,
        ));
        let first_id = emitted_blob_id(&first_scene).expect("emitted resampled image");

        let mut second_scene = Scene::new();
        assert!(draw_filtered(
            &mut second_scene,
            &image,
            Affine::scale(2.0),
            tile,
            dest,
            Extend::Pad,
        ));
        let second_id = emitted_blob_id(&second_scene).expect("cached resampled image");
        assert_eq!(first_id, second_id);

        let mut scaled_scene = Scene::new();
        assert!(draw_filtered(
            &mut scaled_scene,
            &image,
            Affine::scale(3.0),
            tile,
            dest,
            Extend::Pad,
        ));
        let scaled_id = emitted_blob_id(&scaled_scene).expect("re-scaled image");
        assert_ne!(first_id, scaled_id);

        let other_image = RasterImageData::new(4, 4, Arc::new(vec![100; 64]));
        let mut other_scene = Scene::new();
        assert!(draw_filtered(
            &mut other_scene,
            &other_image,
            Affine::scale(2.0),
            tile,
            dest,
            Extend::Pad,
        ));
        let other_id = emitted_blob_id(&other_scene).expect("other source image");
        assert_ne!(first_id, other_id);
    }
}
