use super::LayoutPassState;
use super::balance::{balanced_line_advances, balanced_line_box};
use super::clone_edges::{CloneEdge, clone_line_edges, reserve_clone_edges};
use super::kept::{LineAlignment, kept_or_broken_lines};
use crate::layout::resolve_calc_value;
use crate::node::{BrokenLines, ClearBreak, LineBreakInputs, LineBreakRequest, TextLayout};
use crate::stylo_to_parley;
use pageframe_traits::node_id::NodeId;
use parley::{BreakReason, BreakerState, LineBreakData, YieldData};
use style::values::computed::TextWrapStyle;
use stylo_taffy::CopyStyleGetters;
use taffy::{
    BlockContext, BlockItemStyle as _, Clear, ContentSlot, CoreStyle as _, Float, LayoutInput,
    LayoutOutput, LayoutPartialTree as _, OofCandidates, ResolveOrZero as _,
};

pub(super) struct LineLayoutOptions {
    pub(super) node_id: NodeId,
    pub(super) float_child_inputs: LayoutInput,
    pub(super) container_pb: taffy::Rect<f32>,
    pub(super) max_advance: f32,
    pub(super) slack: f32,
    pub(super) line_alignment: LineAlignment,
}

struct LineStart {
    wraps: bool,
    balances: bool,
    slot: ContentSlot,
}

struct PendingFloat {
    node_id: NodeId,
    output: LayoutOutput,
    margin: taffy::Rect<f32>,
    direction: taffy::FloatDirection,
    clear: Clear,
}

const FIT_TOLERANCE: f32 = 0.001;

const LINE_FIT_EPSILON: f32 = 1.0 / 64.0;

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "Parley line Y coordinates are f64 while Taffy layout coordinates are f32"
)]
fn f64_to_f32(value: f64) -> f32 {
    value as f32
}

fn slot_line_box(slot: &ContentSlot, scale: f32, slack: f32, layout_max_advance: f32) -> [f32; 3] {
    [
        (slot.width * scale + slack).min(layout_max_advance),
        slot.x * scale,
        slot.y * scale,
    ]
}

fn set_line_slot(state: &mut BreakerState, slot: &ContentSlot, scale: f32, slack: f32) {
    let [max_advance, line_x, line_y] =
        slot_line_box(slot, scale, slack, state.layout_max_advance());
    state.set_line_max_advance(max_advance);
    state.set_line_x(line_x);
    state.set_line_y(f64::from(line_y));
}

fn retry_line_slot(
    block_ctx: &BlockContext,
    slot: &ContentSlot,
    line: &LineBreakData,
    wraps: bool,
    scale: f32,
) -> Option<ContentSlot> {
    let segment_id = slot.segment_id?;
    let line_y = f64_to_f32(line.line_y_start / f64::from(scale));
    let line_height = f64_to_f32((line.line_y_end - line.line_y_start) / f64::from(scale));
    let advance = (line.metrics.advance - line.metrics.hanging_advance) / scale;

    if wraps && advance > 0.0 && advance > slot.width + FIT_TOLERANCE + LINE_FIT_EPSILON / scale {
        let next_slot =
            block_ctx.find_content_slot(line_y, line_height, Clear::None, Some(segment_id));
        if next_slot.segment_id.is_some() {
            return Some(next_slot);
        }
        return Some(block_ctx.find_content_slot(line_y, line_height, Clear::Both, None));
    }

    if line_height <= slot.height {
        return None;
    }
    let narrowed_slot = block_ctx.find_content_slot(line_y, line_height, Clear::None, None);
    let narrowed = narrowed_slot.x > slot.x + FIT_TOLERANCE
        || narrowed_slot.width < slot.width - FIT_TOLERANCE;
    narrowed.then_some(narrowed_slot)
}

struct LineBreakLoop<'a> {
    line_bottoms: [f64; 2],
    line_count_so_far: usize,
    wraps: bool,
    balanced_advances: Option<&'a [f32]>,
    clone_edges: Vec<CloneEdge>,
    end_share: f32,
    line_slot: ContentSlot,
    has_active_floats: bool,
    pending_floats: Vec<PendingFloat>,
    line_start_state: Option<BreakerState>,
    clear_breaks: Vec<ClearBreak>,
    forced_breaks: usize,
}

