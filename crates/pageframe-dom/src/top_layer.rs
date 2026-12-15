use markup5ever::{LocalName, local_name};
use num_traits::ToPrimitive;
use pageframe_traits::events::HitResult;
use pageframe_traits::node_id::NodeId;
use std::collections::HashMap;
use style::properties::ComputedValues;
use style::selector_parser::PseudoElement;
use style::servo_arc::Arc as ServoArc;
use style::shared_lock::StylesheetGuards;
use style::stylist::RuleInclusion;
use style_dom::ElementState;
use taffy::{
    AvailableSpace, AxisStaticEdge, AxisStaticPosition, ContainingBlockClaims, CoreStyle,
    LayoutPartialTree, OofCandidate, OofPositioningArea, RoundTree,
};

use crate::BaseDocument;
use crate::layout::LayoutPassState;
use crate::layout::damage::ALL_DAMAGE;
use crate::node::{Node, NodeFlags, OverflowControl};
use crate::{dom_node_id, taffy_node_id};

impl BaseDocument {
    pub fn top_layer(&self) -> &[NodeId] {
        &self.top_layer
    }

    pub fn active_modal(&self) -> Option<NodeId> {
        self.top_layer
            .iter()
            .rev()
            .copied()
            .find(|&id| self.is_modal(id))
    }

    pub fn is_modal(&self, node_id: NodeId) -> bool {
        self.nodes
            .get(node_id)
            .is_some_and(|node| node.element_state().contains(ElementState::MODAL))
    }

    pub fn top_layer_top(&self) -> Option<NodeId> {
        self.top_layer.last().copied()
    }

    fn is_above_active_modal(&self, node_id: NodeId) -> bool {
        let Some(modal) = self.active_modal() else {
            return false;
        };
        let rank = |id: NodeId| self.top_layer.iter().position(|&entry| entry == id);
        rank(node_id)
            .zip(rank(modal))
            .is_some_and(|(node, modal)| node > modal)
    }

    pub(crate) fn top_layer_attribute_removed(&mut self, node_id: NodeId, name: &LocalName) {
        if *name == local_name!("open") && self.is_modal(node_id) {
            self.remove_from_top_layer(node_id);
        }
        if *name == local_name!("popover") {
            self.hide_popover(node_id, crate::FocusReturn::Stay);
        }
    }

    pub(crate) fn push_top_layer(&mut self, node_id: NodeId) -> bool {
        let Some(node) = self.nodes.get(node_id) else {
            return false;
        };
        if !node.is_element() || !node.flags.is_in_document() {
            return false;
        }
        self.top_layer.retain(|&id| id != node_id);
        self.top_layer.push(node_id);
        self.nodes[node_id].flags.insert(NodeFlags::IN_TOP_LAYER);
        self.resolve_dirty = true;
        true
    }

    pub fn is_in_top_layer(&self, node_id: NodeId) -> bool {
        self.nodes
            .get(node_id)
            .is_some_and(|node| node.flags.is_in_top_layer())
    }

    pub fn set_dialog_modal(&mut self, node_id: NodeId, modal: bool) -> bool {
        if !modal {
            return self.remove_from_top_layer(node_id);
        }
        if !self.push_top_layer(node_id) {
            return false;
        }
        match self.focus_node_id {
            Some(focus) if focus != node_id => {
                self.modal_openers.insert(node_id, focus);
            }
            _ => {
                self.modal_openers.remove(&node_id);
            }
        }
        self.set_top_layer_state(node_id, ElementState::MODAL, true);
        true
    }

    pub(crate) fn remove_from_top_layer(&mut self, node_id: NodeId) -> bool {
        let Some(index) = self.top_layer.iter().position(|&id| id == node_id) else {
            return false;
        };
        self.top_layer.remove(index);
        self.backdrop_styles.remove(&node_id);
        self.modal_openers.remove(&node_id);
        if let Some(node) = self.nodes.get_mut(node_id) {
            node.flags.remove(NodeFlags::IN_TOP_LAYER);
        }
        self.unhoist(node_id);
        self.set_top_layer_state(
            node_id,
            ElementState::MODAL | ElementState::POPOVER_OPEN,
            false,
        );
        self.overlay.popover_invokers.remove(&node_id);
        self.overlay.popover_focus_return.remove(&node_id);
        self.resolve_dirty = true;
        true
    }

    fn unhoist(&mut self, node_id: NodeId) {
        let Some(containing_block) = self
            .nodes
            .get_mut(node_id)
            .and_then(crate::Node::take_oof_containing_block)
        else {
            return;
        };
        if let Some(containing_block) = self.nodes.get_mut(containing_block) {
            if let Some(tree) = containing_block.try_box_tree_mut() {
                tree.hoisted_children.retain(|&child| child != node_id);
            }
            containing_block.insert_damage(ALL_DAMAGE);
            containing_block.mark_ancestors_dirty();
        }
    }

