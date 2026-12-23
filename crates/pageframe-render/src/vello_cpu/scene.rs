// Copyright (c) DioxusLabs and the anyrender contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use std::sync::Arc;

use ::vello_cpu::{PaintType, Pixmap};
use glifo::FontEmbolden;
use kurbo::{Affine, BezPath, Diagonal2, Rect, Shape, Stroke};
use num_traits::ToPrimitive as _;
use peniko::{BlendMode, Color, Fill, FontData, ImageBrush, StyleRef};

use super::glyph_origin::GlyphOriginSnap;
use super::image_cache::{ImageCache, ImageCacheConfig};
use crate::{
    Filter, Glyph, NormalizedCoord, Paint, PaintRef, PaintScene, RenderContext, RetainedFragment,
    replay_scene_ref,
};

const DEFAULT_TOLERANCE: f64 = 0.1;

fn font_space(glyph_transform: Option<Affine>) -> Affine {
    Affine::FLIP_Y * glyph_transform.unwrap_or_default() * Affine::FLIP_Y
}

fn supports_glyph_caching(transform: Affine, glyph_transform: Option<Affine>) -> bool {
    let [scale_x, skew_y, skew_x, scale_y, _, _] =
        (transform * glyph_transform.unwrap_or_default()).as_coeffs();
    skew_y == 0.0 && skew_x == 0.0 && scale_x > 0.0 && scale_x.to_bits() == scale_y.to_bits()
}

enum LayerKind {
    Layer,
    Clip,
}

pub struct VelloCpuScenePainter {
    pub(super) render_ctx: ::vello_cpu::RenderContext,
    pub(super) resources: ::vello_cpu::Resources,
    pub(super) image_cache: ImageCache,
    layer_stack: Vec<LayerKind>,
    scratch_path: BezPath,
    glyph_caching: bool,
}

fn load_path<'path>(scratch: &'path mut BezPath, shape: &impl Shape) -> &'path BezPath {
    scratch.truncate(0);
    scratch.extend(shape.path_elements(DEFAULT_TOLERANCE));
    scratch
}

impl VelloCpuScenePainter {
    #[must_use]
    pub fn new(width: u16, height: u16) -> Self {
        Self::with_image_cache_config(width, height, ImageCacheConfig::default())
    }

    #[must_use]
    pub fn with_image_cache_config(width: u16, height: u16, config: ImageCacheConfig) -> Self {
        Self {
            render_ctx: ::vello_cpu::RenderContext::new(width, height),
            resources: ::vello_cpu::Resources::new(),
            image_cache: ImageCache::new(config),
            layer_stack: Vec::new(),
            scratch_path: BezPath::new(),
            glyph_caching: false,
        }
    }

    pub fn set_glyph_caching(&mut self, enabled: bool) {
        self.glyph_caching = enabled;
    }

    fn convert_paint(&mut self, paint: &PaintRef<'_>) -> PaintType {
        match paint {
            Paint::Solid(alpha_color) => PaintType::Solid(*alpha_color),
            Paint::Gradient(gradient) => PaintType::Gradient((*gradient).clone()),
            Paint::Image(image) => PaintType::Image(ImageBrush {
                image: self
                    .image_cache
                    .get_or_register(&mut self.resources, image.image),
                sampler: image.sampler,
            }),
            Paint::Resource(_) => PaintType::Solid(peniko::color::palette::css::TRANSPARENT),
            Paint::Custom(custom) => {
                if let Some(nv12) = custom.downcast_ref::<crate::Nv12Image>() {
                    let converted = nv12.to_rgba_image_data();
                    PaintType::Image(ImageBrush {
                        image: self
                            .image_cache
                            .get_or_register(&mut self.resources, &converted),
                        sampler: nv12.sampler,
                    })
                } else {
                    PaintType::Solid(peniko::color::palette::css::TRANSPARENT)
                }
            }
        }
    }

    pub fn maintain(&mut self) {
        self.image_cache.maintain(&mut self.resources);
    }

    pub fn clear_image_cache(&mut self) {
        self.image_cache.clear(&mut self.resources);
    }

    #[must_use]
    pub fn finish(mut self) -> Pixmap {
        let mut pixmap = Pixmap::new(self.render_ctx.width(), self.render_ctx.height());
        self.render_ctx.render(pixmap.as_mut(), &mut self.resources);
        pixmap
    }
}

