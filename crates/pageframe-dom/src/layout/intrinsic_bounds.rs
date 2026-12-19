use style::properties::ComputedValues;
use style::values::generics::NonNegative;
use style::values::generics::length::{GenericMaxSize, GenericSize};
use taffy::tree::{LayoutInput, LayoutOutput};
use taffy::{
    AvailableSpace, BlockContext, BoxSizing, CoreStyle as _, FloatInsets, MaybeResolve as _,
    NodeId, RequestedAxis, ResolveOrZero as _, RunMode, SizingMode,
};

use super::{
    LayoutPassState, add_float_contribution, float_contribution, resolve_calc_value,
    with_known_width,
};
use crate::dom_node_id;
use crate::node::Node;

type LengthPercentage = style::values::computed::LengthPercentage;

#[derive(Clone, Copy, Debug)]
pub(super) enum Keyword {
    MinContent,
    MaxContent,
    FitContent(Option<taffy::LengthPercentage>),
    Stretch,
}

impl Keyword {
    fn fit_content_limit(limit: &NonNegative<LengthPercentage>) -> Self {
        Self::FitContent(Some(stylo_taffy::convert::length_percentage(&limit.0)))
    }

    fn from_min(size: &GenericSize<NonNegative<LengthPercentage>>) -> Option<Self> {
        match size {
            GenericSize::MinContent => Some(Self::MinContent),
            GenericSize::MaxContent => Some(Self::MaxContent),
            GenericSize::FitContent => Some(Self::FitContent(None)),
            GenericSize::FitContentFunction(limit) => Some(Self::fit_content_limit(limit)),
            GenericSize::Stretch | GenericSize::WebkitFillAvailable => Some(Self::Stretch),
            GenericSize::LengthPercentage(_)
            | GenericSize::Auto
            | GenericSize::AnchorSizeFunction(_)
            | GenericSize::AnchorContainingCalcFunction(_) => None,
        }
    }

    fn from_max(size: &GenericMaxSize<NonNegative<LengthPercentage>>) -> Option<Self> {
        match size {
            GenericMaxSize::MinContent => Some(Self::MinContent),
            GenericMaxSize::MaxContent => Some(Self::MaxContent),
            GenericMaxSize::FitContent => Some(Self::FitContent(None)),
            GenericMaxSize::FitContentFunction(limit) => Some(Self::fit_content_limit(limit)),
            GenericMaxSize::Stretch | GenericMaxSize::WebkitFillAvailable => Some(Self::Stretch),
            GenericMaxSize::LengthPercentage(_)
            | GenericMaxSize::None
            | GenericMaxSize::AnchorSizeFunction(_)
            | GenericMaxSize::AnchorContainingCalcFunction(_) => None,
        }
    }

