#[cfg(feature = "floats")]
mod balance;
mod container;
mod containing_block;
#[cfg(feature = "floats")]
mod lines;
mod measure;
mod placement;

use pageframe_traits::node_id::NodeId;
use parley::{AlignmentOptions, BreakReason, IndentOptions};
use style::values::{computed::CSSPixelLength, generics::text::GenericTextIndent};
use taffy::{
    AvailableSpace, BlockContainerStyle, BlockContext, CollapsibleMarginSet, CoreStyle as _,
    LayoutInput, LayoutOutput, MaybeMath as _, OofCandidates, OofPositioningArea, Point,
    RequestedAxis, RunMode, Size, SizingMode,
};
#[cfg(feature = "floats")]
use taffy::{FloatInsets, prelude::TaffyMaxContent};

use crate::layout::LayoutPassState;
use crate::node::{ListItemLayoutPosition, TextLayout};
use crate::stylo_to_parley;
use stylo_taffy::CopyStyleGetters;

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "Layout coordinates and marker constants are f32 while source values are f64"
)]
fn f64_to_f32(value: f64) -> f32 {
    value as f32
}

struct InlineHeightMetrics {
    height: f32,
    line_count: usize,
    trailing_empty_line: Option<usize>,
}

struct InlineWidthInput<'a> {
    inputs: &'a LayoutInput,
    container_style: &'a container::ContainerStyle,
    available_space: Size<AvailableSpace>,
    child_inputs: LayoutInput,
    pbw: f32,
    scale: f32,
}

struct InlineLineLayoutInput<'a> {
    node_id: NodeId,
    inputs: &'a LayoutInput,
    child_inputs: LayoutInput,
    container_style: &'a container::ContainerStyle,
    width: f32,
    pbw: f32,
    scale: f32,
}

struct InlineFinalizeInput<'a> {
    node_id: NodeId,
    inputs: &'a LayoutInput,
    child_inputs: LayoutInput,
    container_style: &'a container::ContainerStyle,
    width: f32,
    height_metrics: InlineHeightMetrics,
    has_inline_content: bool,
    scale: f32,
}