impl RenderContext for VelloCpuScenePainter {}
impl PaintScene for VelloCpuScenePainter {
    fn reset(&mut self) {
        self.render_ctx.reset();
        self.layer_stack.clear();
    }

    fn push_layer(
        &mut self,
        fill: Fill,
        blend: impl Into<BlendMode>,
        alpha: f32,
        transform: Affine,
        clip: &impl Shape,
        filter: Option<Arc<Filter>>,
        _backdrop_filter: Option<Arc<Filter>>,
    ) {
        #[cfg(feature = "filters")]
        let filter = filter
            .as_deref()
            .and_then(super::filters::convert_filter)
            .filter(|_| cfg!(not(feature = "multithreading")));

        #[cfg(not(feature = "filters"))]
        let filter = {
            let _ = filter;
            None
        };

        self.render_ctx.set_transform(transform);
        self.render_ctx.set_fill_rule(fill);
        self.layer_stack.push(LayerKind::Layer);
        self.render_ctx.push_layer(
            Some(load_path(&mut self.scratch_path, clip)),
            Some(blend.into()),
            Some(alpha),
            None,
            filter,
        );
    }

    fn push_clip_layer(&mut self, fill: Fill, transform: Affine, clip: &impl Shape) {
        self.render_ctx.set_transform(transform);
        self.render_ctx.set_fill_rule(fill);
        if let Some(rect) = clip.as_rect() {
            self.layer_stack.push(LayerKind::Clip);
            self.render_ctx.push_clip_rect(&rect);
        } else {
            self.layer_stack.push(LayerKind::Layer);
            self.render_ctx
                .push_clip_layer(load_path(&mut self.scratch_path, clip));
        }
    }

    fn pop_layer(&mut self) {
        match self.layer_stack.pop() {
            Some(LayerKind::Layer) => self.render_ctx.pop_layer(),
            Some(LayerKind::Clip) => self.render_ctx.pop_clip(),
            None => {}
        }
    }