    fn is_content_based(self) -> bool {
        !matches!(self, Self::Stretch)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct AxisKeywords {
    pub(super) min: Option<Keyword>,
    pub(super) max: Option<Keyword>,
}

impl AxisKeywords {
    pub(super) fn is_empty(self) -> bool {
        self.min.is_none() && self.max.is_none()
    }

    fn needs_content(self) -> bool {
        self.min.is_some_and(Keyword::is_content_based)
            || self.max.is_some_and(Keyword::is_content_based)
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct IntrinsicKeywords {
    pub(super) width: AxisKeywords,
    pub(super) height: AxisKeywords,
}

#[derive(Clone, Copy, Debug, Default)]
struct Bounds {
    min: Option<f32>,
    max: Option<f32>,
}

impl Bounds {
    fn is_empty(self) -> bool {
        self.min.is_none() && self.max.is_none()
    }

    fn clamp(self, value: f32) -> f32 {
        let capped = self.max.map_or(value, |max| value.min(max));
        self.min.map_or(capped, |min| capped.max(min))
    }
}

fn with_known_height(inputs: LayoutInput, height: f32) -> LayoutInput {
    LayoutInput {
        known_dimensions: taffy::Size {
            height: Some(height),
            ..inputs.known_dimensions
        },
        ..inputs
    }
}

fn style_keywords(style: &ComputedValues) -> (AxisKeywords, AxisKeywords, bool) {
    let position = style.get_position();
    let width = AxisKeywords {
        min: Keyword::from_min(&position.min_width),
        max: Keyword::from_max(&position.max_width),
    };
    let height = AxisKeywords {
        min: Keyword::from_min(&position.min_height),
        max: Keyword::from_max(&position.max_height),
    };
    (width, height, style.writing_mode.is_vertical())
}

pub(crate) fn has_limit_keywords(style: &ComputedValues) -> bool {
    let (width, height, _) = style_keywords(style);
    !width.is_empty() || !height.is_empty()
}

fn changed(target: f32, assumed: f32) -> bool {
    !target.total_cmp(&assumed).is_eq()
}

impl LayoutPassState<'_> {
    pub(super) fn intrinsic_keywords(
        &self,
        node_id: NodeId,
        inputs: &LayoutInput,
    ) -> Option<IntrinsicKeywords> {
        if inputs.sizing_mode == SizingMode::ContentSize {
            return None;
        }
        self.keywords_in_layout_axes(&self.nodes[dom_node_id(node_id)])
    }

    #[cfg_attr(
        not(feature = "writing-mode"),
        expect(
            clippy::unused_self,
            reason = "Reads self.layout_wm when the writing-mode feature is enabled"
        )
    )]
    pub(super) fn keywords_in_layout_axes(&self, node: &Node) -> Option<IntrinsicKeywords> {
        let (width, height, is_vertical) =
            node.primary_styles().map(|style| style_keywords(&style))?;
        if width.is_empty() && height.is_empty() {
            return None;
        }
        #[cfg(feature = "writing-mode")]
        let frame_is_vertical = self.layout_wm.is_vertical();
        #[cfg(not(feature = "writing-mode"))]
        let frame_is_vertical = false;
        if is_vertical != frame_is_vertical {
            return None;
        }
        Some(if frame_is_vertical {
            IntrinsicKeywords {
                width: height,
                height: width,
            }
        } else {
            IntrinsicKeywords { width, height }
        })
    }

    pub(super) fn dispatch_with_intrinsic_bounds(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
        keywords: IntrinsicKeywords,
    ) -> LayoutOutput {
        let (inputs, extra) = self.bound_width(node_id, inputs, keywords.width);
        let inputs = self.bound_height(node_id, inputs, keywords.height);
        match (block_ctx, extra) {
            (Some(block_ctx), Some(extra)) => {
                let mut widened = block_ctx.sub_context(0.0, FloatInsets::new(0.0, -extra));
                let output = self.dispatch_child_layout(node_id, inputs, Some(&mut widened));
                let contribution = float_contribution(&widened);
                add_float_contribution(block_ctx, contribution);
                output
            }
            (block_ctx, _) => self.dispatch_child_layout(node_id, inputs, block_ctx),
        }
    }

    fn bound_width(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        keywords: AxisKeywords,
    ) -> (LayoutInput, Option<f32>) {
        if keywords.is_empty() {
            return (inputs, None);
        }
        let bounds = Bounds {
            min: keywords
                .min
                .and_then(|keyword| self.inline_keyword_size(node_id, &inputs, keyword)),
            max: keywords
                .max
                .and_then(|keyword| self.inline_keyword_size(node_id, &inputs, keyword)),
        };
        if bounds.is_empty() {
            return (inputs, None);
        }
        let assumed = match inputs.known_dimensions.width {
            Some(width) => width,
            None => self.measure_width(node_id, inputs),
        };
        let target = bounds.clamp(assumed);
        if !changed(target, assumed) {
            return (inputs, None);
        }
        (with_known_width(inputs, target), Some(target - assumed))
    }

    fn bound_height(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        keywords: AxisKeywords,
    ) -> LayoutInput {
        if keywords.is_empty() {
            return inputs;
        }
        let width = match inputs.known_dimensions.width {
            Some(width) => width,
            None => self.measure_width(node_id, inputs),
        };
        let sized = with_known_width(inputs, width);
        let content = keywords
            .needs_content()
            .then(|| self.measure_content_height(node_id, &sized));
        let stretch = inputs
            .available_space
            .height
            .into_option()
            .map(|space| space.max(0.0));
        let resolve = |keyword: Keyword| match keyword {
            Keyword::Stretch => stretch,
            Keyword::MinContent | Keyword::MaxContent | Keyword::FitContent(_) => content,
        };
        let bounds = Bounds {
            min: keywords.min.and_then(resolve),
            max: keywords.max.and_then(resolve),
        };
        if bounds.is_empty() {
            return inputs;
        }
        let assumed = match inputs.known_dimensions.height {
            Some(height) => height,
            None => self.measure_height(node_id, sized),
        };
        let target = bounds.clamp(assumed);
        if changed(target, assumed) {
            with_known_height(inputs, target)
        } else {
            inputs
        }
    }

    fn inline_keyword_size(
        &mut self,
        node_id: NodeId,
        inputs: &LayoutInput,
        keyword: Keyword,
    ) -> Option<f32> {
        let available = inputs.available_space.width.into_option();
        match keyword {
            Keyword::MinContent => {
                Some(self.measure_content_width(node_id, inputs, AvailableSpace::MinContent))
            }
            Keyword::MaxContent => {
                Some(self.measure_content_width(node_id, inputs, AvailableSpace::MaxContent))
            }
            Keyword::FitContent(limit) => {
                let min = self.measure_content_width(node_id, inputs, AvailableSpace::MinContent);
                let max = self.measure_content_width(node_id, inputs, AvailableSpace::MaxContent);
                let space = limit
                    .and_then(|limit| self.fit_content_limit(node_id, inputs, limit))
                    .or(available);
                Some(space.map_or(max, |space| max.min(space).max(min)))
            }
            Keyword::Stretch => available.map(|space| space.max(0.0)),
        }
    }

    fn fit_content_limit(
        &self,
        node_id: NodeId,
        inputs: &LayoutInput,
        limit: taffy::LengthPercentage,
    ) -> Option<f32> {
        let basis = inputs.parent_size.width;
        let limit = limit.maybe_resolve(basis, resolve_calc_value)?;
        let node = &self.nodes[dom_node_id(node_id)];
        let style = self.child_layout_style(node);
        if style.box_sizing() == BoxSizing::BorderBox {
            return Some(limit);
        }
        let padding = style.padding().resolve_or_zero(basis, resolve_calc_value);
        let border = style.border().resolve_or_zero(basis, resolve_calc_value);
        Some(limit + padding.horizontal_axis_sum() + border.horizontal_axis_sum())
    }

    fn measure_width(&mut self, node_id: NodeId, inputs: LayoutInput) -> f32 {
        let measure = LayoutInput {
            run_mode: RunMode::ComputeSize,
            axis: RequestedAxis::Horizontal,
            ..inputs
        };
        self.guard_size_probe(node_id, RunMode::ComputeSize, |state| {
            state.dispatch_child_layout(node_id, measure, None)
        })
        .size
        .width
    }

    fn measure_height(&mut self, node_id: NodeId, inputs: LayoutInput) -> f32 {
        let measure = LayoutInput {
            run_mode: RunMode::ComputeSize,
            axis: RequestedAxis::Vertical,
            ..inputs
        };
        self.guard_size_probe(node_id, RunMode::ComputeSize, |state| {
            state.dispatch_child_layout(node_id, measure, None)
        })
        .size
        .height
    }

    fn measure_content_width(
        &mut self,
        node_id: NodeId,
        inputs: &LayoutInput,
        available: AvailableSpace,
    ) -> f32 {
        let measure = LayoutInput {
            run_mode: RunMode::ComputeSize,
            sizing_mode: SizingMode::ContentSize,
            axis: RequestedAxis::Horizontal,
            known_dimensions: taffy::Size::NONE,
            available_space: taffy::Size {
                width: available,
                height: AvailableSpace::MaxContent,
            },
            vertical_margins_are_collapsible: taffy::Line::FALSE,
            ..*inputs
        };
        self.compute_child_layout_in_current_wm(node_id, measure, None)
            .size
            .width
    }

    fn measure_content_height(&mut self, node_id: NodeId, inputs: &LayoutInput) -> f32 {
        let measure = LayoutInput {
            run_mode: RunMode::ComputeSize,
            sizing_mode: SizingMode::ContentSize,
            axis: RequestedAxis::Vertical,
            known_dimensions: taffy::Size {
                width: inputs.known_dimensions.width,
                height: None,
            },
            vertical_margins_are_collapsible: taffy::Line::FALSE,
            ..*inputs
        };
        self.compute_child_layout_in_current_wm(node_id, measure, None)
            .size
            .height
    }
}