impl LayoutPassState<'_> {
    fn compute_inline_layout_inner(
        &mut self,
        node_id: NodeId,
        inputs: taffy::tree::LayoutInput,
        block_ctx: &mut BlockContext<'_>,
    ) -> taffy::LayoutOutput {
        let scale = self.viewport.scale();
        let mut inline_layout = self.nodes[node_id]
            .data
            .downcast_element_mut()
            .expect("inline root node must be an element")
            .take_inline_layout()
            .expect("inline root node must have inline layout data");

        let container_style = self.container_style(node_id, inputs);
        if !container_style.has_styles_preventing_being_collapsed_through
            && !inline_layout.has_text()
            && inline_layout.layout.inline_boxes().len() == 0
        {
            return self.finish_empty_inline_layout(node_id, inline_layout, &container_style);
        }

        let available_space = resolve_inline_available_space(&inputs, &container_style);
        self.rebuild_percent_edge_inline_layout(
            node_id,
            &mut inline_layout,
            available_space,
            scale,
        );

        let child_inputs = self.inline_child_inputs(node_id, inputs, available_space);
        self.measure_inline_boxes(&mut inline_layout, child_inputs, inputs.parent_size);
        let (text_indent, indent_options) =
            self.configure_initial_inline_indent(node_id, &mut inline_layout, scale);

        let pbw = container_style
            .content_box_inset
            .horizontal_components()
            .sum()
            * scale;
        let width = self.compute_inline_width(
            &mut inline_layout,
            &InlineWidthInput {
                inputs: &inputs,
                container_style: &container_style,
                available_space,
                child_inputs,
                pbw,
                scale,
            },
        );

        if inputs.run_mode == taffy::RunMode::ComputeSize
            && inputs.axis == RequestedAxis::Horizontal
        {
            return self.finish_horizontal_inline_size(
                node_id,
                inline_layout,
                &inputs,
                &container_style,
                width,
                scale,
            );
        }

        let resolved_text_indent = text_indent
            .length
            .resolve(CSSPixelLength::new((width / scale).max(0.0)))
            .px();
        inline_layout
            .layout
            .set_text_indent(resolved_text_indent * scale, indent_options);

        let (oof_candidates, height_metrics, has_inline_content) = self.layout_inline_lines(
            &mut inline_layout,
            block_ctx,
            &InlineLineLayoutInput {
                node_id,
                inputs: &inputs,
                child_inputs,
                container_style: &container_style,
                width,
                pbw,
                scale,
            },
        );

        self.finalize_inline_layout(
            inline_layout,
            oof_candidates,
            &InlineFinalizeInput {
                node_id,
                inputs: &inputs,
                child_inputs,
                container_style: &container_style,
                width,
                height_metrics,
                has_inline_content,
                scale,
            },
        )
    }

    fn finish_empty_inline_layout(
        &mut self,
        node_id: NodeId,
        inline_layout: Box<TextLayout>,
        container_style: &container::ContainerStyle,
    ) -> LayoutOutput {
        self.nodes[node_id]
            .data
            .downcast_element_mut()
            .expect("inline root node must be an element")
            .inline_layout_data = Some(inline_layout);
        LayoutOutput::from_outer_size(
            container_style
                .node_size
                .or(container_style.node_min_size)
                .unwrap_or(Size::ZERO)
                .maybe_max(container_style.container_pb.sum_axes().map(Some)),
        )
    }

    fn configure_initial_inline_indent(
        &self,
        node_id: NodeId,
        inline_layout: &mut TextLayout,
        scale: f32,
    ) -> (
        GenericTextIndent<style::values::computed::LengthPercentage>,
        IndentOptions,
    ) {
        let text_indent = self.nodes[node_id]
            .primary_styles()
            .map_or_else(GenericTextIndent::zero, |style| {
                style.slow_clone_text_indent()
            });
        let indent_options = IndentOptions {
            each_line: text_indent.each_line,
            hanging: text_indent.hanging,
        };
        inline_layout
            .layout
            .set_empty_boxes_open_lines(!self.in_quirks_mode);
        inline_layout
            .layout
            .set_strut_needs_text(self.in_quirks_mode);
        inline_layout.layout.set_text_indent(
            text_indent.length.resolve(CSSPixelLength::new(0.0)).px() * scale,
            indent_options,
        );
        (text_indent, indent_options)
    }

    fn layout_inline_lines(
        &mut self,
        inline_layout: &mut TextLayout,
        block_ctx: &mut BlockContext<'_>,
        params: &InlineLineLayoutInput<'_>,
    ) -> (OofCandidates, InlineHeightMetrics, bool) {
        let &InlineLineLayoutInput {
            node_id,
            inputs,
            child_inputs,
            container_style,
            width,
            pbw,
            scale,
        } = params;

        #[cfg(not(feature = "floats"))]
        let _ = (block_ctx, child_inputs, container_style);

        #[cfg(feature = "floats")]
        let is_bfc_root = block_ctx.is_bfc_root();
        #[cfg(feature = "floats")]
        if is_bfc_root {
            block_ctx.set_width((width + pbw) / scale);
        }
        #[cfg(feature = "floats")]
        let mut sub_block_ctx = block_ctx.sub_context(
            container_style.container_pb.top,
            FloatInsets::new(
                container_style.content_box_inset.left,
                container_style.content_box_inset.right,
            ),
        );

        let max_advance = compute_max_advance(inline_layout, width, pbw);
        self.borrow_annotation_space(
            node_id,
            inline_layout,
            max_advance,
            inputs.parent_size.width,
        );

        #[cfg(not(feature = "floats"))]
        inline_layout.layout.break_all_lines(Some(max_advance));

        #[cfg(feature = "floats")]
        let mut oof_candidates = OofCandidates::new();
        #[cfg(not(feature = "floats"))]
        let oof_candidates = OofCandidates::new();
        let (alignment, last_line_alignment) = self.nodes[node_id].primary_styles().map_or(
            (parley::layout::Alignment::Start, None),
            |style| {
                (
                    stylo_to_parley::text_align(style.clone_text_align()),
                    stylo_to_parley::text_align_last(style.clone_text_align_last()),
                )
            },
        );

        #[cfg(feature = "floats")]
        let (line_bottoms, line_count_so_far, float_height_contribution) = {
            let float_child_inputs = taffy::tree::LayoutInput {
                available_space: Size::MAX_CONTENT,
                ..child_inputs
            };
            let (line_bottoms, line_count_so_far) = self.break_inline_lines(
                inline_layout,
                &mut sub_block_ctx,
                &mut oof_candidates,
                &lines::LineLayoutOptions {
                    node_id,
                    parent_size: inputs.parent_size,
                    float_child_inputs,
                    container_pb: container_style.container_pb,
                    max_advance,
                    slack: max_advance - width,
                    alignment,
                },
            );
            let float_height_contribution = sub_block_ctx.floated_content_height_contribution();
            block_ctx.add_child_floated_content_height_contribution(
                container_style.container_pb.top + float_height_contribution,
            );
            (line_bottoms, line_count_so_far, float_height_contribution)
        };

        inline_layout.layout.align(
            alignment,
            AlignmentOptions {
                align_when_overflowing: false,
                last_line_alignment,
            },
        );

        let has_inline_content =
            inline_layout.has_text() || inline_layout.layout.inline_boxes().len() > 0;
        #[cfg(feature = "floats")]
        let height_metrics = self.compute_inline_height(
            node_id,
            inline_layout,
            has_inline_content,
            scale,
            Some((
                line_bottoms,
                line_count_so_far,
                is_bfc_root,
                float_height_contribution,
            )),
        );
        #[cfg(not(feature = "floats"))]
        let height_metrics =
            self.compute_inline_height(node_id, inline_layout, has_inline_content, scale);

        (oof_candidates, height_metrics, has_inline_content)
    }

    fn rebuild_percent_edge_inline_layout(
        &mut self,
        node_id: NodeId,
        inline_layout: &mut TextLayout,
        available_space: Size<AvailableSpace>,
        scale: f32,
    ) {
        let edge_basis = available_space.width.into_option().unwrap_or(0.0);
        if inline_layout.has_percent_edges
            && (edge_basis - inline_layout.percent_basis).abs() > f32::EPSILON
        {
            let document: &mut crate::BaseDocument = self;
            let font_ctx = std::sync::Arc::clone(&document.font_ctx);
            let mut font_ctx = font_ctx
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            inline_layout.percent_basis = edge_basis;
            inline_layout.content_widths = None;
            super::build_inline_layout_into(
                &document.nodes,
                &mut document.layout_ctx,
                &mut font_ctx,
                inline_layout,
                scale,
                node_id,
            );
        }
    }

    fn inline_child_inputs(
        &self,
        node_id: NodeId,
        inputs: LayoutInput,
        available_space: Size<AvailableSpace>,
    ) -> LayoutInput {
        LayoutInput {
            known_dimensions: Size::NONE,
            available_space,
            sizing_mode: SizingMode::InherentSize,
            parent_size: Size {
                width: available_space.width.into_option(),
                height: if self.nodes[node_id].is_anonymous() {
                    inputs.parent_size.height
                } else {
                    available_space.height.into_option()
                },
            },
            vertical_margins_are_collapsible: taffy::Line::FALSE,
            ..inputs
        }
    }

    #[cfg_attr(
        not(feature = "floats"),
        expect(
            clippy::unused_self,
            reason = "self is used for intrinsic float width when the floats feature is enabled"
        )
    )]
    fn compute_inline_width(
        &mut self,
        inline_layout: &mut TextLayout,
        params: &InlineWidthInput<'_>,
    ) -> f32 {
        let scale = params.scale;
        let pbw = params.pbw;
        params.inputs.known_dimensions.width.map_or_else(
            || {
                let content_sizes = inline_layout.layout.calculate_content_widths();
                let min_content_width = content_sizes.min;
                let max_content_width = content_sizes.max;

                #[cfg(feature = "floats")]
                let float_width = self.intrinsic_float_width(
                    inline_layout,
                    params.child_inputs,
                    params.inputs.parent_size,
                );
                #[cfg(not(feature = "floats"))]
                let float_width = {
                    let _ = params.child_inputs;
                    0.0
                };

                let computed_width = match params.available_space.width {
                    AvailableSpace::MinContent => min_content_width.max(float_width),
                    AvailableSpace::MaxContent => max_content_width + float_width,
                    AvailableSpace::Definite(limit) => (limit * scale)
                        .min(max_content_width + float_width)
                        .max(min_content_width),
                };

                let style_width = params
                    .container_style
                    .node_size
                    .width
                    .map(|val| val * scale);
                let min_width = params
                    .container_style
                    .node_min_size
                    .width
                    .map(|val| val * scale);
                let max_width = params
                    .container_style
                    .node_max_size
                    .width
                    .map(|val| val * scale);

                style_width
                    .unwrap_or(computed_width + pbw)
                    .max(computed_width)
                    .maybe_clamp(min_width, max_width)
                    - pbw
            },
            |val| (val * scale) - pbw,
        )
    }

    fn finish_horizontal_inline_size(
        &mut self,
        node_id: NodeId,
        inline_layout: Box<TextLayout>,
        inputs: &LayoutInput,
        container_style: &container::ContainerStyle,
        width: f32,
        scale: f32,
    ) -> LayoutOutput {
        self.nodes[node_id]
            .data
            .downcast_element_mut()
            .expect("inline root node must be an element")
            .inline_layout_data = Some(inline_layout);

        let measured_size = inputs.known_dimensions.unwrap_or(taffy::Size {
            width: width / scale,
            height: 0.0,
        });

        let clamped_size = inputs
            .known_dimensions
            .or(container_style.node_size)
            .unwrap_or(measured_size + container_style.content_box_inset.sum_axes())
            .maybe_clamp(container_style.node_min_size, container_style.node_max_size)
            .maybe_max(container_style.container_pb.sum_axes().map(Some));

        LayoutOutput::from_outer_size(clamped_size)
    }

    fn compute_inline_height(
        &self,
        node_id: NodeId,
        inline_layout: &TextLayout,
        has_inline_content: bool,
        scale: f32,
        #[cfg(feature = "floats")] float_metrics: Option<([f64; 2], usize, bool, f32)>,
    ) -> InlineHeightMetrics {
        let mut height = if has_inline_content {
            inline_layout.layout.height()
        } else {
            0.0
        };
        if let Some(line) = inline_layout.layout.get(0)
            && let Some(item) = self.nodes[node_id]
                .element_data()
                .and_then(|element| element.list_item_data.as_deref())
                .filter(|item| item.marker.is_disclosure())
        {
            let metrics = line.metrics();
            if line.is_empty() {
                height = height.max(metrics.line_height);
            }
            if matches!(item.position, ListItemLayoutPosition::Inside)
                && let Some(style) = self.nodes[node_id].primary_styles()
                && style.writing_mode.is_vertical_lr()
                && !style.writing_mode.is_sideways()
                && !line
                    .items()
                    .any(|item| matches!(item, parley::PositionedLayoutItem::GlyphRun(_)))
            {
                let font_size = style.get_font().font_size.used_size().px();
                let marker_size = font_size * scale * f64_to_f32(crate::DISCLOSURE_MARKER_SIZE_EM);
                height = height.max(metrics.baseline + marker_size.ceil());
            }
        }

        let line_count = inline_layout.layout.len();
        let mut trailing_empty_line = None;
        if line_count >= 2
            && let (Some(prev_line), Some(last_line)) = (
                inline_layout.layout.get(line_count - 2),
                inline_layout.layout.get(line_count - 1),
            )
            && prev_line.break_reason() == BreakReason::Explicit
            && last_line.text_range().is_empty()
            && last_line.items().next().is_none()
        {
            height -= last_line.metrics().line_height;
            trailing_empty_line = Some(line_count - 1);
        }

        #[cfg(feature = "floats")]
        if let Some((line_bottoms, line_count_so_far, is_bfc_root, float_height_contribution)) =
            float_metrics
        {
            let counted_lines = match inline_layout.layout.get(line_count.wrapping_sub(1)) {
                Some(last_line) if last_line.is_empty() => line_count - 1,
                _ => trailing_empty_line.unwrap_or(line_count),
            };
            if has_inline_content
                && let Some(bottom) = counted_lines
                    .checked_sub(1)
                    .filter(|&last| last < line_count_so_far && last + 2 >= line_count_so_far)
                    .map(|last| line_bottoms[last % 2])
            {
                height = height.max(f64_to_f32(bottom));
            }
            if is_bfc_root {
                height = height.max(float_height_contribution * scale);
            }
        }

        if let Some(max_lines) = self.nodes[node_id]
            .primary_styles()
            .and_then(|style| crate::util::clamped_line_count(&style, &inline_layout.layout))
            && let Some(last_line) = inline_layout.layout.get(max_lines - 1)
        {
            height = height.min(last_line.metrics().block_max_coord);
        }

        InlineHeightMetrics {
            height,
            line_count,
            trailing_empty_line,
        }
    }

    fn finalize_inline_layout(
        &mut self,
        mut inline_layout: Box<TextLayout>,
        mut oof_candidates: OofCandidates,
        ctx: &InlineFinalizeInput<'_>,
    ) -> LayoutOutput {
        let measured_size = taffy::Size {
            width: ctx.width / ctx.scale,
            height: ctx.height_metrics.height / ctx.scale,
        };
        let content_width = ctx.width.max(inline_layout.layout.width()) / ctx.scale;
        let final_size = compute_final_inline_size(ctx.inputs, ctx.container_style, measured_size);

        let container_direction = self.nodes[ctx.node_id].layout_style().direction();
        let align_content =
            BlockContainerStyle::align_content(&self.nodes[ctx.node_id].layout_style());
        let block_offset = if align_content.keyword() == taffy::AlignContentKeyword::Normal {
            0.0
        } else {
            let free_space = final_size.height
                - ctx.container_style.content_box_inset.vertical_axis_sum()
                - measured_size.height;
            taffy::compute_block_align_content_offset(align_content, free_space)
        };
        inline_layout.block_offset = block_offset;
        let line_box_top = ctx.container_style.container_pb.top + block_offset;
        self.position_inline_boxes(
            &mut inline_layout,
            &mut oof_candidates,
            &placement::BoxPlacement {
                node_id: ctx.node_id,
                child_inputs: ctx.child_inputs,
                final_size,
                container_pb: ctx.container_style.container_pb,
                content_box_inset: ctx.container_style.content_box_inset,
            },
        );
        let (first_baseline, last_baseline, last_line_index) = compute_inline_baselines(
            &inline_layout,
            &ctx.height_metrics,
            ctx.has_inline_content && !ctx.container_style.suppresses_baseline,
            ctx.scale,
            line_box_top,
        );

        if ctx.inputs.run_mode == RunMode::PerformLayout {
            inline_layout.last_baseline = last_baseline;
            self.record_block_end_annotation_space(
                ctx.node_id,
                &inline_layout,
                last_line_index,
                line_box_top + measured_size.height,
                final_size.height,
            );
        }

        self.nodes[ctx.node_id]
            .data
            .downcast_element_mut()
            .expect("inline root node must be an element")
            .inline_layout_data = Some(inline_layout);

        let span_overflow = self.commit_inline_span_boxes(
            ctx.node_id,
            ctx.inputs.run_mode,
            &mut oof_candidates,
            final_size,
            ctx.container_style,
        );

        let oof_position_inset = taffy::Rect {
            left: ctx.container_style.border.left,
            right: ctx.container_style.border.right + ctx.container_style.scrollbar_gutter.x,
            top: ctx.container_style.border.top,
            bottom: ctx.container_style.border.bottom + ctx.container_style.scrollbar_gutter.y,
        };
        let scrollable_overflow_rect = build_inline_scrollable_overflow(
            ctx.container_style,
            final_size,
            content_width,
            measured_size.height,
            block_offset,
            container_direction.is_rtl(),
            span_overflow,
        );

        LayoutOutput {
            size: final_size,
            scrollable_overflow_rect,
            baselines: taffy::Baselines {
                first: first_baseline,
                last: last_baseline,
            },
            top_margin: CollapsibleMarginSet::ZERO,
            bottom_margin: CollapsibleMarginSet::ZERO,
            margins_can_collapse_through: !ctx
                .container_style
                .has_styles_preventing_being_collapsed_through
                && final_size.height == 0.0
                && measured_size.height == 0.0,
            oof_candidates,
            oof_positioning_area: Some(OofPositioningArea {
                size: final_size - oof_position_inset.sum_axes(),
                offset: Point {
                    x: oof_position_inset.left,
                    y: oof_position_inset.top,
                },
            }),
        }
    }

    fn commit_inline_span_boxes(
        &mut self,
        node_id: NodeId,
        run_mode: RunMode,
        oof_candidates: &mut OofCandidates,
        final_size: Size<f32>,
        container_style: &container::ContainerStyle,
    ) -> Option<taffy::Rect<f32>> {
        if run_mode != RunMode::PerformLayout {
            return None;
        }
        let placed = self.place_span_contained_boxes(
            node_id,
            oof_candidates,
            final_size,
            container_style.padding,
            container_style.border,
        );
        if let Some(inline_layout) = self.nodes[node_id]
            .data
            .downcast_element_mut()
            .and_then(|element| element.inline_layout_data.as_deref_mut())
        {
            inline_layout.span_cb_flags = placed.fallback_flags;
            inline_layout.span_hoisted = placed.hoisted;
        }
        placed.overflow
    }
}

