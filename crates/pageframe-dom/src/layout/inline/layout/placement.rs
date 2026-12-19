use super::LayoutPassState;
use super::measure::inline_box_inputs;
use crate::layout::resolve_calc_value;
use crate::node::TextLayout;
use pageframe_traits::node_id::NodeId;
use style::values::specified::box_::DisplayOutside;
use stylo_taffy::WritingModeExt;
use taffy::{
    AxisStaticPosition, CoreStyle as _, Direction, LayoutInput, LayoutPartialTree as _,
    MaybeResolve as _, OofCandidate, OofCandidates, OofItemStyle, ResolveOrZero as _, Size,
};
#[cfg(feature = "floats")]
use taffy::{BlockItemStyle as _, Float};

pub(super) struct BoxPlacement {
    pub(super) node_id: NodeId,
    pub(super) child_inputs: LayoutInput,
    pub(super) final_size: Size<f32>,
    pub(super) container_pb: taffy::Rect<f32>,
    pub(super) content_box_inset: taffy::Rect<f32>,
}

struct PlacementFrame {
    scale: f32,
    container_direction: Direction,
    block_offset: f32,
    line_box_top: f32,
    content_block_size: f32,
    is_sideways_lr: bool,
    mirrors_lines: bool,
    inline_far_edge: f32,
    container_pb: taffy::Rect<f32>,
    final_size: Size<f32>,
    child_inputs: LayoutInput,
}

impl PlacementFrame {
    fn inline_position(&self, start: f32, length: f32) -> f32 {
        if self.is_sideways_lr {
            self.inline_far_edge - start - length
        } else {
            start + self.container_pb.left
        }
    }
}

enum InlineBoxKindProps {
    Absolute {
        position: taffy::Position,
        item_direction: Direction,
        justify_self: taffy::AlignItems,
        align_self: taffy::AlignItems,
        is_inline_level: bool,
    },
    Floated,
    InFlow {
        position: taffy::Position,
        inset: taffy::Rect<Option<f32>>,
        is_block_level: bool,
        auto_margins: [bool; 2],
        box_inputs: LayoutInput,
    },
}

struct InlineBoxProps {
    padding: taffy::Rect<f32>,
    border: taffy::Rect<f32>,
    margin: taffy::Rect<f32>,
    kind: InlineBoxKindProps,
}