    pub(crate) fn remove_detached_modal(&mut self, node_id: NodeId) -> Option<NodeId> {
        let opener = self.modal_openers.get(&node_id).copied();
        self.remove_from_top_layer(node_id)
            .then_some(opener)
            .flatten()
    }

    pub(crate) fn restore_modal_opener(&mut self, opener: NodeId) {
        let focus_lost = self.focus_node_id.is_none_or(|id| {
            self.nodes
                .get(id)
                .is_none_or(|node| !node.flags.is_in_document())
        });
        let usable = self.nodes.get(opener).is_some_and(|node| {
            node.flags.is_in_document() && node.is_element() && node.is_focussable()
        });
        if focus_lost && usable {
            self.set_focus_to(opener);
        }
    }

    pub(crate) fn set_top_layer_state(&mut self, node_id: NodeId, state: ElementState, on: bool) {
        let Some(node) = self.nodes.get(node_id) else {
            return;
        };
        let in_document = node.flags.is_in_document();
        let parent = node.parent;
        let apply = |node: &mut Node| {
            if let Some(element) = node.element_data_mut() {
                element.element_state.set(state, on);
            }
            node.insert_damage(ALL_DAMAGE);
            node.mark_ancestors_dirty();
        };
        if in_document {
            self.snapshot_node_and(node_id, state, apply);
            if let Some(parent) = parent.and_then(|id| self.nodes.get_mut(id)) {
                parent.insert_damage(ALL_DAMAGE);
            }
        } else {
            apply(&mut self.nodes[node_id]);
        }
        self.shell_provider.request_redraw();
    }

    pub fn is_inert(&self, node_id: NodeId) -> bool {
        let modal = self.active_modal();
        let mut current = Some(node_id);
        while let Some(id) = current {
            let Some(node) = self.get_node(id) else {
                return true;
            };
            if node.has_inert_attribute() {
                return true;
            }
            if Some(id) == modal || self.is_above_active_modal(id) {
                return false;
            }
            current = node.parent;
        }
        modal.is_some()
    }

    pub(crate) fn is_sequentially_focusable(&self, node: &Node) -> bool {
        node.is_focussable() && self.can_retain_focus(node.id)
    }

    pub(crate) fn can_retain_focus(&self, id: NodeId) -> bool {
        !self.nodes[id].is_disabled()
            && !self.is_inert(id)
            && self.check_visibility(
                id,
                crate::VisibilityCheck {
                    visibility_css: true,
                    opacity: false,
                },
            )
    }

    pub(crate) fn has_focus_in_modal(&self) -> bool {
        self.active_modal().is_some() && self.focus_node_id.is_some_and(|id| !self.is_inert(id))
    }

    pub(crate) fn is_inclusive_ancestor(&self, ancestor: NodeId, node_id: NodeId) -> bool {
        let mut current = Some(node_id);
        while let Some(id) = current {
            if id == ancestor {
                return true;
            }
            current = self.nodes.get(id).and_then(|node| node.parent);
        }
        false
    }

    pub fn backdrop_style(&self, node_id: NodeId) -> Option<&ServoArc<ComputedValues>> {
        self.backdrop_styles.get(&node_id)
    }

    pub fn top_layer_origin(&self, node_id: NodeId) -> taffy::Point<f32> {
        let Some(node) = self.nodes.get(node_id) else {
            return taffy::Point::ZERO;
        };
        let Some(containing_block) = node.containing_block().and_then(|id| self.nodes.get(id))
        else {
            return taffy::Point::ZERO;
        };
        let origin = containing_block.absolute_position(0.0, 0.0);
        let is_viewport_fixed = node.taffy_position() == taffy::Position::Fixed
            && containing_block.containing_block().is_none();
        let shift = if is_viewport_fixed {
            *containing_block.scroll_offset()
        } else {
            let scroll = self.viewport_scroll();
            crate::Point {
                x: -scroll.x,
                y: -scroll.y,
            }
        };
        taffy::Point {
            x: origin.x + shift.x.to_f32().unwrap_or(0.0),
            y: origin.y + shift.y.to_f32().unwrap_or(0.0),
        }
    }

