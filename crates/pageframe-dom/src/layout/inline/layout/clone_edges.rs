use crate::util::inline_clone_insets;
use pageframe_traits::node_id::NodeId;
use parley::{BreakerState, YieldData};

const CLONE_EDGE_PASSES: usize = 16;

const CLONE_FIT_SLACK: f32 = 0.01;

#[derive(Clone, Copy, Default)]
pub(super) struct CloneEdge {
    start: f32,
    end: f32,
    width: f32,
    opening: f32,
    is_rtl: bool,
}

impl CloneEdge {
    fn add_closing(&mut self, inset: f32, span_is_rtl: bool) {
        if span_is_rtl == self.is_rtl {
            self.end += inset;
        } else {
            self.start += inset;
        }
    }

    fn add_opening(&mut self, inset: f32, span_is_rtl: bool) {
        self.opening += inset;
        if span_is_rtl == self.is_rtl {
            self.start += inset;
        } else {
            self.end += inset;
        }
    }
}

pub(super) fn reserve_clone_edges(state: &mut BreakerState, edges: &[CloneEdge], line: usize) {
    let Some(edge) = edges.get(line) else {
        return;
    };
    let room = state.line_max_advance() - edge.start;
    let kept = (edge.width + CLONE_FIT_SLACK).min(state.line_max_advance() - edge.opening);
    let advance = (room - edge.end).max(kept).max(0.0);
    let shift = if edge.is_rtl {
        room - advance
    } else {
        edge.start
    };
    state.set_line_x(state.line_x() + shift);
    state.set_line_max_advance(advance);
}

fn indent_clone_line(state: &mut BreakerState, edges: &[CloneEdge], line: usize, max_advance: f32) {
    let opening = edges.get(line).map_or(0.0, |edge| edge.opening);
    state.set_line_x(opening);
    state.set_line_max_advance((max_advance - opening).max(0.0));
}

pub(super) fn clone_line_edges(
    nodes: &crate::NodeTree,
    inline_layout: &mut crate::node::TextLayout,
    root: NodeId,
    max_advance: f32,
    scale: f32,
) -> Vec<CloneEdge> {
    let mut edges: Vec<CloneEdge> = Vec::new();
    if !inline_layout.has_clone_spans {
        return edges;
    }
    let basis = inline_layout.percent_basis;
    let layout = &mut inline_layout.layout;
    for _ in 0..CLONE_EDGE_PASSES {
        let mut breaker = layout.break_lines();
        let state = breaker.state_mut();
        state.set_layout_max_advance(max_advance);
        indent_clone_line(state, &edges, 0, max_advance);
        let mut line = 0;
        while let Some(yield_data) = breaker.break_next() {
            if let YieldData::LineBreak(_) = yield_data {
                line += 1;
                indent_clone_line(breaker.state_mut(), &edges, line, max_advance);
            }
        }
        breaker.finish();
        let next = continued_clone_edges(nodes, layout, root, basis, scale);
        let is_settled = next.iter().enumerate().all(|(line, edge)| {
            (edge.opening - edges.get(line).map_or(0.0, |old| old.opening)).abs() < f32::EPSILON
        });
        edges = next;
        if is_settled {
            break;
        }
    }
    edges
}

fn continued_clone_edges(
    nodes: &crate::NodeTree,
    layout: &parley::layout::Layout<crate::node::TextBrush>,
    root: NodeId,
    basis: f32,
    scale: f32,
) -> Vec<CloneEdge> {
    let ends: Vec<(Option<NodeId>, Option<NodeId>)> = layout
        .lines()
        .map(|line| {
            let mut first = None;
            let mut last = None;
            for item in line.items() {
                let (start, end, is_box, node) = match item {
                    parley::PositionedLayoutItem::GlyphRun(run) => {
                        let range = run.text_range();
                        (range.start, range.end, false, Some(run.style().brush.id))
                    }
                    parley::PositionedLayoutItem::InlineBox(inline_box) => {
                        let node = nodes[NodeId::from_u64(inline_box.id)].parent;
                        (inline_box.index, inline_box.index, true, node)
                    }
                };
                let first_key = (start, !is_box);
                let last_key = (end, is_box);
                if first.is_none_or(|(key, _)| first_key < key) {
                    first = Some((first_key, node));
                }
                if last.is_none_or(|(key, _)| last_key >= key) {
                    last = Some((last_key, node));
                }
            }
            (
                first.and_then(|(_, node)| node),
                last.and_then(|(_, node)| node),
            )
        })
        .collect();
    let mut edges: Vec<CloneEdge> = layout
        .lines()
        .map(|line| {
            let metrics = line.metrics();
            CloneEdge {
                width: metrics.advance - metrics.hanging_advance + metrics.indent,
                is_rtl: line.is_rtl(),
                ..CloneEdge::default()
            }
        })
        .collect();
    for line in 1..ends.len() {
        let (Some(before), Some(after)) = (ends[line - 1].1, ends[line].0) else {
            continue;
        };
        let mut current = Some(before);
        while let Some(id) = current.filter(|id| *id != root) {
            let node = &nodes[id];
            current = node.parent;
            let Some(insets) = inline_clone_insets(node, basis) else {
                continue;
            };
            let mut inner = Some(after);
            while let Some(inner_id) = inner.filter(|inner_id| *inner_id != root) {
                if inner_id == id {
                    edges[line - 1].add_closing(insets.outer_end() * scale, insets.is_rtl);
                    edges[line].add_opening(insets.outer_start() * scale, insets.is_rtl);
                    break;
                }
                inner = nodes[inner_id].parent;
            }
        }
    }
    edges
}
