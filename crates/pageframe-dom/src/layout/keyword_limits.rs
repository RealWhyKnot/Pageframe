use std::collections::HashMap;
use std::ops::Deref;

use style::properties::ComputedValues;
use style::values::computed::{GridAutoFlow, GridTemplateAreas, GridTemplateComponent};
use stylo_taffy::{StyleFlags, TaffyStyloStyle};
use taffy::tree::{LayoutInput, LayoutOutput};
use taffy::{
    AvailableSpace, BoxSizing, CoreStyle as _, Line, MaybeResolve as _, NodeId, OofCandidate,
    RequestedAxis, ResolveOrZero as _, RunMode, Size, SizingMode, compute_oof_layout,
};

use super::intrinsic_bounds::{AxisKeywords, IntrinsicKeywords, Keyword};
use super::{LayoutPassState, resolve_calc_value};
use crate::{dom_node_id, taffy_node_id};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Content {
    MinWidth,
    MaxWidth,
    HeightAt(u32),
}

#[derive(Clone, Copy, Debug)]
struct Limits {
    min: Size<Option<f32>>,
    max: Size<Option<f32>>,
}

impl Limits {
    const NONE: Self = Self {
        min: Size::NONE,
        max: Size::NONE,
    };

    fn is_empty(self) -> bool {
        self.min == Size::NONE && self.max == Size::NONE
    }
}

#[derive(Debug, Default)]
pub(crate) struct KeywordLimits {
    limits: HashMap<crate::NodeId, Limits>,
    measured: HashMap<(crate::NodeId, Content), f32>,
}

impl KeywordLimits {
    #[inline]
    fn apply<T: Deref<Target = ComputedValues>>(
        &self,
        node: crate::NodeId,
        style: &mut TaffyStyloStyle<T>,
    ) {
        if self.limits.is_empty() {
            return;
        }
        if let Some(limits) = self.limits.get(&node) {
            style.min_limit = limits.min;
            style.max_limit = limits.max;
        }
    }