    pub(crate) fn hit_top_layer(
        &self,
        x_pos: f32,
        y_pos: f32,
        control: &mut Option<OverflowControl>,
    ) -> Option<HitResult> {
        let modal = self.active_modal();
        for &id in self.top_layer.iter().rev() {
            let Some(node) = self.nodes.get(id) else {
                continue;
            };
            if matches!(node.taffy_display(), taffy::Display::None) && Some(id) != modal {
                continue;
            }
            let (local_x, local_y) = self.top_layer_local(id, x_pos, y_pos);
            let hit = node.hit_inner(local_x, local_y, self.viewport().scale_f64(), control);
            if hit.is_some() {
                return hit;
            }
            if Some(id) == modal {
                let location = node.final_layout().location;
                return Some(HitResult {
                    node_id: id,
                    x: local_x - location.x,
                    y: local_y - location.y,
                    is_text: false,
                });
            }
        }
        None
    }

    fn top_layer_local(&self, node_id: NodeId, x_pos: f32, y_pos: f32) -> (f32, f32) {
        let scroll = self.viewport_scroll();
        let origin = self.top_layer_origin(node_id);
        (
            x_pos - scroll.x.to_f32().unwrap_or(0.0) - origin.x,
            y_pos - scroll.y.to_f32().unwrap_or(0.0) - origin.y,
        )
    }

    pub(crate) fn refresh_top_layer(&mut self) {
        if self.top_layer.is_empty() && self.backdrop_styles.is_empty() {
            return;
        }
        let stale: Vec<NodeId> = self
            .top_layer
            .iter()
            .copied()
            .filter(|&id| {
                self.nodes
                    .get(id)
                    .is_none_or(|node| !node.flags.is_in_document())
            })
            .collect();
        for id in stale {
            self.remove_from_top_layer(id);
        }
        let mut styles = HashMap::new();
        {
            let guard = self.guard.read();
            for &id in &self.top_layer {
                let node = &self.nodes[id];
                let Some(primary) = node.primary_styles() else {
                    continue;
                };
                let backdrop = self.stylist.lazily_compute_pseudo_element_style(
                    &StylesheetGuards::same(&guard),
                    node,
                    &PseudoElement::Backdrop,
                    RuleInclusion::All,
                    &primary,
                    true,
                    None,
                );
                if let Some(backdrop) = backdrop {
                    styles.insert(id, backdrop);
                }
            }
        }
        self.backdrop_styles = styles;
    }
}

pub(crate) fn place_top_layer_in_viewport(
    state: &mut LayoutPassState<'_>,
    root: taffy::NodeId,
    available_space: taffy::Size<AvailableSpace>,
) {
    let root_id = dom_node_id(root);
    let pending: Vec<NodeId> = state
        .top_layer
        .iter()
        .copied()
        .filter(|&id| {
            state.nodes.get(id).is_some_and(|node| {
                node.taffy_position() == taffy::Position::Fixed
                    && node
                        .oof_containing_block()
                        .is_some_and(|containing_block| containing_block != root_id)
            })
        })
        .collect();
    if pending.is_empty() {
        return;
    }

    let layout = state.get_unrounded_layout(root);
    let direction = state.get_core_container_style(root).direction();
    let icb = available_space.into_options();
    let inset_width = layout.border.left + layout.border.right + layout.scrollbar_size.width;
    let inset_height = layout.border.top + layout.border.bottom + layout.scrollbar_size.height;
    let (width, offset_x) = match icb.width {
        Some(width) => (
            (width - layout.scrollbar_size.width).max(0.0),
            -layout.location.x,
        ),
        None => (layout.size.width - inset_width, layout.border.left),
    };
    let (height, offset_y) = match icb.height {
        Some(height) => (
            (height - layout.scrollbar_size.height).max(0.0),
            -layout.location.y,
        ),
        None => (layout.size.height - inset_height, layout.border.top),
    };
    let area = OofPositioningArea {
        size: taffy::Size { width, height },
        offset: taffy::Point {
            x: offset_x,
            y: offset_y,
        },
    };

    for id in pending {
        let node = taffy_node_id(id);
        let candidate = OofCandidate {
            node,
            order: state.get_unrounded_layout(node).order,
            position: taffy::Position::Fixed,
            static_position: taffy::Point {
                x: AxisStaticPosition::from_edge(0.0, AxisStaticEdge::Start),
                y: AxisStaticPosition::from_edge(0.0, AxisStaticEdge::Start),
            },
        };
        taffy::compute_oof_layout_for_area(
            &mut *state,
            root,
            &[candidate],
            area,
            direction,
            ContainingBlockClaims::ALL,
        );
        if let Some(previous) = state.nodes[id].oof_containing_block()
            && let Some(previous) = state.nodes.get_mut(previous)
            && let Some(tree) = previous.try_box_tree_mut()
        {
            tree.hoisted_children.retain(|&child| child != id);
        }
        let hoisted = state.nodes[root_id].hoisted_children_mut();
        if !hoisted.contains(&id) {
            hoisted.push(id);
        }
        state.nodes[id].set_oof_containing_block(Some(root_id));
    }
}
