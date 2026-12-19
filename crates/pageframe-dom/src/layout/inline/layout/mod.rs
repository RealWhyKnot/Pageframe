#[cfg(feature = "floats")]
mod balance;
mod checkpoint;
#[cfg(feature = "floats")]
mod clone_edges;
mod container;
mod containing_block;
mod finalize;
mod kept;
#[cfg(feature = "floats")]
mod lines;
mod measure;
mod placement;

use pageframe_traits::node_id::NodeId;
use parley::IndentOptions;
use style::values::{computed::CSSPixelLength, generics::text::GenericTextIndent};
use taffy::{
    AvailableSpace, BlockContext, LayoutInput, LayoutOutput, MaybeMath as _, OofCandidates,
    RequestedAxis, Size, SizingMode,
};
#[cfg(feature = "floats")]
use taffy::{FloatInsets, prelude::TaffyMaxContent};

use crate::layout::LayoutPassState;
use crate::node::TextLayout;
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
        let checkpoint = self.take_inline_checkpoint(node_id, &inputs);
        let output = self.run_inline_layout(node_id, inputs, block_ctx);
        if let Some(checkpoint) = checkpoint {
            self.restore_inline_checkpoint(node_id, checkpoint);
        }
        output
    }

    fn run_inline_layout(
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

        #[cfg(feature = "floats")]
        let mut oof_candidates = OofCandidates::new();
        #[cfg(not(feature = "floats"))]
        let oof_candidates = OofCandidates::new();
        let line_alignment = self.line_alignment(node_id);

        #[cfg(not(feature = "floats"))]
        kept::kept_or_broken_plain_lines(
            inline_layout,
            max_advance,
            line_alignment,
            self.in_quirks_mode,
        );

        #[cfg(feature = "floats")]
        let (line_bottoms, line_count_so_far, float_height_contribution) = {
            let float_child_inputs = taffy::tree::LayoutInput {
                available_space: Size::MAX_CONTENT,
                ..child_inputs
            };
            let broken = self.kept_or_broken_inline_lines(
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
                    line_alignment,
                },
            );
            let float_height_contribution = sub_block_ctx.floated_content_height_contribution();
            block_ctx.add_child_floated_content_height_contribution(
                container_style.container_pb.top + float_height_contribution,
            );
            (
                broken.line_bottoms,
                broken.line_count,
                float_height_contribution,
            )
        };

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

    fn line_alignment(&self, node_id: NodeId) -> kept::LineAlignment {
        self.nodes[node_id]
            .primary_styles()
            .map_or_else(kept::LineAlignment::default, |style| kept::LineAlignment {
                alignment: stylo_to_parley::text_align(style.clone_text_align()),
                last_line: stylo_to_parley::text_align_last(style.clone_text_align_last()),
            })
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
                let content_sizes = inline_layout.content_widths();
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
    let max_content_width = inline_layout.content_widths().max;
    let fit_width = width.max(max_content_width);
    let rounding_error = (fit_width + pbw).abs() * 8.0 * f32::EPSILON;
    if (max_content_width - width).abs() <= rounding_error {
        fit_width + rounding_error
    } else {
        width
    }
}