    fn stroke<'paint>(
        &mut self,
        style: &Stroke,
        transform: Affine,
        paint: impl Into<PaintRef<'paint>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
    ) {
        self.render_ctx.set_transform(transform);
        self.render_ctx.set_stroke(style.clone());
        let paint = self.convert_paint(&paint.into());
        self.render_ctx.set_paint(paint);
        self.render_ctx
            .set_paint_transform(brush_transform.unwrap_or(Affine::IDENTITY));
        self.render_ctx
            .stroke_path(load_path(&mut self.scratch_path, shape));
    }

    fn fill<'paint>(
        &mut self,
        style: Fill,
        transform: Affine,
        paint: impl Into<PaintRef<'paint>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
    ) {
        let paint = paint.into();
        self.render_ctx.set_transform(transform);
        self.render_ctx.set_fill_rule(style);
        let paint = self.convert_paint(&paint);
        self.render_ctx.set_paint(paint);
        self.render_ctx
            .set_paint_transform(brush_transform.unwrap_or(Affine::IDENTITY));
        if let Some(rect) = shape.as_rect() {
            self.render_ctx.fill_rect(&rect);
        } else {
            self.render_ctx
                .fill_path(load_path(&mut self.scratch_path, shape));
        }
    }

    fn draw_glyphs<'paint, 'scene: 'paint>(
        &'scene mut self,
        font: &'paint FontData,
        font_size: f32,
        hint: bool,
        normalized_coords: &'paint [NormalizedCoord],
        embolden: kurbo::Vec2,
        style: impl Into<StyleRef<'paint>>,
        paint: impl Into<PaintRef<'paint>>,
        _brush_alpha: f32,
        transform: Affine,
        glyph_transform: Option<Affine>,
        glyphs: impl Iterator<Item = Glyph> + Clone,
    ) {
        let paint = paint.into();
        #[cfg(target_os = "windows")]
        if let Paint::Custom(custom) = &paint
            && let Some(native) = custom.downcast_ref::<crate::directwrite::GlyphPaint>()
        {
            native.draw(self, font, font_size, transform, glyphs);
            return;
        }
        self.render_ctx.set_transform(transform);
        let paint = self.convert_paint(&paint);
        self.render_ctx.set_paint(paint);

        let glyph_caching =
            self.glyph_caching && supports_glyph_caching(transform, glyph_transform);
        let snap = GlyphOriginSnap::new(transform, font_size, embolden, hint);
        let style: StyleRef<'paint> = style.into();
        match style {
            StyleRef::Fill(fill) => {
                self.render_ctx.set_fill_rule(fill);
                let _ = self
                    .render_ctx
                    .glyph_run(&mut self.resources, font)
                    .atlas_cache(glyph_caching)
                    .font_size(font_size)
                    .hint(hint)
                    .normalized_coords(normalized_coords)
                    .font_embolden(FontEmbolden::new(Diagonal2::new(embolden.x, embolden.y)))
                    .glyph_transform(font_space(glyph_transform))
                    .fill_glyphs(glyphs.map(|glyph| ::vello_cpu::Glyph {
                        id: glyph.id,
                        x: snap.map_or(glyph.x, |snap| snap.snap_x(glyph.x)),
                        y: snap.map_or(glyph.y, |snap| snap.snap_y(glyph.y)),
                    }));
            }
            StyleRef::Stroke(stroke) => {
                self.render_ctx.set_stroke(stroke.clone());
                let _ = self
                    .render_ctx
                    .glyph_run(&mut self.resources, font)
                    .atlas_cache(glyph_caching)
                    .font_size(font_size)
                    .hint(hint)
                    .normalized_coords(normalized_coords)
                    .glyph_transform(font_space(glyph_transform))
                    .stroke_glyphs(glyphs.map(|glyph| ::vello_cpu::Glyph {
                        id: glyph.id,
                        x: snap.map_or(glyph.x, |snap| snap.snap_x(glyph.x)),
                        y: snap.map_or(glyph.y, |snap| snap.snap_y(glyph.y)),
                    }));
            }
        }
    }

    fn draw_box_shadow(
        &mut self,
        transform: Affine,
        rect: Rect,
        color: Color,
        radius: f64,
        std_dev: f64,
    ) {
        self.render_ctx.set_transform(transform);
        self.render_ctx.set_paint(PaintType::Solid(color));
        self.render_ctx.reset_paint_transform();
        self.render_ctx.fill_blurred_rounded_rect(
            &rect,
            radius.to_f32().unwrap_or(0.0),
            std_dev.to_f32().unwrap_or(0.0),
            false,
        );
    }

    fn supports_retained_fragments(&self) -> bool {
        true
    }

    fn draw_retained_fragment(&mut self, fragment: &RetainedFragment, transform: Affine) {
        replay_scene_ref(fragment.commands(), self, transform);
    }
}

#[cfg(test)]
mod clip_rule_tests {
    use kurbo::{Affine, BezPath, Rect};
    use peniko::{Fill, Mix, color::palette::css::RED};

    use super::VelloCpuScenePainter;
    use crate::vello_cpu::VelloCpuImageRenderer;
    use crate::{PaintScene, recording::Scene, render_to_buffer};

    #[derive(Clone, Copy)]
    enum ClipKind {
        ClipLayer,
        CompositingLayer,
    }

    #[derive(Clone, Copy)]
    enum Playback {
        Direct,
        Replayed,
    }

    fn render_clip(fill: Fill, clip_kind: ClipKind, playback: Playback) -> Vec<u8> {
        let path = BezPath::from_svg("M0 0H100V100H0Z M25 25H75V75H25Z").unwrap();
        let draw = |scene: &mut VelloCpuScenePainter| match playback {
            Playback::Replayed => {
                let mut recording = Scene::new();
                draw_clipped(&mut recording, fill, clip_kind, &path);
                scene.append_scene(recording, Affine::IDENTITY);
            }
            Playback::Direct => {
                draw_clipped(scene, fill, clip_kind, &path);
            }
        };
        render_to_buffer::<VelloCpuImageRenderer, _>(draw, 100, 100)
    }

