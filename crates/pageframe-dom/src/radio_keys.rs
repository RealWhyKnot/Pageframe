use std::collections::HashMap;

use keyboard_types::{Key, Modifiers, NamedKey};
use markup5ever::local_name;
use pageframe_traits::events::{DomEvent, PageframeKeyEvent};
use pageframe_traits::node_id::NodeId;
use style_dom::ElementState;
use stylo_taffy::CopyStyleGetters as _;

use crate::events::generate_focus_events;
use crate::form_validation::{RadioGroupKey, is_radio_input};
use crate::traversal::TreeTraverser;
use crate::{BaseDocument, Node, ScrollBehavior, ScrollLogicalPosition};

#[derive(Clone, Copy)]
enum GroupStop {
    Only(Option<NodeId>),
    Every,
}

pub(crate) struct TabStops {
    is_backwards: bool,
    groups: HashMap<RadioGroupKey, GroupStop>,
}

impl TabStops {
    pub(crate) fn new(is_backwards: bool) -> Self {
        Self {
            is_backwards,
            groups: HashMap::new(),
        }
    }
}

impl BaseDocument {
    pub(crate) fn is_tab_stop(&self, node: &Node, stops: &mut TabStops) -> bool {
        if !self.is_sequentially_focusable(node) {
            return false;
        }
        let Some(key) = self.radio_group_key(node.id) else {
            return true;
        };
        let is_backwards = stops.is_backwards;
        let stop = *stops
            .groups
            .entry(key)
            .or_insert_with(|| self.group_stop(node.id, is_backwards));
        match stop {
            GroupStop::Only(id) => id == Some(node.id),
            GroupStop::Every => true,
        }
    }

    fn group_stop(&self, member_id: NodeId, is_backwards: bool) -> GroupStop {
        let group = self.radio_group(member_id);
        let takes_focus = |id: &NodeId| self.is_sequentially_focusable(&self.nodes[*id]);
        let checked = group.iter().copied().find(|&id| {
            self.nodes[id]
                .element_data()
                .is_some_and(|element| element.element_state.contains(ElementState::CHECKED))
        });
        match checked {
            Some(checked) if takes_focus(&checked) => GroupStop::Only(Some(checked)),
            None if is_backwards => {
                if self.focus_node_id.is_some_and(|id| group.contains(&id)) {
                    GroupStop::Only(None)
                } else {
                    GroupStop::Every
                }
            }
            _ => GroupStop::Only(group.into_iter().find(takes_focus)),
        }
    }

    fn radio_after(&self, node_id: NodeId, is_forward: bool) -> Option<NodeId> {
        let name_of = |id: NodeId| {
            self.nodes[id]
                .element_data()
                .filter(|element| is_radio_input(element))
                .map(|element| element.attr(local_name!("name")).unwrap_or_default())
        };
        let name = name_of(node_id)?;
        let owner = self.form_owner(node_id);
        let peers: Vec<NodeId> = TreeTraverser::new_with_root(self, self.tree_root(node_id))
            .filter(|&id| {
                id == node_id
                    || (name_of(id) == Some(name)
                        && self.form_owner(id) == owner
                        && self.can_retain_focus(id))
            })
            .collect();
        let index = peers.iter().position(|&id| id == node_id)?;
        let step = if is_forward { 1 } else { peers.len() - 1 };
        let next = peers[(index + step) % peers.len()];
        (next != node_id).then_some(next)
    }

    pub(crate) fn radio_key(
        &mut self,
        target: NodeId,
        event: &PageframeKeyEvent,
        dispatch_event: &mut dyn FnMut(DomEvent),
    ) -> bool {
        if self.focus_node_id != Some(target)
            || !event.state.is_pressed()
            || event
                .modifiers
                .intersects(Modifiers::CONTROL | Modifiers::META | Modifiers::ALT)
            || self.nodes[target].is_disabled()
        {
            return false;
        }
        let is_rtl = self.nodes[target].primary_styles().is_some_and(|style| {
            style.clone_direction() == style::computed_values::direction::T::Rtl
        });
        let is_forward = match event.key {
            Key::Named(NamedKey::ArrowDown) => true,
            Key::Named(NamedKey::ArrowUp) => false,
            Key::Named(NamedKey::ArrowRight) => !is_rtl,
            Key::Named(NamedKey::ArrowLeft) => is_rtl,
            _ => return false,
        };
        let Some(next) = self.radio_after(target, is_forward) else {
            return false;
        };
        generate_focus_events(
            self,
            &mut |doc| {
                doc.set_focus_to(next);
                doc.scroll_into_view(
                    next,
                    ScrollBehavior::Auto,
                    ScrollLogicalPosition::CenterIfHidden,
                    ScrollLogicalPosition::CenterIfHidden,
                );
            },
            dispatch_event,
        );
        dispatch_event(DomEvent::new(
            next,
            self.nodes[next].synthetic_click_event(event.modifiers),
        ));
        true
    }
}
