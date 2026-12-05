// Copyright 2025 the Vello Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use kurbo::{Affine, Rect, Vec2};
use peniko::color::{AlphaColor, Srgb};
use smallvec::SmallVec;

mod color_matrix;
mod primitives;

pub use color_matrix::color_transformation;
pub use primitives::{
    blur, component_transfer, composite, convolution, displacement, lighting, morphology, shadow,
    turbulence,
};

use self::{
    blur::GaussianBlurFilter,
    color_transformation::ColorMatrix,
    component_transfer::ComponentTransferFilter,
    composite::CompositeOperator,
    convolution::ConvolutionKernel,
    displacement::DisplacementMapFilter,
    lighting::{DiffuseLightingFilter, SpecularLightingFilter},
    morphology::MorphologyFilter,
    shadow::DropShadow,
    turbulence::TurbulenceFilter,
};

#[derive(Debug, Clone, PartialEq)]
pub struct Filter {
    primitives: SmallVec<[FilterGraphNode; 1]>,
    output: FilterId,
    expansion_rect: Rect,
}

impl Default for Filter {
    fn default() -> Self {
        Self::empty()
    }
}

impl Filter {
    #[must_use]
    pub fn empty() -> Self {
        Self {
            primitives: SmallVec::new(),
            output: FilterId(0),
            expansion_rect: Rect::ZERO,
        }
    }

    #[must_use]
    pub fn single(primitive: FilterEffect) -> Self {
        let mut graph = Self::empty();
        let filter_id = graph.add(primitive, FilterInputs::NONE);
        graph.set_output(filter_id);
        graph
    }

    #[must_use]
    pub fn linear_list(primitives: impl Iterator<Item = FilterEffect>) -> Self {
        let mut graph = Self::empty();
        let mut last_id = None;
        for primitive in primitives {
            let inputs = FilterInputs {
                primary: last_id.map(FilterInput::Result),
                secondary: None,
            };
            let filter_id = graph.add(primitive, inputs);
            graph.set_output(filter_id);
            last_id = Some(filter_id);
        }
        graph
    }

    pub fn add(&mut self, effect: FilterEffect, inputs: FilterInputs) -> FilterId {
        let id = FilterId(u16::try_from(self.primitives.len()).unwrap_or(u16::MAX));
        let primitive_rect = effect.expansion_rect();
        self.expansion_rect = self.expansion_rect.union(primitive_rect);
        self.primitives.push(FilterGraphNode { effect, inputs });
        id
    }

    #[must_use]
    pub fn nodes(&self) -> &[FilterGraphNode] {
        &self.primitives
    }

    #[must_use]
    pub const fn output(&self) -> FilterId {
        self.output
    }

    fn set_output(&mut self, output: FilterId) {
        self.output = output;
    }

    #[must_use]
    pub fn linear_bounds_expansion(&self, transform: &Affine) -> Rect {
        let [m00, m01, m10, m11, _, _] = transform.as_coeffs();
        let linear_only = Affine::new([m00, m01, m10, m11, 0.0, 0.0]);
        self.bounds_expansion(&linear_only)
    }

    #[must_use]
    pub fn bounds_expansion(&self, transform: &Affine) -> Rect {
        transform.transform_rect_bbox(self.expansion_rect)
    }

