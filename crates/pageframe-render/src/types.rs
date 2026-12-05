// Copyright (c) DioxusLabs and the anyrender contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use peniko::{Brush, BrushRef, Color, Gradient, ImageBrush, ImageBrushRef};
use std::{any::Any, sync::Arc};

use crate::ResourceId;

pub type NormalizedCoord = i16;

#[derive(Copy, Clone, Debug, PartialEq)]
#[expect(
    clippy::min_ident_chars,
    reason = "public glyph coordinates match graphics crate conventions"
)]
pub struct Glyph {
    pub id: u32,
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Debug)]
pub enum Paint<
    ImageType = ImageBrush,
    GradientType = Gradient,
    CustomType = Arc<dyn Any + Send + Sync>,
> {
    Solid(Color),
    Gradient(GradientType),
    Image(ImageType),
    Resource(ImageBrush<ResourceId>),
    Custom(CustomType),
}

impl<ImageType: PartialEq, GradientType: PartialEq> PartialEq
    for Paint<ImageType, GradientType, Arc<dyn Any + Send + Sync>>
{
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Solid(left), Self::Solid(right)) => left == right,
            (Self::Gradient(left), Self::Gradient(right)) => left == right,
            (Self::Image(left), Self::Image(right)) => left == right,
            (Self::Resource(left), Self::Resource(right)) => left == right,
            (Self::Custom(left), Self::Custom(right)) => Arc::ptr_eq(left, right),
            _ => false,
        }
    }
}

pub type PaintRef<'paint> =
    Paint<ImageBrushRef<'paint>, &'paint Gradient, &'paint (dyn Any + Send + Sync)>;

impl Paint {
    #[must_use]
    pub fn as_ref(&self) -> PaintRef<'_> {
        match self {
            Self::Solid(color) => Paint::Solid(*color),
            Self::Gradient(gradient) => Paint::Gradient(gradient),
            Self::Image(image) => Paint::Image(image.as_ref()),
            Self::Resource(id) => Paint::Resource(*id),
            Self::Custom(custom) => Paint::Custom(custom.as_ref()),
        }
    }
}

impl<'paint> From<&'paint Paint> for PaintRef<'paint> {
    fn from(paint: &'paint Paint) -> Self {
        paint.as_ref()
    }
}

impl<'paint> From<PaintRef<'paint>> for BrushRef<'paint> {
    fn from(value: PaintRef<'paint>) -> Self {
        match value {
            Paint::Solid(color) => Brush::Solid(color),
            Paint::Gradient(gradient) => Brush::Gradient(gradient),
            Paint::Image(image) => Brush::Image(image),
            Paint::Resource(_) | Paint::Custom(_) => Brush::Solid(Color::TRANSPARENT),
        }
    }
}

impl<ImageType, GradientType, CustomType> From<Color>
    for Paint<ImageType, GradientType, CustomType>
{
    fn from(value: Color) -> Self {
        Self::Solid(value)
    }
}

impl<'paint, ImageType, CustomType> From<&'paint Gradient>
    for Paint<ImageType, &'paint Gradient, CustomType>
{
    fn from(value: &'paint Gradient) -> Self {
        Self::Gradient(value)
    }
}

impl<'paint, GradientType, CustomType> From<ImageBrushRef<'paint>>
    for Paint<ImageBrushRef<'paint>, GradientType, CustomType>
{
    fn from(value: ImageBrushRef<'paint>) -> Self {
        Self::Image(value)
    }
}

impl<ImageType, GradientType> From<Arc<dyn Any + Send + Sync>>
    for Paint<ImageType, GradientType, Arc<dyn Any + Send + Sync>>
{
    fn from(value: Arc<dyn Any + Send + Sync>) -> Self {
        Self::Custom(value)
    }
}

impl<'paint> From<BrushRef<'paint>> for PaintRef<'paint> {
    fn from(value: BrushRef<'paint>) -> Self {
        match value {
            BrushRef::Solid(color) => Self::Solid(color),
            BrushRef::Gradient(gradient) => Self::Gradient(gradient),
            BrushRef::Image(image) => Self::Image(image),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CompositeAlphaMode {
    #[default]
    Auto,
    Opaque,
    Transparent,
}

#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct RendererConfig {
    pub base_color: Option<Color>,
    pub composite_alpha_mode: Option<CompositeAlphaMode>,
}

impl RendererConfig {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            base_color: None,
            composite_alpha_mode: None,
        }
    }

    #[must_use]
    pub const fn base_color(self, base_color: Color) -> Self {
        Self {
            base_color: Some(base_color),
            ..self
        }
    }

    #[must_use]
    pub const fn composite_alpha_mode(self, mode: CompositeAlphaMode) -> Self {
        Self {
            composite_alpha_mode: Some(mode),
            ..self
        }
    }
}
