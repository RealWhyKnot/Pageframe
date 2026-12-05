use kurbo::{Affine, BezPath, PathEl, Rect, Shape as _, Stroke, Vec2};
use num_traits::ToPrimitive as _;
use pageframe_dom::util::ToColorColor as _;
use pageframe_render::PaintScene as _;
use pageframe_render::recording::{RenderCommand, Scene};
use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::mem::discriminant;
use std::sync::Arc;
use style::color::AbsoluteColor;
use style::computed_values::filter::single_value::T as StyloFilter;

use crate::gradient::hash_peniko_gradient;
use crate::image_cache::ImageCache;
use crate::text::gaussian_blur;

const MAX_FILTER_IMAGE_SIDE: f64 = 8192.0;
const FILTER_CACHE_BYTES: usize = 32 << 20;

thread_local! {
    static FILTER_CACHE: RefCell<ImageCache> = RefCell::new(ImageCache::new(FILTER_CACHE_BYTES));
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PixelFilter {
    Matrix([f32; 20]),
    Blur(f64),
    DropShadow {
        offset: Vec2,
        std_deviation: f64,
        color: [f32; 4],
    },
}

impl PixelFilter {
    fn grows_by(&self) -> Rect {
        match self {
            Self::Matrix(_) => Rect::ZERO,
            Self::Blur(std_deviation) => {
                let reach = 3.0 * std_deviation;
                Rect::new(-reach, -reach, reach, reach)
            }
            Self::DropShadow {
                offset,
                std_deviation,
                ..
            } => {
                let reach = 3.0 * std_deviation;
                Rect::new(
                    (offset.x - reach).min(0.0),
                    (offset.y - reach).min(0.0),
                    (offset.x + reach).max(0.0),
                    (offset.y + reach).max(0.0),
                )
            }
        }
    }
}

pub(crate) fn pixel_filters(
    filters: &[StyloFilter],
    current_color: &AbsoluteColor,
    scale: f64,
) -> Vec<PixelFilter> {
    filters
        .iter()
        .filter_map(|filter| pixel_filter(filter, current_color, scale))
        .collect()
}

fn pixel_filter(
    filter: &StyloFilter,
    current_color: &AbsoluteColor,
    scale: f64,
) -> Option<PixelFilter> {
    Some(match filter {
        StyloFilter::Blur(radius) => PixelFilter::Blur(f64::from(radius.px()) * scale),
        StyloFilter::Brightness(amount) => PixelFilter::Matrix(linear(amount.0, 0.0)),
        StyloFilter::Contrast(amount) => {
            PixelFilter::Matrix(linear(amount.0, 0.5 - 0.5 * amount.0))
        }
        StyloFilter::Grayscale(amount) => PixelFilter::Matrix(grayscale(amount.0.min(1.0))),
        StyloFilter::HueRotate(angle) => PixelFilter::Matrix(hue_rotate(angle.radians())),
        StyloFilter::Invert(amount) => {
            let amount = amount.0.min(1.0);
            PixelFilter::Matrix(linear(1.0 - 2.0 * amount, amount))
        }
        StyloFilter::Opacity(amount) => PixelFilter::Matrix(opacity(amount.0.min(1.0))),
        StyloFilter::Saturate(amount) => PixelFilter::Matrix(saturate(amount.0)),
        StyloFilter::Sepia(amount) => PixelFilter::Matrix(sepia(amount.0.min(1.0))),
        StyloFilter::DropShadow(shadow) => {
            let [red, green, blue, alpha] = shadow
                .color
                .resolve_to_absolute(current_color)
                .as_color_color()
                .components;
            PixelFilter::DropShadow {
                offset: Vec2::new(
                    f64::from(shadow.horizontal.px()) * scale,
                    f64::from(shadow.vertical.px()) * scale,
                ),
                std_deviation: f64::from(shadow.blur.px()) * scale,
                color: [red * alpha, green * alpha, blue * alpha, alpha],
            }
        }
        StyloFilter::Url(_) => return None,
    })
}

fn rgb_matrix(rows: [[f32; 3]; 3]) -> [f32; 20] {
    let [red, green, blue] = rows;
    [
        red[0], red[1], red[2], 0.0, 0.0, green[0], green[1], green[2], 0.0, 0.0, blue[0], blue[1],
        blue[2], 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0,
    ]
}

fn linear(slope: f32, intercept: f32) -> [f32; 20] {
    [
        slope, 0.0, 0.0, 0.0, intercept, 0.0, slope, 0.0, 0.0, intercept, 0.0, 0.0, slope, 0.0,
        intercept, 0.0, 0.0, 0.0, 1.0, 0.0,
    ]
}

fn opacity(amount: f32) -> [f32; 20] {
    let mut matrix = linear(1.0, 0.0);
    matrix[18] = amount;
    matrix
}

fn grayscale(amount: f32) -> [f32; 20] {
    let keep = 1.0 - amount;
    rgb_matrix([
        [
            0.2126 + 0.7874 * keep,
            0.7152 - 0.7152 * keep,
            0.0722 - 0.0722 * keep,
        ],
        [
            0.2126 - 0.2126 * keep,
            0.7152 + 0.2848 * keep,
            0.0722 - 0.0722 * keep,
        ],
        [
            0.2126 - 0.2126 * keep,
            0.7152 - 0.7152 * keep,
            0.0722 + 0.9278 * keep,
        ],
    ])
}

fn sepia(amount: f32) -> [f32; 20] {
    let keep = 1.0 - amount;
    rgb_matrix([
        [
            0.393 + 0.607 * keep,
            0.769 - 0.769 * keep,
            0.189 - 0.189 * keep,
        ],
        [
            0.349 - 0.349 * keep,
            0.686 + 0.314 * keep,
            0.168 - 0.168 * keep,
        ],
        [
            0.272 - 0.272 * keep,
            0.534 - 0.534 * keep,
            0.131 + 0.869 * keep,
        ],
    ])
}

fn saturate(amount: f32) -> [f32; 20] {
    rgb_matrix([
        [
            0.213 + 0.787 * amount,
            0.715 - 0.715 * amount,
            0.072 - 0.072 * amount,
        ],
        [
            0.213 - 0.213 * amount,
            0.715 + 0.285 * amount,
            0.072 - 0.072 * amount,
        ],
        [
            0.213 - 0.213 * amount,
            0.715 - 0.715 * amount,
            0.072 + 0.928 * amount,
        ],
    ])
}

fn hue_rotate(radians: f32) -> [f32; 20] {
    let (sin, cos) = radians.sin_cos();
    rgb_matrix([
        [
            0.213 + cos * 0.787 - sin * 0.213,
            0.715 - cos * 0.715 - sin * 0.715,
            0.072 - cos * 0.072 + sin * 0.928,
        ],
        [
            0.213 - cos * 0.213 + sin * 0.143,
            0.715 + cos * 0.285 + sin * 0.140,
            0.072 - cos * 0.072 - sin * 0.283,
        ],
        [
            0.213 - cos * 0.213 - sin * 0.787,
            0.715 - cos * 0.715 + sin * 0.715,
            0.072 + cos * 0.928 + sin * 0.072,
        ],
    ])
}

pub(crate) fn filter_reach(filters: &[PixelFilter]) -> Rect {
    if filters.is_empty() {
        return Rect::ZERO;
    }
    filters.iter().fold(Rect::ZERO, |reach, filter| {
        let grow = filter.grows_by();
        Rect::new(
            reach.x0 + grow.x0,
            reach.y0 + grow.y0,
            reach.x1 + grow.x1,
            reach.y1 + grow.y1,
        )
    })
}

fn hash_affine(affine: Affine, hasher: &mut impl std::hash::Hasher) {
    affine.as_coeffs().map(f64::to_bits).hash(hasher);
}

fn hash_path(path: &BezPath, hasher: &mut impl std::hash::Hasher) {
    path.elements().len().hash(hasher);
    for element in path.elements() {
        match *element {
            PathEl::MoveTo(pt) => {
                0_u8.hash(hasher);
                [pt.x.to_bits(), pt.y.to_bits()].hash(hasher);
            }
            PathEl::LineTo(pt) => {
                1_u8.hash(hasher);
                [pt.x.to_bits(), pt.y.to_bits()].hash(hasher);
            }
            PathEl::QuadTo(p1, p2) => {
                2_u8.hash(hasher);
                [p1.x, p1.y, p2.x, p2.y].map(f64::to_bits).hash(hasher);
            }
            PathEl::CurveTo(p1, p2, p3) => {
                3_u8.hash(hasher);
                [p1.x, p1.y, p2.x, p2.y, p3.x, p3.y]
                    .map(f64::to_bits)
                    .hash(hasher);
            }
            PathEl::ClosePath => 4_u8.hash(hasher),
        }
    }
}

fn hash_stroke(stroke: &Stroke, hasher: &mut impl std::hash::Hasher) {
    stroke.width.to_bits().hash(hasher);
    discriminant(&stroke.join).hash(hasher);
    stroke.miter_limit.to_bits().hash(hasher);
    discriminant(&stroke.start_cap).hash(hasher);
    discriminant(&stroke.end_cap).hash(hasher);
    stroke.dash_offset.to_bits().hash(hasher);
    stroke.dash_pattern.len().hash(hasher);
    for &dash in &stroke.dash_pattern {
        dash.to_bits().hash(hasher);
    }
}

fn hash_paint(paint: &pageframe_render::Paint, hasher: &mut impl std::hash::Hasher) -> bool {
    match paint {
        pageframe_render::Paint::Solid(color) => {
            0_u8.hash(hasher);
            color.components.map(f32::to_bits).hash(hasher);
            true
        }
        pageframe_render::Paint::Gradient(gradient) => {
            1_u8.hash(hasher);
            hash_peniko_gradient(gradient, hasher);
            true
        }
        pageframe_render::Paint::Image(brush) => {
            2_u8.hash(hasher);
            brush.image.data.id().hash(hasher);
            (brush.image.width, brush.image.height).hash(hasher);
            discriminant(&brush.image.format).hash(hasher);
            discriminant(&brush.image.alpha_type).hash(hasher);
            discriminant(&brush.sampler.x_extend).hash(hasher);
            discriminant(&brush.sampler.y_extend).hash(hasher);
            discriminant(&brush.sampler.quality).hash(hasher);
            brush.sampler.alpha.to_bits().hash(hasher);
            true
        }
        pageframe_render::Paint::Resource(_) | pageframe_render::Paint::Custom(_) => false,
    }
}

fn hash_filters(filters: &[PixelFilter], hasher: &mut impl std::hash::Hasher) {
    filters.len().hash(hasher);
    for filter in filters {
        match filter {
            PixelFilter::Matrix(matrix) => {
                0_u8.hash(hasher);
                matrix.map(f32::to_bits).hash(hasher);
            }
            PixelFilter::Blur(std_deviation) => {
                1_u8.hash(hasher);
                std_deviation.to_bits().hash(hasher);
            }
            PixelFilter::DropShadow {
                offset,
                std_deviation,
                color,
            } => {
                2_u8.hash(hasher);
                [offset.x, offset.y, *std_deviation]
                    .map(f64::to_bits)
                    .hash(hasher);
                color.map(f32::to_bits).hash(hasher);
            }
        }
    }
}

fn hash_command(
    command: &RenderCommand,
    shift: Affine,
    hasher: &mut impl std::hash::Hasher,
) -> bool {
    match command {
        RenderCommand::PushLayer(layer) => {
            if layer.filter.is_some() || layer.backdrop_filter.is_some() {
                return false;
            }
            0_u8.hash(hasher);
            discriminant(&layer.fill).hash(hasher);
            discriminant(&layer.blend.mix).hash(hasher);
            discriminant(&layer.blend.compose).hash(hasher);
            layer.alpha.to_bits().hash(hasher);
            hash_affine(shift * layer.transform, hasher);
            hash_path(&layer.clip, hasher);
        }
        RenderCommand::PushClipLayer(clip) => {
            1_u8.hash(hasher);
            discriminant(&clip.fill).hash(hasher);
            hash_affine(shift * clip.transform, hasher);
            hash_path(&clip.clip, hasher);
        }
        RenderCommand::PopLayer => {
            2_u8.hash(hasher);
        }
        RenderCommand::Stroke(stroke) => {
            3_u8.hash(hasher);
            hash_stroke(&stroke.style, hasher);
            hash_affine(shift * stroke.transform, hasher);
            if !hash_paint(&stroke.brush, hasher) {
                return false;
            }
            stroke
                .brush_transform
                .map(|affine| affine.as_coeffs().map(f64::to_bits))
                .hash(hasher);
            hash_path(&stroke.shape, hasher);
        }
        RenderCommand::Fill(fill) => {
            4_u8.hash(hasher);
            discriminant(&fill.fill).hash(hasher);
            hash_affine(shift * fill.transform, hasher);
            if !hash_paint(&fill.brush, hasher) {
                return false;
            }
            fill.brush_transform
                .map(|affine| affine.as_coeffs().map(f64::to_bits))
                .hash(hasher);
            hash_path(&fill.shape, hasher);
        }
        RenderCommand::GlyphRun(run) => {
            5_u8.hash(hasher);
            run.font_data.data.id().hash(hasher);
            run.font_data.index.hash(hasher);
            run.font_size.to_bits().hash(hasher);
            run.hint.hash(hasher);
            run.normalized_coords.hash(hasher);
            [run.embolden.x.to_bits(), run.embolden.y.to_bits()].hash(hasher);
            match &run.style {
                peniko::Style::Fill(fill) => {
                    0_u8.hash(hasher);
                    discriminant(fill).hash(hasher);
                }
                peniko::Style::Stroke(stroke) => {
                    1_u8.hash(hasher);
                    hash_stroke(stroke, hasher);
                }
            }
            if !hash_paint(&run.brush, hasher) {
                return false;
            }
            run.brush_alpha.to_bits().hash(hasher);
            hash_affine(shift * run.transform, hasher);
            run.glyph_transform
                .map(|affine| affine.as_coeffs().map(f64::to_bits))
                .hash(hasher);
            run.glyphs.len().hash(hasher);
            for glyph in &run.glyphs {
                (glyph.id, glyph.x.to_bits(), glyph.y.to_bits()).hash(hasher);
            }
        }
        RenderCommand::BoxShadow(shadow) => {
            6_u8.hash(hasher);
            hash_affine(shift * shadow.transform, hasher);
            [
                shadow.rect.x0,
                shadow.rect.y0,
                shadow.rect.x1,
                shadow.rect.y1,
                shadow.radius,
                shadow.std_dev,
            ]
            .map(f64::to_bits)
            .hash(hasher);
            shadow.brush.components.map(f32::to_bits).hash(hasher);
        }
    }
    true
}

fn filter_cache_key(
    tag: u8,
    scene: &Scene,
    origin: Vec2,
    size: (u32, u32),
    margin: usize,
    filters: &[PixelFilter],
) -> Option<u64> {
    let shift = Affine::translate((-origin.x, -origin.y));
    let mut hasher = DefaultHasher::new();
    (tag, size.0, size.1, margin).hash(&mut hasher);
    hash_filters(filters, &mut hasher);
    scene.commands.len().hash(&mut hasher);
    for command in &scene.commands {
        if !hash_command(command, shift, &mut hasher) {
            return None;
        }
    }
    Some(hasher.finish())
}

fn filter_region(scene: &Scene, filters: &[PixelFilter], limit: Rect) -> Option<Rect> {
    let reach = filter_reach(filters);
    let ink = ink_bounds(scene)?;
    let region = Rect::new(
        ink.x0 + reach.x0,
        ink.y0 + reach.y0,
        ink.x1 + reach.x1,
        ink.y1 + reach.y1,
    );
    let limit = Rect::new(
        limit.x0 + reach.x0 - reach.x1,
        limit.y0 + reach.y0 - reach.y1,
        limit.x1 + reach.x1 - reach.x0,
        limit.y1 + reach.y1 - reach.y0,
    );
    let region = region.intersect(limit).expand();
    let fits = |side: f64| (1.0..=MAX_FILTER_IMAGE_SIDE).contains(&side);
    (fits(region.width()) && fits(region.height())).then_some(region)
}

fn ink_bounds(scene: &Scene) -> Option<Rect> {
    let mut clips: Vec<Option<Rect>> = Vec::new();
    let mut ink: Option<Rect> = None;
    for command in &scene.commands {
        let bounds = match command {
            RenderCommand::PushLayer(layer) => {
                clips.push(Some(
                    layer
                        .transform
                        .transform_rect_bbox(layer.clip.bounding_box()),
                ));
                continue;
            }
            RenderCommand::PushClipLayer(clip) => {
                clips.push(Some(
                    clip.transform.transform_rect_bbox(clip.clip.bounding_box()),
                ));
                continue;
            }
            RenderCommand::PopLayer => {
                clips.pop();
                continue;
            }
            RenderCommand::Fill(fill) => fill
                .transform
                .transform_rect_bbox(fill.shape.bounding_box()),
            RenderCommand::Stroke(stroke) => {
                let half = stroke.style.width * stroke.style.miter_limit.max(1.0) / 2.0;
                stroke
                    .transform
                    .transform_rect_bbox(stroke.shape.bounding_box().inflate(half, half))
            }
            RenderCommand::GlyphRun(run) => {
                let size = f64::from(run.font_size);
                let Some(glyphs) = run
                    .glyphs
                    .iter()
                    .map(|glyph| {
                        let (glyph_x, glyph_y) = (f64::from(glyph.x), f64::from(glyph.y));
                        Rect::new(
                            glyph_x - size,
                            glyph_y - 1.5 * size,
                            glyph_x + 2.0 * size,
                            glyph_y + size,
                        )
                    })
                    .reduce(|first, second| first.union(second))
                else {
                    continue;
                };
                let glyphs = run
                    .glyph_transform
                    .map_or(glyphs, |transform| transform.transform_rect_bbox(glyphs));
                run.transform.transform_rect_bbox(glyphs)
            }
            RenderCommand::BoxShadow(shadow) => {
                let reach = 3.0 * shadow.std_dev;
                shadow
                    .transform
                    .transform_rect_bbox(shadow.rect.inflate(reach, reach))
            }
        };
        let bounds = clips
            .iter()
            .flatten()
            .fold(bounds, |bounds, clip| bounds.intersect(*clip));
        if bounds.width() > 0.0 && bounds.height() > 0.0 {
            ink = Some(ink.map_or(bounds, |ink| ink.union(bounds)));
        }
    }
    ink
}

pub(crate) enum FilterOutput {
    Image(peniko::ImageBrush, Rect),
    Unfiltered(Scene),
}

pub(crate) fn filtered_image(
    recording: Scene,
    filters: &[PixelFilter],
    limit: Rect,
) -> FilterOutput {
    let Some(region) = filter_region(&recording, filters, limit) else {
        return FilterOutput::Unfiltered(recording);
    };
    let sizes = region.width().to_u32().zip(region.height().to_u32());
    let Some((width, height)) = sizes else {
        return FilterOutput::Unfiltered(recording);
    };
    let (Ok(columns), Ok(rows)) = (usize::try_from(width), usize::try_from(height)) else {
        return FilterOutput::Unfiltered(recording);
    };
    let cache_key = filter_cache_key(
        0,
        &recording,
        Vec2::new(region.x0, region.y0),
        (width, height),
        0,
        filters,
    );
    if let Some(key) = cache_key
        && let Some(cached) = FILTER_CACHE.with_borrow_mut(|cache| cache.get(key))
    {
        return FilterOutput::Image(
            peniko::ImageBrush {
                image: cached,
                sampler: peniko::ImageSampler::default(),
            },
            region,
        );
    }
    let pixels = pageframe_render::render_to_buffer::<pageframe_render::VelloCpuImageRenderer, _>(
        |scene| scene.append_scene(recording, Affine::translate((-region.x0, -region.y0))),
        width,
        height,
    );
    let mut image = FilterImage::from_rgba8(&pixels, columns, rows);
    for filter in filters {
        image.apply(filter);
    }
    let image_data = peniko::ImageData {
        data: peniko::Blob::new(Arc::new(image.to_rgba8())),
        format: peniko::ImageFormat::Rgba8,
        alpha_type: peniko::ImageAlphaType::Alpha,
        width,
        height,
    };
    if let Some(key) = cache_key {
        FILTER_CACHE.with_borrow_mut(|cache| cache.insert(key, image_data.clone()));
    }
    let image = peniko::ImageBrush {
        image: image_data,
        sampler: peniko::ImageSampler::default(),
    };
    FilterOutput::Image(image, region)
}

pub(crate) fn filtered_backdrop(
    recording: Scene,
    area: Rect,
    filters: &[PixelFilter],
) -> Option<(peniko::ImageBrush, Rect)> {
    let area = area.expand();
    let reach = filter_reach(filters);
    let pad = [-reach.x0, -reach.y0, reach.x1, reach.y1]
        .into_iter()
        .fold(0.0_f64, f64::max)
        .ceil();
    let fits = |side: f64| (1.0..=MAX_FILTER_IMAGE_SIDE).contains(&side);
    if !fits(area.width() + 2.0 * pad) || !fits(area.height() + 2.0 * pad) {
        return None;
    }
    let width = area.width().to_u32()?;
    let height = area.height().to_u32()?;
    let margin = pad.to_usize()?;
    let cache_key = filter_cache_key(
        1,
        &recording,
        Vec2::new(area.x0, area.y0),
        (width, height),
        margin,
        filters,
    );
    if let Some(key) = cache_key
        && let Some(cached) = FILTER_CACHE.with_borrow_mut(|cache| cache.get(key))
    {
        return Some((
            peniko::ImageBrush {
                image: cached,
                sampler: peniko::ImageSampler::default(),
            },
            area,
        ));
    }
    let pixels = pageframe_render::render_to_buffer::<pageframe_render::VelloCpuImageRenderer, _>(
        |scene| scene.append_scene(recording, Affine::translate((-area.x0, -area.y0))),
        width,
        height,
    );
    let mut image = FilterImage::from_rgba8(
        &pixels,
        usize::try_from(width).ok()?,
        usize::try_from(height).ok()?,
    )
    .mirrored(margin);
    for filter in filters {
        image.apply(filter);
    }
    let image = image.cropped(margin);
    let image_data = peniko::ImageData {
        data: peniko::Blob::new(Arc::new(image.to_rgba8())),
        format: peniko::ImageFormat::Rgba8,
        alpha_type: peniko::ImageAlphaType::Alpha,
        width: u32::try_from(image.width).ok()?,
        height: u32::try_from(image.height).ok()?,
    };
    if let Some(key) = cache_key {
        FILTER_CACHE.with_borrow_mut(|cache| cache.insert(key, image_data.clone()));
    }
    let image = peniko::ImageBrush {
        image: image_data,
        sampler: peniko::ImageSampler::default(),
    };
    Some((image, area))
}

fn mirror_index(index: isize, length: usize) -> usize {
    let Ok(length) = isize::try_from(length) else {
        return 0;
    };
    if length == 0 {
        return 0;
    }
    let folded = index.rem_euclid(2 * length);
    let mirrored = if folded < length {
        folded
    } else {
        2 * length - 1 - folded
    };
    usize::try_from(mirrored).unwrap_or(0)
}

struct FilterImage {
    width: usize,
    height: usize,
    pixels: Vec<[f32; 4]>,
}

impl FilterImage {
    fn mirrored(&self, margin: usize) -> Self {
        let width = self.width + 2 * margin;
        let height = self.height + 2 * margin;
        let offset = isize::try_from(margin).unwrap_or(0);
        let mut pixels = Vec::with_capacity(width * height);
        for padded_row in 0..height {
            let row = isize::try_from(padded_row).unwrap_or(0) - offset;
            let source_row = mirror_index(row, self.height);
            for padded_column in 0..width {
                let column = isize::try_from(padded_column).unwrap_or(0) - offset;
                let source_column = mirror_index(column, self.width);
                pixels.push(self.pixels[source_row * self.width + source_column]);
            }
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    fn cropped(&self, margin: usize) -> Self {
        let width = self.width.saturating_sub(2 * margin);
        let height = self.height.saturating_sub(2 * margin);
        let mut pixels = Vec::with_capacity(width * height);
        for row in margin..margin + height {
            let start = row * self.width + margin;
            pixels.extend_from_slice(&self.pixels[start..start + width]);
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    fn from_rgba8(data: &[u8], width: usize, height: usize) -> Self {
        let pixels = data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|px| px.map(|channel| f32::from(channel) / 255.0))
            .collect();
        Self {
            width,
            height,
            pixels,
        }
    }

    fn to_rgba8(&self) -> Vec<u8> {
        self.pixels
            .iter()
            .flat_map(|px| {
                let alpha = px[3].clamp(0.0, 1.0);
                let straight = |channel: f32| {
                    if alpha > 0.0 {
                        (channel / alpha).clamp(0.0, 1.0)
                    } else {
                        0.0
                    }
                };
                [straight(px[0]), straight(px[1]), straight(px[2]), alpha]
                    .map(|channel| (channel * 255.0).round().to_u8().unwrap_or(0))
            })
            .collect()
    }

    fn apply(&mut self, filter: &PixelFilter) {
        match filter {
            PixelFilter::Matrix(matrix) => self.apply_matrix(matrix),
            PixelFilter::Blur(std_deviation) => {
                for channel in 0..4 {
                    self.blur_channel(channel, *std_deviation);
                }
            }
            PixelFilter::DropShadow {
                offset,
                std_deviation,
                color,
            } => self.apply_drop_shadow(*offset, *std_deviation, color),
        }
    }

    fn apply_matrix(&mut self, matrix: &[f32; 20]) {
        for px in &mut self.pixels {
            let alpha = px[3];
            if alpha <= 0.0 {
                continue;
            }
            let [red, green, blue] = [px[0] / alpha, px[1] / alpha, px[2] / alpha];
            let row = |idx: usize| {
                (matrix[idx] * red
                    + matrix[idx + 1] * green
                    + matrix[idx + 2] * blue
                    + matrix[idx + 3] * alpha
                    + matrix[idx + 4])
                    .clamp(0.0, 1.0)
            };
            let out_alpha = row(15);
            *px = [
                row(0) * out_alpha,
                row(5) * out_alpha,
                row(10) * out_alpha,
                out_alpha,
            ];
        }
    }

    fn blur_channel(&mut self, channel: usize, std_deviation: f64) {
        let mut values: Vec<f32> = self.pixels.iter().map(|px| px[channel]).collect();
        gaussian_blur(&mut values, self.width, self.height, std_deviation);
        for (px, value) in self.pixels.iter_mut().zip(values) {
            px[channel] = value;
        }
    }

    fn apply_drop_shadow(&mut self, offset: Vec2, std_deviation: f64, color: &[f32; 4]) {
        let dx = offset.x.round().to_isize().unwrap_or(0);
        let dy = offset.y.round().to_isize().unwrap_or(0);
        let mut alpha = vec![0.0; self.pixels.len()];
        for row in 0..self.height {
            let Some(source_y) = row.checked_add_signed(-dy).filter(|&sy| sy < self.height) else {
                continue;
            };
            for col in 0..self.width {
                if let Some(source_x) = col.checked_add_signed(-dx).filter(|&sx| sx < self.width) {
                    alpha[row * self.width + col] =
                        self.pixels[source_y * self.width + source_x][3];
                }
            }
        }
        gaussian_blur(&mut alpha, self.width, self.height, std_deviation);
        for row in 0..self.height {
            for col in 0..self.width {
                let shadow = alpha[row * self.width + col];
                let px = &mut self.pixels[row * self.width + col];
                let under = 1.0 - px[3];
                for channel in 0..4 {
                    px[channel] += color[channel] * shadow * under;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one_pixel(rgba: [u8; 4]) -> FilterImage {
        FilterImage::from_rgba8(&rgba, 1, 1)
    }

    #[test]
    fn grayscale_uses_rec709_luma() {
        let mut image = one_pixel([255, 0, 0, 255]);
        image.apply(&PixelFilter::Matrix(grayscale(1.0)));
        assert_eq!(image.to_rgba8(), vec![54, 54, 54, 255]);
    }

    #[test]
    fn invert_works_on_unpremultiplied_colour() {
        let mut image = one_pixel([100, 0, 0, 128]);
        image.apply(&PixelFilter::Matrix(linear(-1.0, 1.0)));
        assert_eq!(image.to_rgba8(), vec![56, 255, 255, 128]);
    }

    #[test]
    fn brightness_clamps_each_step() {
        let mut image = one_pixel([200, 100, 0, 255]);
        image.apply(&PixelFilter::Matrix(linear(2.0, 0.0)));
        image.apply(&PixelFilter::Matrix(linear(0.5, 0.0)));
        assert_eq!(image.to_rgba8(), vec![128, 100, 0, 255]);
    }

    #[test]
    fn drop_shadow_sits_under_the_source() {
        let mut data = vec![0; 3 * 3 * 4];
        data[..4].copy_from_slice(&[0, 0, 255, 255]);
        let mut image = FilterImage::from_rgba8(&data, 3, 3);
        image.apply(&PixelFilter::DropShadow {
            offset: Vec2::new(1.0, 1.0),
            std_deviation: 0.0,
            color: [1.0, 0.0, 0.0, 1.0],
        });
        let out = image.to_rgba8();
        assert_eq!(&out[..4], &[0, 0, 255, 255]);
        assert_eq!(&out[16..20], &[255, 0, 0, 255]);
        assert_eq!(&out[4..8], &[0, 0, 0, 0]);
    }

    #[test]
    fn reach_adds_up_through_the_chain() {
        let reach = filter_reach(&[
            PixelFilter::Blur(2.0),
            PixelFilter::DropShadow {
                offset: Vec2::new(4.0, -1.0),
                std_deviation: 1.0,
                color: [0.0; 4],
            },
        ]);
        assert_eq!(reach, Rect::new(-6.0, -10.0, 13.0, 8.0));
    }

    fn rect_scene(offset: Vec2, color: peniko::Color) -> Scene {
        let mut scene = Scene::new();
        scene.fill(
            peniko::Fill::NonZero,
            Affine::translate(offset),
            color,
            None,
            &Rect::new(0.0, 0.0, 12.0, 12.0),
        );
        scene
    }

    #[test]
    fn filtered_image_cache_hits_and_invalidates_on_content_or_filter_change() {
        let limit = Rect::new(0.0, 0.0, 200.0, 200.0);
        let filters = [PixelFilter::Blur(1.5)];
        let red = peniko::Color::from_rgb8(220, 40, 20);
        let blue = peniko::Color::from_rgb8(20, 40, 220);

        let FilterOutput::Image(first, _) =
            filtered_image(rect_scene(Vec2::new(10.0, 10.0), red), &filters, limit)
        else {
            panic!("expected filtered image");
        };
        let FilterOutput::Image(second, _) =
            filtered_image(rect_scene(Vec2::new(10.0, 10.0), red), &filters, limit)
        else {
            panic!("expected cached filtered image");
        };
        assert_eq!(first.image.data.id(), second.image.data.id());

        let FilterOutput::Image(scrolled, _) =
            filtered_image(rect_scene(Vec2::new(10.0, 40.0), red), &filters, limit)
        else {
            panic!("expected scroll-shifted cached filtered image");
        };
        assert_eq!(first.image.data.id(), scrolled.image.data.id());

        let FilterOutput::Image(recolored, _) =
            filtered_image(rect_scene(Vec2::new(10.0, 10.0), blue), &filters, limit)
        else {
            panic!("expected invalidated filtered image");
        };
        assert_ne!(first.image.data.id(), recolored.image.data.id());

        let FilterOutput::Image(more_blur, _) = filtered_image(
            rect_scene(Vec2::new(10.0, 10.0), red),
            &[PixelFilter::Blur(3.0)],
            limit,
        ) else {
            panic!("expected re-filtered image");
        };
        assert_ne!(first.image.data.id(), more_blur.image.data.id());
    }

    #[test]
    fn filtered_backdrop_cache_hits_and_invalidates_on_content_change() {
        let area = Rect::new(0.0, 0.0, 20.0, 20.0);
        let filters = [PixelFilter::Blur(1.0)];
        let red = peniko::Color::from_rgb8(200, 30, 30);
        let green = peniko::Color::from_rgb8(30, 200, 30);

        let (first, _) =
            filtered_backdrop(rect_scene(Vec2::ZERO, red), area, &filters).expect("backdrop image");
        let (second, _) = filtered_backdrop(rect_scene(Vec2::ZERO, red), area, &filters)
            .expect("cached backdrop image");
        assert_eq!(first.image.data.id(), second.image.data.id());

        let (updated, _) = filtered_backdrop(rect_scene(Vec2::ZERO, green), area, &filters)
            .expect("invalidated backdrop image");
        assert_ne!(first.image.data.id(), updated.image.data.id());
    }
}