impl LineBreakLoop<'_> {
    fn clearance_after(&mut self, reason: BreakReason) -> Clear {
        if self.clear_breaks.is_empty() || reason != BreakReason::Explicit {
            return Clear::None;
        }
        let ordinal = self.forced_breaks;
        self.forced_breaks += 1;
        self.clear_breaks
            .iter()
            .find(|clear_break| clear_break.ordinal == ordinal)
            .map_or(Clear::None, |clear_break| clear_break.clear)
    }
}

impl LayoutPassState<'_> {
    fn place_inline_float(
        &mut self,
        block_ctx: &mut BlockContext,
        float: PendingFloat,
        min_y: f32,
        options: &LineLayoutOptions,
        oof_candidates: &mut OofCandidates,
    ) {
        let PendingFloat {
            node_id,
            mut output,
            margin,
            direction,
            clear,
        } = float;

        let pos = block_ctx.place_floated_box(
            crate::taffy_node_id(node_id).into(),
            output.size + margin.sum_axes(),
            min_y,
            direction,
            clear,
            false,
        );

        if options.float_child_inputs.run_mode == taffy::RunMode::ComputeSize {
            return;
        }
        let shift = self.relative_float_shift(
            node_id,
            options.node_id,
            options.float_child_inputs.parent_size,
        );
        let location = taffy::Point {
            x: pos.x + margin.left + options.container_pb.left + shift.x,
            y: pos.y + margin.top + options.container_pb.top + shift.y,
        };
        let layout = self.nodes[node_id].unrounded_layout_mut();
        layout.size = output.size;
        layout.scrollable_overflow_rect = output.scrollable_overflow_rect;
        layout.location = location;
        layout.margin = margin;

        if !output.oof_candidates.is_empty() {
            output.oof_candidates.translate(location);
            oof_candidates.append(&mut output.oof_candidates);
        }
    }

    pub(super) fn kept_or_broken_inline_lines(
        &mut self,
        inline_layout: &mut TextLayout,
        block_ctx: &mut BlockContext<'_>,
        oof_candidates: &mut OofCandidates,
        options: &LineLayoutOptions,
    ) -> BrokenLines {
        let start = self.line_start(inline_layout, block_ctx, options.node_id);
        let inputs = self.line_break_inputs(inline_layout, &start, options);
        kept_or_broken_lines(
            inline_layout,
            inputs,
            options.line_alignment,
            |inline_layout| {
                self.break_inline_lines(inline_layout, block_ctx, oof_candidates, options, &start)
            },
        )
    }

    fn line_start(
        &self,
        inline_layout: &TextLayout,
        block_ctx: &BlockContext<'_>,
        node_id: NodeId,
    ) -> LineStart {
        let wraps = self.nodes[node_id].primary_styles().is_none_or(|style| {
            style.clone_text_wrap_mode() == stylo_to_parley::stylo::TextWrapMode::Wrap
        });
        let slot = block_ctx.find_content_slot(0.0, 0.0, Clear::None, None);
        let balances = wraps
            && !inline_layout.has_clone_spans
            && self.nodes[node_id]
                .primary_styles()
                .is_some_and(|style| style.slow_clone_text_wrap_style() == TextWrapStyle::Balance)
            && !inline_layout
                .layout
                .inline_boxes()
                .any(|item| item.kind == parley::InlineBoxKind::CustomOutOfFlow)
            && slot.segment_id.is_none();
        LineStart {
            wraps,
            balances,
            slot,
        }
    }

    fn line_break_inputs(
        &self,
        inline_layout: &TextLayout,
        start: &LineStart,
        options: &LineLayoutOptions,
    ) -> Option<LineBreakInputs> {
        if start.slot.segment_id.is_some() || !inline_layout.clear_breaks().is_empty() {
            return None;
        }
        inline_layout.line_break_inputs(&LineBreakRequest {
            max_advance: options.max_advance,
            first_line: slot_line_box(
                &start.slot,
                self.viewport.scale(),
                options.slack,
                options.max_advance,
            ),
            alignment: options.line_alignment.alignment,
            last_line_alignment: options.line_alignment.last_line,
            balances: start.balances,
            in_quirks_mode: self.in_quirks_mode,
        })
    }

    fn break_inline_lines(
        &mut self,
        inline_layout: &mut TextLayout,
        block_ctx: &mut BlockContext<'_>,
        oof_candidates: &mut OofCandidates,
        options: &LineLayoutOptions,
        start: &LineStart,
    ) -> BrokenLines {
        let scale = self.viewport.scale();
        let &LineStart {
            wraps,
            balances,
            slot: line_slot,
        } = start;
        let balance = balances
            .then(|| balanced_line_advances(&mut inline_layout.layout, options.max_advance))
            .flatten();
        let balanced_advances = balance.as_ref().map(|(advances, _)| advances.as_slice());
        let clone_edges = clone_line_edges(
            &self.nodes,
            inline_layout,
            options.node_id,
            options.max_advance,
            scale,
        );
        let is_rtl = balance.as_ref().is_some_and(|(_, is_rtl)| *is_rtl);
        let end_share = alignment_end_share(options.line_alignment.alignment, is_rtl);
        let clear_breaks = inline_layout.clear_breaks().to_vec();
        let mut breaker = inline_layout.layout.break_lines();
        let has_active_floats = line_slot.segment_id.is_some();
        let state = breaker.state_mut();
        state.set_layout_max_advance(options.max_advance);
        set_line_slot(state, &line_slot, scale, options.slack);
        if let Some((line_x, advance)) =
            balanced_line_box(balanced_advances, 0, options.max_advance, end_share)
        {
            state.set_line_x(line_x);
            state.set_line_max_advance(advance);
        }
        reserve_clone_edges(state, &clone_edges, 0);

        let mut loop_state = LineBreakLoop {
            line_bottoms: [0.0; 2],
            line_count_so_far: 0,
            wraps,
            balanced_advances,
            clone_edges,
            end_share,
            line_slot,
            has_active_floats,
            pending_floats: Vec::new(),
            line_start_state: has_active_floats.then(|| breaker.state().clone()),
            clear_breaks,
            forced_breaks: 0,
        };

        while let Some(yield_data) = breaker.break_next() {
            match yield_data {
                YieldData::LineBreak(line_break_data) => {
                    self.handle_line_break(
                        &mut breaker,
                        block_ctx,
                        oof_candidates,
                        options,
                        &mut loop_state,
                        &line_break_data,
                    );
                }
                YieldData::MaxHeightExceeded(_data) => {}
                YieldData::InlineBoxBreak(box_break_data) => {
                    self.handle_inline_box_break(
                        &mut breaker,
                        block_ctx,
                        oof_candidates,
                        options,
                        &mut loop_state,
                        &box_break_data,
                    );
                }
            }
        }
        breaker.finish();
        BrokenLines {
            line_bottoms: loop_state.line_bottoms,
            line_count: loop_state.line_count_so_far,
        }
    }

    fn handle_line_break(
        &mut self,
        breaker: &mut parley::BreakLines<'_, crate::node::TextBrush>,
        block_ctx: &mut BlockContext<'_>,
        oof_candidates: &mut OofCandidates,
        options: &LineLayoutOptions,
        loop_state: &mut LineBreakLoop<'_>,
        line_break_data: &LineBreakData,
    ) {
        let scale = self.viewport.scale();
        if let Some(saved_state) = loop_state.line_start_state.take()
            && let Some(retry_slot) = retry_line_slot(
                block_ctx,
                &loop_state.line_slot,
                line_break_data,
                loop_state.wraps,
                scale,
            )
        {
            loop_state.pending_floats.clear();
            loop_state.line_slot = retry_slot;
            loop_state.has_active_floats = loop_state.line_slot.segment_id.is_some();
            breaker.revert_to(saved_state);
            set_line_slot(
                breaker.state_mut(),
                &loop_state.line_slot,
                scale,
                options.slack,
            );
            reserve_clone_edges(
                breaker.state_mut(),
                &loop_state.clone_edges,
                loop_state.line_count_so_far,
            );
            loop_state.line_start_state = loop_state
                .has_active_floats
                .then(|| breaker.state().clone());
            return;
        }
        loop_state.line_bottoms[loop_state.line_count_so_far % 2] = line_break_data.line_y_end;
        loop_state.line_count_so_far += 1;
        if line_break_data.reason == BreakReason::Explicit {
            loop_state.balanced_advances = None;
        }

        let state = breaker.state_mut();
        if !loop_state.pending_floats.is_empty() {
            let min_y = f64_to_f32(state.line_y()) / scale;
            for float in loop_state.pending_floats.drain(..) {
                self.place_inline_float(block_ctx, float, min_y, options, oof_candidates);
            }
            loop_state.has_active_floats = true;
        }

        let clear = loop_state.clearance_after(line_break_data.reason);
        if loop_state.has_active_floats || clear != Clear::None {
            let min_y = state.line_y() / f64::from(scale);
            loop_state.line_slot = block_ctx.find_content_slot(f64_to_f32(min_y), 0.0, clear, None);
            if clear != Clear::None {
                let bottom = &mut loop_state.line_bottoms[(loop_state.line_count_so_far - 1) % 2];
                *bottom = bottom.max(f64::from(loop_state.line_slot.y * scale));
            }
            loop_state.has_active_floats = loop_state.line_slot.segment_id.is_some();
            set_line_slot(state, &loop_state.line_slot, scale, options.slack);
        } else {
            let (line_x, advance) = balanced_line_box(
                loop_state.balanced_advances,
                loop_state.line_count_so_far,
                options.max_advance,
                loop_state.end_share,
            )
            .unwrap_or((0.0, options.max_advance));
            state.set_line_x(line_x);
            state.set_line_max_advance(advance);
        }
        reserve_clone_edges(state, &loop_state.clone_edges, loop_state.line_count_so_far);
        loop_state.line_start_state = loop_state
            .has_active_floats
            .then(|| breaker.state().clone());
    }

    fn handle_inline_box_break(
        &mut self,
        breaker: &mut parley::BreakLines<'_, crate::node::TextBrush>,
        block_ctx: &mut BlockContext<'_>,
        oof_candidates: &mut OofCandidates,
        options: &LineLayoutOptions,
        loop_state: &mut LineBreakLoop<'_>,
        box_break_data: &parley::BoxBreakData,
    ) {
        let scale = self.viewport.scale();
        let state = breaker.state_mut();
        let node_id = NodeId::from_u64(box_break_data.inline_box_id);

        let (direction, clear, margin) = {
            let style = self.child_layout_style(&self.nodes[node_id]);
            let direction = match style.float() {
                Float::Left => taffy::FloatDirection::Left,
                Float::Right => taffy::FloatDirection::Right,
                Float::None => unreachable!(),
            };
            (
                direction,
                style.clear(),
                style
                    .margin()
                    .resolve_or_zero(options.float_child_inputs.parent_size, resolve_calc_value),
            )
        };

        let output =
            self.compute_child_layout(crate::taffy_node_id(node_id), options.float_child_inputs);
        let float_width = (output.size.width + margin.left + margin.right) * scale;
        let float = PendingFloat {
            node_id,
            output,
            margin,
            direction,
            clear,
        };

        let opens_line = loop_state.pending_floats.is_empty() && box_break_data.advance <= 0.0;
        let fits_on_line = opens_line
            || (loop_state.pending_floats.is_empty()
                && box_break_data.advance + float_width
                    <= state.line_max_advance() + 0.001 * scale);
        if fits_on_line {
            let min_y = f64_to_f32(state.line_y()) / scale;
            self.place_inline_float(block_ctx, float, min_y, options, oof_candidates);

            let min_y = state.line_y() / f64::from(scale);
            loop_state.line_slot =
                block_ctx.find_content_slot(f64_to_f32(min_y), 0.0, Clear::None, None);
            loop_state.has_active_floats = loop_state.line_slot.segment_id.is_some();
            set_line_slot(state, &loop_state.line_slot, scale, options.slack);

            if !opens_line {
                loop_state.line_start_state = None;
            }
        } else {
            loop_state.pending_floats.push(float);
        }

        state.append_inline_box_to_line(
            box_break_data.advance,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        );
        if opens_line {
            loop_state.line_start_state = loop_state
                .has_active_floats
                .then(|| breaker.state().clone());
        }
    }
}

fn alignment_end_share(alignment: parley::layout::Alignment, is_rtl: bool) -> f32 {
    match alignment {
        parley::layout::Alignment::Center => 0.5,
        parley::layout::Alignment::Right => 1.0,
        parley::layout::Alignment::Left => 0.0,
        parley::layout::Alignment::End => {
            if is_rtl {
                0.0
            } else {
                1.0
            }
        }
        parley::layout::Alignment::Start | parley::layout::Alignment::Justify => {
            if is_rtl {
                1.0
            } else {
                0.0
            }
        }
    }
}