    #[must_use]
    pub const fn expansion_rect(&self) -> Rect {
        self.expansion_rect
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FilterGraphNode {
    pub effect: FilterEffect,
    pub inputs: FilterInputs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FilterId(pub u16);

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FilterInputs {
    pub primary: Option<FilterInput>,
    pub secondary: Option<FilterInput>,
}

impl FilterInputs {
    pub const NONE: Self = Self {
        primary: None,
        secondary: None,
    };

    #[must_use]
    pub const fn single(input: FilterInput) -> Self {
        Self {
            primary: Some(input),
            secondary: None,
        }
    }

    #[must_use]
    pub const fn dual(input1: FilterInput, input2: FilterInput) -> Self {
        Self {
            primary: Some(input1),
            secondary: Some(input2),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterInput {
    Source(FilterSource),
    Result(FilterId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterSource {
    SourceGraphic,
    SourceAlpha,
    BackgroundImage,
    BackgroundAlpha,
    FillPaint,
    StrokePaint,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum EdgeMode {
    Duplicate,
    Wrap,
    Mirror,
    #[default]
    None,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FilterEffect {
    Flood(AlphaColor<Srgb>),
    GaussianBlur(GaussianBlurFilter),
    DropShadow(DropShadow),
    ColorMatrix(ColorMatrix),
    Offset(Vec2),
    Composite(CompositeOperator),
    Blend(BlendMode),
    Morphology(MorphologyFilter),
    ConvolveMatrix(ConvolutionKernel),
    Turbulence(TurbulenceFilter),
    DisplacementMap(DisplacementMapFilter),
    ComponentTransfer(ComponentTransferFilter),
    Image(ExternalImageSource),
    Tile,
    DiffuseLighting(DiffuseLightingFilter),
    SpecularLighting(SpecularLightingFilter),
}

#[cfg(target_pointer_width = "64")]
const _: [u8; 128] = [0; std::mem::size_of::<FilterEffect>()];
#[cfg(all(target_pointer_width = "32", target_arch = "x86"))]
const _: [u8; 84] = [0; std::mem::size_of::<FilterEffect>()];
#[cfg(all(target_pointer_width = "32", not(target_arch = "x86")))]
const _: [u8; 88] = [0; std::mem::size_of::<FilterEffect>()];

impl FilterEffect {
    #[must_use]
    pub const fn blur(radius: f32) -> Self {
        Self::GaussianBlur(GaussianBlurFilter {
            std_deviation: radius,
            edge_mode: EdgeMode::None,
        })
    }

    #[must_use]
    pub const fn drop_shadow(
        dx: f32,
        dy: f32,
        std_deviation: f32,
        color: AlphaColor<Srgb>,
    ) -> Self {
        Self::DropShadow(DropShadow {
            dx,
            dy,
            std_deviation,
            color,
            edge_mode: EdgeMode::None,
        })
    }

    #[must_use]
    pub const fn opacity(amount: f32) -> Self {
        Self::ColorMatrix(ColorMatrix::opacity(amount))
    }

    #[must_use]
    pub fn invert(amount: f32) -> Self {
        Self::ColorMatrix(ColorMatrix::invert(amount))
    }

    #[must_use]
    pub const fn brightness(amount: f32) -> Self {
        Self::ColorMatrix(ColorMatrix::brightness(amount))
    }

    #[must_use]
    pub fn contrast(amount: f32) -> Self {
        Self::ColorMatrix(ColorMatrix::contrast(amount))
    }

    #[must_use]
    pub fn hue_rotate(angle_radians: f32) -> Self {
        Self::ColorMatrix(ColorMatrix::hue_rotate(angle_radians))
    }

    #[must_use]
    pub fn saturate(amount: f32) -> Self {
        Self::ColorMatrix(ColorMatrix::saturate(amount))
    }

    #[must_use]
    pub fn sepia(amount: f32) -> Self {
        Self::ColorMatrix(ColorMatrix::sepia(amount))
    }

    #[must_use]
    pub fn grayscale(amount: f32) -> Self {
        Self::ColorMatrix(ColorMatrix::grayscale(amount))
    }

    #[must_use]
    pub fn expansion_rect(&self) -> Rect {
        match self {
            Self::GaussianBlur(blur) => {
                let radius = f64::from(blur.std_deviation * 3.0);
                Rect::new(-radius, -radius, radius, radius)
            }
            Self::Offset(offset) => {
                let dx = offset.x;
                let dy = offset.y;
                Rect::new(dx.min(0.0), dy.min(0.0), dx.max(0.0), dy.max(0.0))
            }
            Self::DropShadow(DropShadow {
                std_deviation,
                dx,
                dy,
                ..
            }) => {
                let blur_radius = f64::from(*std_deviation * 3.0);
                let dx = f64::from(*dx);
                let dy = f64::from(*dy);

                Rect::new(
                    -(blur_radius + (-dx).max(0.0)),
                    -(blur_radius + (-dy).max(0.0)),
                    blur_radius + dx.max(0.0),
                    blur_radius + dy.max(0.0),
                )
            }
            _ => Rect::ZERO,
        }
    }
}

pub type BlendMode = peniko::Mix;

#[derive(Debug, Clone, PartialEq)]
pub struct ExternalImageSource {
    pub image_id: u32,
    pub transform: Option<[f32; 6]>,
}

#[cfg(test)]
mod offset_expansion_tests {
    use super::FilterEffect;
    use kurbo::{Rect, Vec2};

    #[test]
    fn offset_expands_in_direction_of_shift() {
        let primitive = FilterEffect::Offset(Vec2 { x: 2.5, y: -3.0 });
        assert_eq!(
            primitive.expansion_rect(),
            Rect::new(0.0, -3.0, 2.5, 0.0),
            "Offset expansion should be asymmetric and include the shift vector"
        );
    }
}
