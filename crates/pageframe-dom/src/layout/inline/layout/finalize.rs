use pageframe_traits::node_id::NodeId;
use parley::BreakReason;
use taffy::{
    BlockContainerStyle, CollapsibleMarginSet, CoreStyle as _, LayoutInput, LayoutOutput,
    MaybeMath as _, OofCandidates, OofPositioningArea, Point, RunMode, Size,
};

use super::{
    InlineFinalizeInput, InlineHeightMetrics, container, f64_to_f32, float_boxes, placement,
};
use crate::layout::LayoutPassState;
use crate::node::{ListItemLayoutPosition, TextLayout};

impl LayoutPassState<'_> {
    pub(super) fn compute_inline_height(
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
                .and_then(crate::ElementData::list_item_data)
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

        let mut lines_height = height;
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
            lines_height = height;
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
            lines_height = lines_height.min(height);
        }

        InlineHeightMetrics {
            height,
            lines_height,
            line_count,
            trailing_empty_line,
        }
    }

    pub(super) fn finalize_inline_layout(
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
            inline_layout.has_committed_lines = true;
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

        let outside_lines = self.commit_boxes_outside_lines(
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
            ctx.height_metrics.lines_height / ctx.scale,
            block_offset,
            container_direction.is_rtl(),
            outside_lines,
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

    fn commit_boxes_outside_lines(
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
            inline_layout.set_span_hoisted(placed.hoisted);
        }
        let floats = self.inline_floats_overflow(node_id, container_style);
        float_boxes::union_of(placed.overflow, floats)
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

fn build_inline_scrollable_overflow(
    container_style: &container::ContainerStyle,
    final_size: Size<f32>,
    content_width: f32,
    measured_height: f32,
    block_offset: f32,
    is_rtl: bool,
    outside_lines: Option<taffy::Rect<f32>>,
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
    if let Some(extra) = outside_lines {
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