fn compute_final_inline_size(
    inputs: &LayoutInput,
    container_style: &container::ContainerStyle,
    measured_size: Size<f32>,
) -> Size<f32> {
    let clamped_size = inputs
        .known_dimensions
        .or(container_style.node_size)
        .unwrap_or(measured_size + container_style.content_box_inset.sum_axes())
        .maybe_clamp(container_style.node_min_size, container_style.node_max_size);
    Size {
        width: clamped_size.width,
        height: clamped_size.height.max(
            container_style
                .aspect_ratio
                .map_or(0.0, |ratio| clamped_size.width / ratio),
        ),
    }
    .maybe_max(container_style.container_pb.sum_axes().map(Some))
}

fn compute_inline_baselines(
    inline_layout: &TextLayout,
    height_metrics: &InlineHeightMetrics,
    exports_baseline: bool,
    scale: f32,
    line_box_top: f32,
) -> (Option<f32>, Option<f32>, Option<usize>) {
    let line_baseline =
        |line: parley::Line<'_, _>| (line.metrics().baseline / scale) + line_box_top;
    let first_baseline = exports_baseline
        .then(|| inline_layout.layout.lines().next().map(line_baseline))
        .flatten();
    let last_line_index = height_metrics
        .trailing_empty_line
        .unwrap_or(height_metrics.line_count)
        .checked_sub(1);
    let last_baseline = exports_baseline
        .then(|| last_line_index.and_then(|index| inline_layout.layout.get(index)))
        .flatten()
        .map(line_baseline);
    (first_baseline, last_baseline, last_line_index)
}