    fn draw_clipped(scene: &mut impl PaintScene, fill: Fill, clip_kind: ClipKind, path: &BezPath) {
        match clip_kind {
            ClipKind::CompositingLayer => {
                scene.push_layer(fill, Mix::Normal, 1.0, Affine::IDENTITY, path, None, None);
            }
            ClipKind::ClipLayer => {
                scene.push_clip_layer(fill, Affine::IDENTITY, path);
            }
        }
        scene.fill(
            Fill::NonZero,
            Affine::IDENTITY,
            RED,
            None,
            &Rect::new(0.0, 0.0, 100.0, 100.0),
        );
        scene.pop_layer();
    }

    fn assert_pixels(clip_kind: ClipKind, playback: Playback) {
        for fill in [Fill::NonZero, Fill::EvenOdd] {
            let buffer = render_clip(fill, clip_kind, playback);
            let pixel =
                |col: usize, row: usize| &buffer[(row * 100 + col) * 4..(row * 100 + col) * 4 + 4];
            assert_eq!(pixel(10, 10), &[255, 0, 0, 255]);
            assert_eq!(
                pixel(50, 50),
                if fill == Fill::EvenOdd {
                    &[0, 0, 0, 0]
                } else {
                    &[255, 0, 0, 255]
                }
            );
        }
    }

    #[test]
    fn clip_layers_respect_fill_rule() {
        assert_pixels(ClipKind::ClipLayer, Playback::Direct);
    }

    #[test]
    fn compositing_layers_respect_fill_rule() {
        assert_pixels(ClipKind::CompositingLayer, Playback::Direct);
    }

    #[test]
    fn overlapping_fills_in_path_clip_are_antialiased_once() {
        let render = |fills: usize| {
            render_to_buffer::<VelloCpuImageRenderer, _>(
                |scene| {
                    scene.push_clip_layer(
                        Fill::NonZero,
                        Affine::IDENTITY,
                        &kurbo::Circle::new((50.0, 50.0), 40.3),
                    );
                    for _ in 0..fills {
                        scene.fill(
                            Fill::NonZero,
                            Affine::IDENTITY,
                            RED,
                            None,
                            &Rect::new(0.0, 0.0, 100.0, 100.0),
                        );
                    }
                    scene.pop_layer();
                },
                100,
                100,
            )
        };
        let once = render(1);
        let twice = render(3);
        let edge = (50 * 100 + 90) * 4;
        assert!(once[edge + 3] > 0 && once[edge + 3] < 255);
        assert_eq!(once, twice);
    }

    #[test]
    fn rect_clips_and_fills() {
        let buffer = render_to_buffer::<VelloCpuImageRenderer, _>(
            |scene| {
                scene.push_layer(
                    Fill::NonZero,
                    Mix::Normal,
                    1.0,
                    Affine::IDENTITY,
                    &Rect::new(0.0, 0.0, 80.0, 100.0),
                    None,
                    None,
                );
                scene.push_clip_layer(
                    Fill::NonZero,
                    Affine::translate((20.0, 20.0)),
                    &Rect::new(0.0, 0.0, 80.0, 60.0),
                );
                scene.fill(
                    Fill::NonZero,
                    Affine::IDENTITY,
                    RED,
                    None,
                    &Rect::new(0.0, 0.0, 100.0, 100.0),
                );
                scene.pop_layer();
                scene.pop_layer();
                scene.fill(
                    Fill::NonZero,
                    Affine::IDENTITY,
                    RED,
                    None,
                    &Rect::new(90.0, 90.0, 100.0, 100.0),
                );
            },
            100,
            100,
        );
        let pixel =
            |col: usize, row: usize| &buffer[(row * 100 + col) * 4..(row * 100 + col) * 4 + 4];
        assert_eq!(pixel(50, 50), &[255, 0, 0, 255]);
        assert_eq!(pixel(10, 50), &[0, 0, 0, 0]);
        assert_eq!(pixel(50, 10), &[0, 0, 0, 0]);
        assert_eq!(pixel(50, 90), &[0, 0, 0, 0]);
        assert_eq!(pixel(85, 50), &[0, 0, 0, 0]);
        assert_eq!(pixel(95, 95), &[255, 0, 0, 255]);
    }

    #[test]
    fn scene_replay_preserves_clip_rules() {
        assert_pixels(ClipKind::ClipLayer, Playback::Replayed);
        assert_pixels(ClipKind::CompositingLayer, Playback::Replayed);
    }
}