impl LayoutPassState<'_> {
    pub(super) fn position_inline_boxes(
        &mut self,
        inline_layout: &mut TextLayout,
        oof_candidates: &mut OofCandidates,
        placement: &BoxPlacement,
    ) {
        let frame = self.build_placement_frame(inline_layout.block_offset, placement);
        if frame.mirrors_lines {
            inline_layout.forget_lines();
            inline_layout.layout.mirror_lines_in_block_axis(
                (frame.content_block_size - 2.0 * frame.block_offset) * frame.scale,
            );
        }
        if placement.child_inputs.run_mode == taffy::RunMode::ComputeSize {
            return;
        }

        let mut ibox_order: u32 = 0;
        let has_inline_boxes = inline_layout.layout.inline_boxes().len() > 0;
        let lines = has_inline_boxes.then(|| inline_layout.layout.lines());
        for line in lines.into_iter().flatten() {
            let mut line_has_in_flow_content = false;
            let line_metrics = line.metrics();
            for item in line.items() {
                if let parley::layout::PositionedLayoutItem::GlyphRun(run) = &item {
                    line_has_in_flow_content |= run.advance() > 0.0;
                }
                if let parley::layout::PositionedLayoutItem::InlineBox(ibox) = item {
                    let order = ibox_order;
                    ibox_order += 1;
                    let props = self.resolve_inline_box_props(NodeId::from_u64(ibox.id), placement);
                    match props.kind {
                        InlineBoxKindProps::Absolute {
                            position,
                            item_direction,
                            justify_self,
                            align_self,
                            is_inline_level,
                        } => push_absolute_inline_box(
                            oof_candidates,
                            &frame,
                            line_metrics,
                            &ibox,
                            order,
                            &AbsoluteInlineBox {
                                position,
                                item_direction,
                                justify_self,
                                align_self,
                                is_inline_level,
                                line_has_in_flow_content,
                            },
                        ),
                        InlineBoxKindProps::Floated => {
                            let layout =
                                self.nodes[NodeId::from_u64(ibox.id)].unrounded_layout_mut();
                            layout.padding = props.padding;
                            layout.border = props.border;
                            layout.margin = props.margin;
                        }
                        InlineBoxKindProps::InFlow {
                            position,
                            inset,
                            is_block_level,
                            auto_margins,
                            box_inputs,
                        } => {
                            line_has_in_flow_content = true;
                            self.place_in_flow_inline_box(
                                oof_candidates,
                                &frame,
                                &ibox,
                                &InFlowInlineBox {
                                    padding: props.padding,
                                    border: props.border,
                                    margin: props.margin,
                                    position,
                                    inset,
                                    is_block_level,
                                    auto_margins,
                                    box_inputs,
                                },
                            );
                        }
                    }
                }
            }
        }
    }

    fn build_placement_frame(&self, block_offset: f32, placement: &BoxPlacement) -> PlacementFrame {
        let scale = self.viewport.scale();
        let container_direction = self.nodes[placement.node_id].layout_style().direction();
        let content_block_size =
            placement.final_size.height - placement.content_box_inset.vertical_axis_sum();
        let writing_mode = self.nodes[placement.node_id]
            .primary_styles()
            .map(|style| style.writing_mode);
        let mirrors_lines =
            writing_mode.is_some_and(|mode| mode.is_vertical_lr() && !mode.is_sideways());
        PlacementFrame {
            scale,
            container_direction,
            block_offset,
            line_box_top: placement.container_pb.top + block_offset,
            content_block_size,
            is_sideways_lr: writing_mode.is_some_and(WritingModeExt::line_left_is_bottom),
            mirrors_lines,
            inline_far_edge: placement.final_size.width - placement.container_pb.right,
            container_pb: placement.container_pb,
            final_size: placement.final_size,
            child_inputs: placement.child_inputs,
        }
    }

    fn resolve_inline_box_props(&self, box_id: NodeId, placement: &BoxPlacement) -> InlineBoxProps {
        let node = &self.nodes[box_id];
        let style = self.child_layout_style(node);
        let parent_size = placement.child_inputs.parent_size;
        let padding = style
            .padding()
            .resolve_or_zero(parent_size, resolve_calc_value);
        let border = style
            .border()
            .resolve_or_zero(parent_size, resolve_calc_value);
        let margin = style
            .margin()
            .resolve_or_zero(parent_size, resolve_calc_value);

        #[cfg(feature = "floats")]
        let is_floated = style.float() != Float::None;
        #[cfg(not(feature = "floats"))]
        let is_floated = false;

        let position = style.position();
        let kind = if position.is_out_of_flow() {
            InlineBoxKindProps::Absolute {
                position,
                item_direction: style.direction(),
                justify_self: OofItemStyle::justify_self(&style)
                    .unwrap_or(taffy::AlignItems::NORMAL),
                align_self: OofItemStyle::align_self(&style).unwrap_or(taffy::AlignItems::NORMAL),
                is_inline_level: style.style.get_box().original_display.outside()
                    == DisplayOutside::Inline,
            }
        } else if is_floated {
            InlineBoxKindProps::Floated
        } else {
            let container_content_size =
                placement.final_size - placement.content_box_inset.sum_axes();
            let inset_style = style.inset();
            let inset = taffy::Rect {
                left: inset_style
                    .left
                    .maybe_resolve(container_content_size.width, resolve_calc_value),
                right: inset_style
                    .right
                    .maybe_resolve(container_content_size.width, resolve_calc_value),
                top: inset_style
                    .top
                    .maybe_resolve(container_content_size.height, resolve_calc_value),
                bottom: inset_style
                    .bottom
                    .maybe_resolve(container_content_size.height, resolve_calc_value),
            };
            let is_block_level = style.effective_display().outside() == DisplayOutside::Block;
            let auto_margins = [
                style.margin().left.is_auto(),
                style.margin().right.is_auto(),
            ];
            let box_inputs = inline_box_inputs(
                style.size().width,
                margin,
                placement.child_inputs,
                is_block_level,
            );
            InlineBoxKindProps::InFlow {
                position,
                inset,
                is_block_level,
                auto_margins,
                box_inputs,
            }
        };

        InlineBoxProps {
            padding,
            border,
            margin,
            kind,
        }
    }

    fn place_in_flow_inline_box(
        &mut self,
        oof_candidates: &mut OofCandidates,
        frame: &PlacementFrame,
        ibox: &parley::layout::PositionedInlineBox,
        item: &InFlowInlineBox,
    ) {
        let mut output = self.compute_child_layout(taffy::NodeId::from(ibox.id), item.box_inputs);
        let size = output.size;
        let line_margin = self.placed_ruby_margin(
            NodeId::from_u64(ibox.id),
            item.margin,
            frame.child_inputs.parent_size,
        );
        let (span_x, span_y) = self.nodes[NodeId::from_u64(ibox.id)]
            .parent
            .map_or((0.0, 0.0), |parent| {
                self.nodes[parent].inline_relative_shift()
            });
        let node = &mut self.nodes[NodeId::from_u64(ibox.id)];

        let is_relative = item.position == taffy::Position::Relative;
        let inset_offset = if is_relative {
            taffy::Point {
                x: if frame.container_direction == Direction::Rtl {
                    item.inset
                        .right
                        .map(|val| -val)
                        .or(item.inset.left)
                        .unwrap_or(0.0)
                } else {
                    item.inset
                        .left
                        .or(item.inset.right.map(|val| -val))
                        .unwrap_or(0.0)
                },
                y: item
                    .inset
                    .top
                    .or(item.inset.bottom.map(|val| -val))
                    .unwrap_or(0.0),
            }
        } else {
            taffy::Point::ZERO
        };

        let free =
            (ibox.width / frame.scale - item.margin.left - item.margin.right - size.width).max(0.0);
        let block_shift = match item.auto_margins {
            _ if !item.is_block_level => 0.0,
            [true, true] => free / 2.0,
            [true, false] => free,
            [false, false] if frame.container_direction == Direction::Rtl => free,
            [_, _] => 0.0,
        };

        let layout = node.unrounded_layout_mut();
        layout.size = size;
        layout.scrollable_overflow_rect = output.scrollable_overflow_rect;
        layout.location.x = if frame.is_sideways_lr {
            frame.inline_position(ibox.x / frame.scale, item.margin.right + size.width)
        } else {
            frame.inline_position(ibox.x / frame.scale, 0.0) + item.margin.left + block_shift
        } + inset_offset.x
            + span_x;
        let margin_box_top = ibox.y / frame.scale;
        layout.location.y = if frame.mirrors_lines {
            frame.container_pb.top + frame.content_block_size
                - frame.block_offset
                - margin_box_top
                - line_margin.top
                - size.height
                + inset_offset.y
        } else {
            margin_box_top + line_margin.top + frame.line_box_top + inset_offset.y
        } + span_y;
        layout.padding = item.padding;
        layout.border = item.border;
        layout.margin = item.margin;

        if !output.oof_candidates.is_empty() {
            let location = layout.location;
            output.oof_candidates.translate(location);
            oof_candidates.append(&mut output.oof_candidates);
        }
    }
}