fn resolve_inline_available_space(
    inputs: &LayoutInput,
    container_style: &container::ContainerStyle,
) -> Size<AvailableSpace> {
    let known_dimensions = inputs.known_dimensions;
    let available_space = inputs.available_space;
    Size {
        width: known_dimensions
            .width
            .map_or(available_space.width, AvailableSpace::from)
            .maybe_set(known_dimensions.width)
            .maybe_set(container_style.node_size.width)
            .map_definite_value(|size| {
                (size.maybe_clamp(
                    container_style.node_min_size.width,
                    container_style.node_max_size.width,
                ) - container_style.content_box_inset.horizontal_axis_sum())
                .max(0.0)
            }),
        height: known_dimensions
            .height
            .map_or(available_space.height, AvailableSpace::from)
            .maybe_set(known_dimensions.height)
            .maybe_set(container_style.node_size.height)
            .map_definite_value(|size| {
                (size.maybe_clamp(
                    container_style.node_min_size.height,
                    container_style.node_max_size.height,
                ) - container_style.content_box_inset.vertical_axis_sum())
                .max(0.0)
            }),
    }
}

fn compute_max_advance(inline_layout: &mut TextLayout, width: f32, pbw: f32) -> f32 {
    let max_content_width = inline_layout.layout.calculate_content_widths().max;
    let fit_width = width.max(max_content_width);
    let rounding_error = (fit_width + pbw).abs() * 8.0 * f32::EPSILON;
    if (max_content_width - width).abs() <= rounding_error {
        fit_width + rounding_error
    } else {
        width
    }
}