    fn set(&mut self, node: crate::NodeId, limits: Limits) {
        if limits.is_empty() {
            self.limits.remove(&node);
        } else {
            self.limits.insert(node, limits);
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct InlineSpace {
    fit_min: Option<f32>,
    fit_max: Option<f32>,
    stretch: Option<f32>,
}

impl InlineSpace {
    const UNKNOWN: Self = Self {
        fit_min: Some(0.0),
        fit_max: None,
        stretch: None,
    };
    const MIN_CONTENT: Self = Self {
        fit_min: Some(0.0),
        fit_max: Some(0.0),
        stretch: None,
    };

    fn definite(space: f32) -> Self {
        let space = Some(space.max(0.0));
        Self {
            fit_min: space,
            fit_max: space,
            stretch: space,
        }
    }

    fn less(self, margin: f32) -> Self {
        let shrink = |space: Option<f32>| space.map(|space| (space - margin).max(0.0));
        Self {
            fit_min: shrink(self.fit_min),
            fit_max: shrink(self.fit_max),
            stretch: shrink(self.stretch),
        }
    }
}

fn follows_content(keyword: Keyword) -> bool {
    matches!(
        keyword,
        Keyword::MinContent | Keyword::MaxContent | Keyword::FitContent(None)
    )
}

impl LayoutPassState<'_> {
    #[inline]
    pub(super) fn limit_child_style<T: Deref<Target = ComputedValues>>(
        &self,
        node: crate::NodeId,
        style: &mut TaffyStyloStyle<T>,
    ) {
        self.keyword_limits.apply(node, style);
    }

    #[inline]
    pub(super) fn limit_own_style<T: Deref<Target = ComputedValues>>(
        &self,
        node: crate::NodeId,
        style: &mut TaffyStyloStyle<T>,
    ) {
        style.flags.set(
            StyleFlags::IGNORE_SIZE_LIMITS,
            self.size_limits_free == Some(node),
        );
        self.keyword_limits.apply(node, style);
    }

    fn may_limit_items(&self, inputs: &LayoutInput) -> bool {
        self.nodes.has_seen_limit_keywords() && inputs.run_mode != RunMode::PerformHiddenLayout
    }

    pub(super) fn limit_flex_item_widths(&mut self, node_id: NodeId, inputs: &LayoutInput) -> bool {
        self.may_limit_items(inputs) && {
            let space = self.inner_inline_space(node_id, inputs);
            self.limit_children(node_id, space)
        }
    }

    pub(super) fn limit_flex_item_heights(&mut self, node_id: NodeId, inputs: &LayoutInput) {
        self.limit_item_heights(node_id, inputs, |state, node_id, inputs| {
            state.run_flex(node_id, inputs)
        });
    }

    pub(super) fn limit_grid_items(&mut self, node_id: NodeId, inputs: &LayoutInput) {
        if !self.may_limit_items(inputs) {
            return;
        }
        let space = if self.has_one_column(node_id) {
            self.inner_inline_space(node_id, inputs)
        } else {
            InlineSpace::UNKNOWN
        };
        if self.limit_children(node_id, space) {
            self.limit_item_heights(node_id, inputs, |state, node_id, inputs| {
                state.lay_out_grid(node_id, inputs)
            });
        }
    }

    fn limit_item_heights(
        &mut self,
        node_id: NodeId,
        inputs: &LayoutInput,
        lay_out: impl FnOnce(&mut Self, NodeId, LayoutInput) -> LayoutOutput,
    ) {
        if inputs.run_mode == RunMode::ComputeSize && inputs.axis == RequestedAxis::Horizontal {
            return;
        }
        let laid_out = LayoutInput {
            run_mode: RunMode::PerformLayout,
            axis: RequestedAxis::Both,
            ..*inputs
        };
        lay_out(self, node_id, laid_out);
        if inputs.run_mode == RunMode::ComputeSize {
            self.release_final_layouts(dom_node_id(node_id));
        }
        let parent = dom_node_id(node_id);
        let mut index = 0;
        while let Some(child) = self.child_at(parent, index) {
            index += 1;
            if !self.nodes[child].is_out_of_flow() {
                self.limit_height_by_keywords(child);
            }
        }
    }

    pub(super) fn limit_positioned_boxes(&mut self, node_id: NodeId, output: &LayoutOutput) {
        let Some(area) = output.oof_positioning_area else {
            return;
        };
        let candidates = output.oof_candidates.as_slice();
        if !self.limit_boxes_positioned_in(candidates, area.size.width) {
            return;
        }
        let mut laid_out = output.clone();
        compute_oof_layout(self, node_id, &mut laid_out);
        let containing_block = dom_node_id(node_id);
        for candidate in candidates {
            let child = dom_node_id(candidate.node);
            if self.nodes[child].oof_containing_block() == Some(containing_block) {
                self.limit_height_by_keywords(child);
            }
        }
    }

    pub(super) fn limit_boxes_positioned_in(
        &mut self,
        candidates: &[OofCandidate],
        width: f32,
    ) -> bool {
        let mut any_height = false;
        if !self.nodes.has_seen_limit_keywords() {
            return any_height;
        }
        for candidate in candidates {
            let child = dom_node_id(candidate.node);
            let Some(keywords) = self.item_keywords(child) else {
                continue;
            };
            let inset = self.child_layout_style(&self.nodes[child]).inset();
            let start = inset.left.maybe_resolve(width, resolve_calc_value);
            let end = inset.right.maybe_resolve(width, resolve_calc_value);
            let space = width - start.unwrap_or(0.0) - end.unwrap_or(0.0);
            self.limit_width_by_keywords(child, keywords.width, InlineSpace::definite(space));
            any_height |= !keywords.height.is_empty();
        }
        any_height
    }

    pub(super) fn child_at(&self, parent: crate::NodeId, index: usize) -> Option<crate::NodeId> {
        self.nodes[parent]
            .layout_children()
            .and_then(|children| children.get(index))
            .copied()
    }

    fn limit_children(&mut self, node_id: NodeId, space: InlineSpace) -> bool {
        let parent = dom_node_id(node_id);
        let mut any_height = false;
        let mut index = 0;
        while let Some(child) = self.child_at(parent, index) {
            index += 1;
            if let Some(keywords) = self.item_keywords(child)
                && !self.nodes[child].is_out_of_flow()
            {
                self.limit_width_by_keywords(child, keywords.width, space);
                any_height |= !keywords.height.is_empty();
            }
        }
        any_height
    }

    fn item_keywords(&self, child: crate::NodeId) -> Option<IntrinsicKeywords> {
        let node = &self.nodes[child];
        if !node.has_limit_keywords() {
            return None;
        }
        let mut keywords = self.keywords_in_layout_axes(node)?;
        if self.nodes.has_seen_subgrids() {
            let shared = node.subgrid_axes();
            if shared.columns {
                keywords.width = AxisKeywords::default();
            }
            if shared.rows {
                keywords.height = AxisKeywords::default();
            }
        }
        Some(keywords)
    }

    fn has_one_column(&self, node_id: NodeId) -> bool {
        self.nodes[dom_node_id(node_id)]
            .primary_styles()
            .is_some_and(|style| {
                let position = style.get_position();
                !style.writing_mode.is_vertical()
                    && matches!(position.grid_template_columns, GridTemplateComponent::None)
                    && matches!(position.grid_template_areas, GridTemplateAreas::None)
                    && !position.grid_auto_flow.contains(GridAutoFlow::COLUMN)
            })
    }

    fn inner_inline_space(&self, node_id: NodeId, inputs: &LayoutInput) -> InlineSpace {
        match (inputs.known_dimensions.width, inputs.available_space.width) {
            (Some(outer), _) => {
                let style = self.nodes[dom_node_id(node_id)].layout_style();
                let basis = inputs.parent_size.width;
                let inset = style.padding().resolve_or_zero(basis, resolve_calc_value)
                    + style.border().resolve_or_zero(basis, resolve_calc_value);
                InlineSpace::definite(outer - inset.horizontal_axis_sum())
            }
            (None, AvailableSpace::MinContent) => InlineSpace::MIN_CONTENT,
            (None, _) => InlineSpace::UNKNOWN,
        }
    }

    fn box_insets(&self, child: crate::NodeId) -> (Size<f32>, Size<f32>) {
        let style = self.child_layout_style(&self.nodes[child]);
        let margin = style.margin().resolve_or_zero(None, resolve_calc_value);
        let inset = if style.box_sizing() == BoxSizing::ContentBox {
            let inset = style.padding().resolve_or_zero(None, resolve_calc_value)
                + style.border().resolve_or_zero(None, resolve_calc_value);
            inset.sum_axes()
        } else {
            Size::ZERO
        };
        (margin.sum_axes(), inset)
    }

    fn limit_width_by_keywords(
        &mut self,
        child: crate::NodeId,
        keywords: AxisKeywords,
        space: InlineSpace,
    ) {
        let (margin, inset) = self.box_insets(child);
        let space = space.less(margin.width);
        let min = keywords
            .min
            .and_then(|keyword| self.keyword_width(child, keyword, space.fit_min, space.stretch));
        let max = keywords
            .max
            .and_then(|keyword| self.keyword_width(child, keyword, space.fit_max, space.stretch));
        let in_style_box = |width: f32| (width - inset.width).max(0.0);
        let mut limits = Limits::NONE;
        limits.min.width = min.map(in_style_box);
        limits.max.width = max.map(in_style_box);
        self.keyword_limits.set(child, limits);
    }

    fn limit_height_by_keywords(&mut self, child: crate::NodeId) {
        let Some(keywords) = self.item_keywords(child).map(|keywords| keywords.height) else {
            return;
        };
        let follows = |keyword: Option<Keyword>| keyword.is_some_and(follows_content);
        if !follows(keywords.min) && !follows(keywords.max) {
            return;
        }
        let Some(width) = self.nodes[child]
            .try_layout_data_mut()
            .map(|data| data.unrounded_layout.size.width)
        else {
            return;
        };
        let (_, inset) = self.box_insets(child);
        let height =
            (self.content_size(child, Content::HeightAt(width.to_bits())) - inset.height).max(0.0);
        let mut limits = self
            .keyword_limits
            .limits
            .get(&child)
            .copied()
            .unwrap_or(Limits::NONE);
        limits.min.height = follows(keywords.min).then_some(height);
        limits.max.height = follows(keywords.max).then_some(height);
        self.keyword_limits.set(child, limits);
    }

    fn keyword_width(
        &mut self,
        child: crate::NodeId,
        keyword: Keyword,
        fit: Option<f32>,
        stretch: Option<f32>,
    ) -> Option<f32> {
        match keyword {
            Keyword::MinContent => Some(self.content_size(child, Content::MinWidth)),
            Keyword::MaxContent => Some(self.content_size(child, Content::MaxWidth)),
            Keyword::FitContent(None) => {
                let max = self.content_size(child, Content::MaxWidth);
                Some(match fit {
                    Some(space) if space < max => {
                        space.max(self.content_size(child, Content::MinWidth))
                    }
                    _ => max,
                })
            }
            Keyword::FitContent(Some(_)) => None,
            Keyword::Stretch => stretch,
        }
    }

    fn content_size(&mut self, child: crate::NodeId, content: Content) -> f32 {
        if let Some(&size) = self.keyword_limits.measured.get(&(child, content)) {
            return size;
        }
        let (width, space, axis) = match content {
            Content::MinWidth => (None, AvailableSpace::MinContent, RequestedAxis::Horizontal),
            Content::MaxWidth => (None, AvailableSpace::MaxContent, RequestedAxis::Horizontal),
            Content::HeightAt(bits) => {
                let width = f32::from_bits(bits);
                let space = AvailableSpace::Definite(width);
                (Some(width), space, RequestedAxis::Vertical)
            }
        };
        let measure = LayoutInput {
            known_dimensions: Size {
                width,
                height: None,
            },
            known_dimensions_are_definite: Size {
                width: true,
                height: true,
            },
            parent_size: Size::NONE,
            available_space: Size {
                width: space,
                height: AvailableSpace::MaxContent,
            },
            sizing_mode: SizingMode::ContentSize,
            axis,
            run_mode: RunMode::ComputeSize,
            vertical_margins_are_collapsible: Line::FALSE,
        };
        let previous = self.size_limits_free.replace(child);
        let output = self.compute_child_layout_internal(taffy_node_id(child), measure, None);
        self.size_limits_free = previous;
        let size = match axis {
            RequestedAxis::Horizontal => output.size.width,
            RequestedAxis::Vertical | RequestedAxis::Both => output.size.height,
        };
        self.keyword_limits.measured.insert((child, content), size);
        size
    }
}
