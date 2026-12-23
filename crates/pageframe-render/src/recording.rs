// Copyright (c) DioxusLabs and the anyrender contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use std::sync::Arc;

use crate::{Filter, Glyph, NormalizedCoord, Paint, PaintRef, PaintScene, RenderContext};
use kurbo::{Affine, BezPath, Rect, Shape, Stroke};
use peniko::{BlendMode, Color, Fill, FontData, Style, StyleRef};

const DEFAULT_TOLERANCE: f64 = 0.1;

#[derive(Clone, Debug, PartialEq)]
pub enum RenderCommand<Font = FontData, Brush = Paint> {
    PushLayer(LayerCommand),
    PushClipLayer(ClipCommand),
    PopLayer,
    Stroke(StrokeCommand<Brush>),
    Fill(FillCommand<Brush>),
    GlyphRun(GlyphRunCommand<Font, Brush>),
    BoxShadow(BoxShadowCommand),
}

impl RenderCommand {
    fn apply_transform(mut self, transform: Affine) -> Self {
        match &mut self {
            Self::PushLayer(cmd) => cmd.transform = transform * cmd.transform,
            Self::PushClipLayer(cmd) => cmd.transform = transform * cmd.transform,
            Self::PopLayer => {}
            Self::Stroke(cmd) => cmd.transform = transform * cmd.transform,
            Self::Fill(cmd) => cmd.transform = transform * cmd.transform,
            Self::GlyphRun(cmd) => cmd.transform = transform * cmd.transform,
            Self::BoxShadow(cmd) => cmd.transform = transform * cmd.transform,
        }

        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LayerCommand {
    pub fill: Fill,
    pub blend: BlendMode,
    pub alpha: f32,
    pub transform: Affine,
    pub clip: BezPath,
    pub filter: Option<Arc<Filter>>,
    pub backdrop_filter: Option<Arc<Filter>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClipCommand {
    pub fill: Fill,
    pub transform: Affine,
    pub clip: BezPath,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StrokeCommand<Brush = Paint> {
    pub style: Stroke,
    pub transform: Affine,
    pub brush: Brush,
    pub brush_transform: Option<Affine>,
    pub shape: BezPath,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FillCommand<Brush = Paint> {
    pub fill: Fill,
    pub transform: Affine,
    pub brush: Brush,
    pub brush_transform: Option<Affine>,
    pub shape: BezPath,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GlyphRunCommand<Font = FontData, Brush = Paint> {
    pub font_data: Font,
    pub font_size: f32,
    pub hint: bool,
    pub normalized_coords: Vec<NormalizedCoord>,
    pub embolden: kurbo::Vec2,
    pub style: Style,
    pub brush: Brush,
    pub brush_alpha: f32,
    pub transform: Affine,
    pub glyph_transform: Option<Affine>,
    pub glyphs: Vec<Glyph>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BoxShadowCommand {
    pub transform: Affine,
    pub rect: Rect,
    pub brush: Color,
    pub radius: f64,
    pub std_dev: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    pub tolerance: f64,
    pub commands: Vec<RenderCommand>,
}

impl Default for Scene {
    fn default() -> Self {
        Self {
            tolerance: DEFAULT_TOLERANCE,
            commands: Vec::new(),
        }
    }
}

impl Scene {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_tolerance(tolerance: f64) -> Self {
        Self {
            tolerance,
            commands: Vec::new(),
        }
    }

    fn convert_paint(paint_ref: &PaintRef<'_>) -> Paint {
        match paint_ref {
            Paint::Solid(color) => Paint::Solid(*color),
            Paint::Gradient(gradient) => Paint::Gradient((*gradient).clone()),
            Paint::Image(image) => Paint::Image(image.to_owned()),
            Paint::Resource(id) => Paint::Resource(*id),
            Paint::Custom(custom) => custom
                .downcast_ref::<crate::Nv12Image>()
                .map_or(Paint::Solid(Color::TRANSPARENT), |nv12| {
                    Paint::Custom(Arc::new(nv12.clone()))
                }),
        }
    }
}

impl RenderContext for Scene {}
impl PaintScene for Scene {
    fn reset(&mut self) {
        self.commands.clear();
    }

    fn push_layer(
        &mut self,
        fill: Fill,
        blend: impl Into<BlendMode>,
        alpha: f32,
        transform: Affine,
        clip: &impl Shape,
        filter: Option<Arc<Filter>>,
        backdrop_filter: Option<Arc<Filter>>,
    ) {
        let blend = blend.into();
        let clip = clip.into_path(self.tolerance);
        let layer = LayerCommand {
            fill,
            blend,
            alpha,
            transform,
            clip,
            filter,
            backdrop_filter,
        };
        self.commands.push(RenderCommand::PushLayer(layer));
    }

    fn push_clip_layer(&mut self, fill: Fill, transform: Affine, clip: &impl Shape) {
        let clip = clip.into_path(self.tolerance);
        let layer = ClipCommand {
            fill,
            transform,
            clip,
        };
        self.commands.push(RenderCommand::PushClipLayer(layer));
    }

    fn pop_layer(&mut self) {
        self.commands.push(RenderCommand::PopLayer);
    }

    fn stroke<'paint>(
        &mut self,
        style: &Stroke,
        transform: Affine,
        paint_ref: impl Into<PaintRef<'paint>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
    ) {
        let shape = shape.into_path(self.tolerance);
        let brush = Self::convert_paint(&paint_ref.into());
        let stroke = StrokeCommand {
            style: style.clone(),
            transform,
            brush,
            brush_transform,
            shape,
        };
        self.commands.push(RenderCommand::Stroke(stroke));
    }

    fn fill<'paint>(
        &mut self,
        style: Fill,
        transform: Affine,
        paint: impl Into<PaintRef<'paint>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
    ) {
        let shape = shape.into_path(self.tolerance);
        let brush = Self::convert_paint(&paint.into());
        let fill = FillCommand {
            fill: style,
            transform,
            brush,
            brush_transform,
            shape,
        };
        self.commands.push(RenderCommand::Fill(fill));
    }

    fn draw_glyphs<'paint, 'scene: 'paint>(
        &'scene mut self,
        font: &'paint FontData,
        font_size: f32,
        hint: bool,
        normalized_coords: &'paint [NormalizedCoord],
        embolden: kurbo::Vec2,
        style: impl Into<StyleRef<'paint>>,
        paint_ref: impl Into<PaintRef<'paint>>,
        brush_alpha: f32,
        transform: Affine,
        glyph_transform: Option<Affine>,
        glyphs: impl Iterator<Item = Glyph>,
    ) {
        let brush = Self::convert_paint(&paint_ref.into());
        let glyph_run = GlyphRunCommand {
            font_data: font.clone(),
            font_size,
            hint,
            normalized_coords: normalized_coords.to_vec(),
            embolden,
            style: style.into().to_owned(),
            brush,
            brush_alpha,
            transform,
            glyph_transform,
            glyphs: glyphs.collect(),
        };
        self.commands.push(RenderCommand::GlyphRun(glyph_run));
    }

    fn draw_box_shadow(
        &mut self,
        transform: Affine,
        rect: Rect,
        brush: Color,
        radius: f64,
        std_dev: f64,
    ) {
        let box_shadow = BoxShadowCommand {
            transform,
            rect,
            brush,
            radius,
            std_dev,
        };
        self.commands.push(RenderCommand::BoxShadow(box_shadow));
    }

    fn append_scene(&mut self, scene: Scene, scene_transform: Affine) {
        self.commands.extend(
            scene
                .commands
                .into_iter()
                .map(|cmd| cmd.apply_transform(scene_transform)),
        );
    }
}