fn build_inline_scrollable_overflow(
    container_style: &container::ContainerStyle,
    final_size: Size<f32>,
    content_width: f32,
    measured_height: f32,
    block_offset: f32,
    is_rtl: bool,
    span_overflow: Option<taffy::Rect<f32>>,
) -> taffy::ScrollableOverflow {
    let content_extent = taffy::Size {
        width: content_width,
        height: measured_height,
    } + container_style.padding.sum_axes();
    let mut rect = taffy::Rect {
        left: 0.0,
        right: content_extent.width,
        top: 0.0,
        bottom: content_extent.height + block_offset.max(0.0),
    };
    let client_width = final_size.width
        - container_style.border.left
        - container_style.border.right
        - container_style.scrollbar_gutter.x;
    if is_rtl {
        rect.left = (client_width - rect.right).min(0.0);
        rect.right = client_width.max(0.0);
    }
    if let Some(extra) = span_overflow {
        rect.left = rect.left.min(extra.left);
        rect.top = rect.top.min(extra.top);
        rect.right = rect.right.max(extra.right);
        rect.bottom = rect.bottom.max(extra.bottom);
    }
    if container_style.is_scroll_container {
        rect.left = if is_rtl { rect.left } else { 0.0 };
        rect.top = 0.0;
    }
    taffy::ScrollableOverflow::new(
        rect,
        taffy::Point {
            x: container_style.is_scroll_container && is_rtl,
            y: false,
        },
    )
}
