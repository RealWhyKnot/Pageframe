// Copyright 2025 the Vello Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

pub mod composite {
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub enum CompositeOperator {
        Over,
        In,
        Out,
        Atop,
        Xor,
        Arithmetic(ArithmeticCompositeOperator),
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct ArithmeticCompositeOperator {
        pub k1: f32,
        pub k2: f32,
        pub k3: f32,
        pub k4: f32,
    }
}

pub mod blur {
    use crate::filters::EdgeMode;

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct GaussianBlurFilter {
        pub std_deviation: f32,
        pub edge_mode: EdgeMode,
    }
}

pub mod shadow {
    use crate::filters::EdgeMode;
    use peniko::color::{AlphaColor, Srgb};

    #[derive(Debug, Clone, PartialEq)]
    pub struct DropShadow {
        pub dx: f32,
        pub dy: f32,
        pub std_deviation: f32,
        pub color: AlphaColor<Srgb>,
        pub edge_mode: EdgeMode,
    }
}

pub mod morphology {
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct MorphologyFilter {
        pub operator: MorphologyOperator,
        pub radius: f32,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum MorphologyOperator {
        Erode,
        Dilate,
    }
}

pub mod turbulence {
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct TurbulenceFilter {
        pub base_frequency: f32,
        pub num_octaves: u32,
        pub seed: u32,
        pub turbulence_type: TurbulenceType,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum TurbulenceType {
        FractalNoise,
        Turbulence,
    }
}

pub mod displacement {
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct DisplacementMapFilter {
        pub scale: f32,
        pub x_channel: ColorChannel,
        pub y_channel: ColorChannel,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum ColorChannel {
        Red,
        Green,
        Blue,
        Alpha,
    }
}

pub mod component_transfer {
    use smallvec::SmallVec;

    #[derive(Debug, Clone, PartialEq)]
    pub struct ComponentTransferFilter {
        pub red: TransferFunction,
        pub green: TransferFunction,
        pub blue: TransferFunction,
        pub alpha: TransferFunction,
    }

    impl ComponentTransferFilter {
        #[must_use]
        pub fn opacity(amount: f32) -> Self {
            let func = TransferFunction::Table(SmallVec::from([0.0, amount]));
            Self {
                red: TransferFunction::Identity,
                green: TransferFunction::Identity,
                blue: TransferFunction::Identity,
                alpha: func,
            }
        }

        #[must_use]
        pub fn invert(amount: f32) -> Self {
            let func = TransferFunction::Table(SmallVec::from([amount, 1.0 - amount]));
            Self {
                red: func.clone(),
                green: func.clone(),
                blue: func,
                alpha: TransferFunction::Identity,
            }
        }

        #[must_use]
        pub fn brightness(amount: f32) -> Self {
            let func = TransferFunction::Linear(LinearTransferFunction {
                slope: amount,
                intercept: 0.0,
            });
            Self {
                red: func.clone(),
                green: func.clone(),
                blue: func,
                alpha: TransferFunction::Identity,
            }
        }

        #[must_use]
        pub fn contrast(amount: f32) -> Self {
            let func = TransferFunction::Linear(LinearTransferFunction {
                slope: amount,
                intercept: -(0.5 * amount) + 0.5,
            });
            Self {
                red: func.clone(),
                green: func.clone(),
                blue: func,
                alpha: TransferFunction::Identity,
            }
        }
    }

    #[derive(Debug, Clone, PartialEq)]
    pub enum TransferFunction {
        Identity,
        Table(SmallVec<[f32; 2]>),
        Discrete(Vec<f32>),
        Linear(LinearTransferFunction),
        Gamma(GammaTransferFunction),
    }

    #[derive(Debug, Clone, PartialEq)]
    pub struct LinearTransferFunction {
        pub slope: f32,
        pub intercept: f32,
    }

    #[derive(Debug, Clone, PartialEq)]
    pub struct GammaTransferFunction {
        pub amplitude: f32,
        pub exponent: f32,
        pub offset: f32,
    }
}

pub mod lighting {
    #[derive(Debug, Clone, PartialEq)]
    pub struct DiffuseLightingFilter {
        pub surface_scale: f32,
        pub diffuse_constant: f32,
        pub kernel_unit_length: f32,
        pub light_source: LightSource,
    }

    #[derive(Debug, Clone, PartialEq)]
    pub struct SpecularLightingFilter {
        pub surface_scale: f32,
        pub specular_constant: f32,
        pub specular_exponent: f32,
        pub kernel_unit_length: f32,
        pub light_source: LightSource,
    }

    #[derive(Debug, Clone, PartialEq)]
    pub enum LightSource {
        Distant(DistantLightSource),
        Point(PointLightSource),
        Spot(SpotLightSource),
    }

    #[derive(Debug, Clone, PartialEq)]
    pub struct DistantLightSource {
        pub azimuth: f32,
        pub elevation: f32,
    }

    #[derive(Debug, Clone, PartialEq)]
    pub struct PointLightSource {
        pub horizontal: f32,
        pub vertical: f32,
        pub elevation: f32,
    }

    #[derive(Debug, Clone, PartialEq)]
    pub struct SpotLightSource {
        pub pos_x: f32,
        pub pos_y: f32,
        pub pos_z: f32,
        pub points_at_x: f32,
        pub points_at_y: f32,
        pub points_at_z: f32,
        pub specular_exponent: f32,
        pub limiting_cone_angle: Option<f32>,
    }
}

pub mod convolution {
    #[derive(Debug, Clone, PartialEq)]
    pub struct ConvolutionKernel {
        pub size: u32,
        pub values: Vec<f32>,
        pub divisor: f32,
        pub bias: f32,
        pub preserve_alpha: bool,
    }

    #[must_use]
    pub fn gaussian_3x3() -> ConvolutionKernel {
        ConvolutionKernel {
            size: 3,
            values: vec![1.0, 2.0, 1.0, 2.0, 4.0, 2.0, 1.0, 2.0, 1.0],
            divisor: 16.0,
            bias: 0.0,
            preserve_alpha: false,
        }
    }

    #[must_use]
    pub fn sharpen_3x3() -> ConvolutionKernel {
        ConvolutionKernel {
            size: 3,
            values: vec![0.0, -1.0, 0.0, -1.0, 5.0, -1.0, 0.0, -1.0, 0.0],
            divisor: 1.0,
            bias: 0.0,
            preserve_alpha: true,
        }
    }

    #[must_use]
    pub fn edge_detect_3x3() -> ConvolutionKernel {
        ConvolutionKernel {
            size: 3,
            values: vec![-1.0, -1.0, -1.0, -1.0, 8.0, -1.0, -1.0, -1.0, -1.0],
            divisor: 1.0,
            bias: 0.0,
            preserve_alpha: true,
        }
    }

    #[must_use]
    pub fn emboss_3x3() -> ConvolutionKernel {
        ConvolutionKernel {
            size: 3,
            values: vec![-2.0, -1.0, 0.0, -1.0, 1.0, 1.0, 0.0, 1.0, 2.0],
            divisor: 1.0,
            bias: 0.5,
            preserve_alpha: true,
        }
    }
}