struct AbsoluteInlineBox {
    position: taffy::Position,
    item_direction: Direction,
    justify_self: taffy::AlignItems,
    align_self: taffy::AlignItems,
    is_inline_level: bool,
    line_has_in_flow_content: bool,
}

struct InFlowInlineBox {
    padding: taffy::Rect<f32>,
    border: taffy::Rect<f32>,
    margin: taffy::Rect<f32>,
    position: taffy::Position,
    inset: taffy::Rect<Option<f32>>,
    is_block_level: bool,
    auto_margins: [bool; 2],
    box_inputs: LayoutInput,
}

fn push_absolute_inline_box(
    oof_candidates: &mut OofCandidates,
    frame: &PlacementFrame,
    line_metrics: &parley::LineMetrics,
    ibox: &parley::layout::PositionedInlineBox,
    order: u32,
    item: &AbsoluteInlineBox,
) {
    let (line_top, line_bottom) = if frame.mirrors_lines {
        let far_edge = frame.container_pb.top + frame.content_block_size - frame.block_offset;
        (
            far_edge - line_metrics.block_max_coord / frame.scale,
            far_edge - line_metrics.block_min_coord / frame.scale,
        )
    } else {
        (
            (line_metrics.block_min_coord / frame.scale) + frame.line_box_top,
            (line_metrics.block_max_coord / frame.scale) + frame.line_box_top,
        )
    };
    let (inline_area, block_area) = if item.is_inline_level {
        let pos_x = frame.inline_position(ibox.x / frame.scale, 0.0);
        (
            taffy::Line {
                start: pos_x,
                end: pos_x,
            },
            taffy::Line {
                start: line_top,
                end: line_bottom,
            },
        )
    } else {
        let pos_y = if item.line_has_in_flow_content {
            line_bottom
        } else {
            line_top
        };
        (
            taffy::Line {
                start: frame.container_pb.left,
                end: frame.final_size.width - frame.container_pb.right,
            },
            taffy::Line {
                start: pos_y,
                end: pos_y,
            },
        )
    };

    oof_candidates.push(OofCandidate {
        node: taffy::NodeId::from(ibox.id),
        order,
        position: item.position,
        static_position: taffy::Point {
            x: AxisStaticPosition::from_alignment(
                item.justify_self.resolve_self_relative(
                    item.item_direction,
                    frame.container_direction,
                    true,
                ),
                inline_area,
                frame.container_direction.is_rtl(),
            ),
            y: AxisStaticPosition::from_alignment(
                item.align_self.resolve_self_relative(
                    item.item_direction,
                    frame.container_direction,
                    false,
                ),
                block_area,
                false,
            ),
        },
    });
}
