use pageframe_traits::node_id::NodeId;
use taffy::{CoreStyle as _, LayoutOutput, LayoutPartialTree as _, Overflow};

use super::LayoutPassState;
use super::cache::RecordedLayouts;
use crate::node::NodeKind;
use crate::{BaseDocument, taffy_node_id};

pub(crate) struct RelayoutBoundary {
    node: NodeId,
    recorded: RecordedLayouts,
}

impl BaseDocument {
    pub(crate) fn keep_relayout_boundary(&mut self, node_id: NodeId) -> bool {
        if !self.incremental_layout || !self.has_resolved_once {
            return false;
        }
        let node = &self.nodes[node_id];
        if !node.is_element() || !self.placer_keeps_its_layout(node_id) {
            return false;
        }
        if self.an_ancestor_reads_inside(node_id)
            || node.has_limit_keywords()
            || self.nodes.shared_tracks.is_adopting(node_id)
        {
            return false;
        }
        let Some(recorded) = node.layout_data().cache.recorded_layouts() else {
            return false;
        };
        self.scratch.relayout_boundaries.push(RelayoutBoundary {
            node: node_id,
            recorded,
        });
        true
    }

    pub(super) fn placer_of(&self, node_id: NodeId) -> Option<NodeId> {
        let node = self.nodes.get(node_id)?;
        if node.is_out_of_flow() {
            node.oof_containing_block()
        } else {
            node.layout_parent.get()
        }
    }

    fn placer_keeps_its_layout(&self, node_id: NodeId) -> bool {
        self.placer_of(node_id)
            .and_then(|placer| self.nodes.get(placer))
            .is_some_and(|placer| {
                placer.data.kind() != NodeKind::Document
                    && placer.layout_data().cache.has_final_entry()
            })
    }

    fn an_ancestor_reads_inside(&self, node_id: NodeId) -> bool {
        let mut current = Some(node_id);
        while let Some(node) = current.and_then(|id| self.nodes.get(id)) {
            if node.is_ruby_box() {
                return true;
            }
            if let Some(style) = node.primary_styles()
                && (style.writing_mode.is_vertical()
                    || style.get_column().is_multicol()
                    || crate::util::max_clamped_lines(&style).is_some())
            {
                return true;
            }
            current = node.parent;
        }
        false
    }

    pub(super) fn invalidate_layout_above(&mut self, node_id: NodeId) {
        let mut current = Some(node_id);
        while let Some(id) = current {
            let Some(node) = self.nodes.get_mut(id) else {
                break;
            };
            if id != node_id {
                node.invalidate_layout_cache();
            }
            current = node.parent;
            let mut wrapper = node.layout_parent.get();
            while let Some(ancestor) = wrapper.and_then(|id| self.nodes.get_mut(id)) {
                if !ancestor.is_anonymous() {
                    break;
                }
                ancestor.invalidate_layout_cache();
                wrapper = ancestor.layout_parent.get();
            }
        }
    }
}

fn overflow_seen_from_outside(
    output: &LayoutOutput,
    border: taffy::Rect<f32>,
    overflow: taffy::Point<Overflow>,
) -> taffy::Rect<f32> {
    let rect = output.scrollable_overflow_rect.rect();
    let size = output.size;
    let (start_x, end_x) = if overflow.x == Overflow::Visible {
        (
            (rect.left + border.left).min(0.0),
            (rect.right + border.left).max(size.width),
        )
    } else {
        (0.0, size.width)
    };
    let (start_y, end_y) = if overflow.y == Overflow::Visible {
        (
            (rect.top + border.top).min(0.0),
            (rect.bottom + border.top).max(size.height),
        )
    } else {
        (0.0, size.height)
    };
    taffy::Rect {
        left: start_x,
        right: end_x,
        top: start_y,
        bottom: end_y,
    }
}

impl LayoutPassState<'_> {
    fn keeps_its_place(&mut self, boundary: &RelayoutBoundary) -> bool {
        let node_id = taffy_node_id(boundary.node);
        let recorded = &boundary.recorded.final_output;
        let output = self.compute_child_layout(node_id, boundary.recorded.final_input);
        if output == *recorded {
            return true;
        }
        let mut inside = output.clone();
        inside.scrollable_overflow_rect = recorded.scrollable_overflow_rect;
        let node = &self.nodes[boundary.node];
        let overflow = node.layout_style().overflow();
        let border = node.layout_data().unrounded_layout.border;
        let scrolls = overflow.x.is_scroll_container() || overflow.y.is_scroll_container();
        let same = inside == *recorded
            && output.scrollable_overflow_rect.is_reversed()
                == recorded.scrollable_overflow_rect.is_reversed()
            && (scrolls
                || overflow_seen_from_outside(&output, border, overflow)
                    == overflow_seen_from_outside(recorded, border, overflow));
        if same {
            self.node_from_id_mut(node_id)
                .unrounded_layout_mut()
                .scrollable_overflow_rect = output.scrollable_overflow_rect;
        }
        same
    }

    pub(crate) fn settle_relayout_boundaries(&mut self) {
        let boundaries = std::mem::take(&mut self.doc.scratch.relayout_boundaries);
        for boundary in &boundaries {
            if !self.replays_the_same(boundary) {
                self.doc.invalidate_layout_above(boundary.node);
            }
        }
    }

    fn replays_the_same(&mut self, boundary: &RelayoutBoundary) -> bool {
        if !self.doc.placer_keeps_its_layout(boundary.node) {
            return false;
        }
        #[cfg(feature = "writing-mode")]
        if let Some(placer) = self.doc.placer_of(boundary.node) {
            self.layout_wm = self.layout_wm_of(placer);
            self.current_align_axis_is_inline = self.nodes[placer].is_column_flex_container();
        }
        self.settling = Some(boundary.node);
        let node_id = taffy_node_id(boundary.node);
        let recorded = &boundary.recorded;
        let same = recorded
            .measures
            .iter()
            .all(|(input, size)| self.compute_child_layout(node_id, *input).size == *size)
            && self.keeps_its_place(boundary);
        self.settling = None;
        #[cfg(feature = "writing-mode")]
        {
            self.current_align_axis_is_inline = false;
        }
        same
    }
}
