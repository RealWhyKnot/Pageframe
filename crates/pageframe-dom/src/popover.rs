use markup5ever::local_name;
use pageframe_traits::events::{DomEvent, DomEventData, PageframeToggleEvent};
use pageframe_traits::node_id::NodeId;
use style_dom::ElementState;

use crate::BaseDocument;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PopoverMode {
    Auto,
    Manual,
    Hint,
}

impl PopoverMode {
    fn parse(value: &str) -> Self {
        if value.is_empty() || value.eq_ignore_ascii_case("auto") {
            Self::Auto
        } else if value.eq_ignore_ascii_case("hint") {
            Self::Hint
        } else {
            Self::Manual
        }
    }

    fn light_dismisses(self) -> bool {
        matches!(self, Self::Auto | Self::Hint)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PopoverAction {
    Toggle,
    Show,
    Hide,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum BeforeToggle {
    Queue,
    Skip,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FocusReturn {
    Previous,
    Stay,
}

impl BaseDocument {
    #[must_use]
    pub fn popover_mode(&self, node_id: NodeId) -> Option<PopoverMode> {
        self.nodes
            .get(node_id)?
            .attr(local_name!("popover"))
            .map(PopoverMode::parse)
    }

    #[must_use]
    pub fn is_popover_open(&self, node_id: NodeId) -> bool {
        self.nodes
            .get(node_id)
            .is_some_and(|node| node.element_state().contains(ElementState::POPOVER_OPEN))
    }

    #[must_use]
    pub fn open_popovers(&self) -> Vec<NodeId> {
        self.top_layer
            .iter()
            .copied()
            .filter(|&id| self.is_popover_open(id))
            .collect()
    }

    pub fn queue_event(&mut self, event: DomEvent) {
        self.overlay.queued_events.push(event);
        self.shell_provider.request_redraw();
    }

    pub fn take_queued_events(&mut self) -> Vec<DomEvent> {
        std::mem::take(&mut self.overlay.queued_events)
    }

    #[must_use]
    pub fn has_queued_events(&self) -> bool {
        !self.overlay.queued_events.is_empty() || self.has_scroll_events()
    }

    pub fn show_popover(&mut self, node_id: NodeId, invoker: Option<NodeId>) -> bool {
        let Some(mode) = self.popover_mode(node_id) else {
            return false;
        };
        if self.is_popover_open(node_id)
            || self.is_modal(node_id)
            || !self
                .nodes
                .get(node_id)
                .is_some_and(|node| node.flags.is_in_document())
        {
            return false;
        }
        match mode {
            PopoverMode::Auto => {
                let ancestor = self.popover_ancestor(node_id, invoker);
                self.hide_popovers_above(ancestor, FocusReturn::Stay);
            }
            PopoverMode::Hint => self.hide_unrelated_hints(node_id, invoker),
            PopoverMode::Manual => {}
        }
        if !self.push_top_layer(node_id) {
            return false;
        }
        if let Some(invoker) = invoker {
            self.overlay.popover_invokers.insert(node_id, invoker);
        }
        if let Some(focus) = self.focus_node_id {
            self.overlay.popover_focus_return.insert(node_id, focus);
        }
        self.set_top_layer_state(node_id, ElementState::POPOVER_OPEN, true);
        if let Some(target) = self.autofocus_target(node_id) {
            self.set_focus_to(target);
        }
        self.queue_event(DomEvent::new(
            node_id,
            DomEventData::Toggle(PageframeToggleEvent::opening()),
        ));
        true
    }

    pub fn hide_popover(&mut self, node_id: NodeId, focus: FocusReturn) -> bool {
        self.hide_popover_with(node_id, focus, BeforeToggle::Queue)
    }

    pub fn hide_popover_from_script(&mut self, node_id: NodeId) -> bool {
        self.hide_popover_with(node_id, FocusReturn::Previous, BeforeToggle::Skip)
    }

    fn hide_popover_with(
        &mut self,
        node_id: NodeId,
        focus: FocusReturn,
        before: BeforeToggle,
    ) -> bool {
        if !self.is_popover_open(node_id) {
            return false;
        }
        if self
            .popover_mode(node_id)
            .is_some_and(PopoverMode::light_dismisses)
        {
            self.hide_popovers_above(Some(node_id), focus);
        }
        let previous = self.overlay.popover_focus_return.get(&node_id).copied();
        let focus_inside = self
            .focus_node_id
            .is_some_and(|id| self.is_inclusive_ancestor(node_id, id));
        if before == BeforeToggle::Queue {
            let mut closing = DomEvent::new(
                node_id,
                DomEventData::BeforeToggle(PageframeToggleEvent::closing()),
            );
            closing.cancelable = false;
            self.queue_event(closing);
        }
        self.remove_from_top_layer(node_id);
        if focus_inside {
            match previous.filter(|&id| focus == FocusReturn::Previous && self.can_refocus(id)) {
                Some(previous) => {
                    self.set_focus_to(previous);
                }
                None => self.clear_focus(),
            }
        }
        self.queue_event(DomEvent::new(
            node_id,
            DomEventData::Toggle(PageframeToggleEvent::closing()),
        ));
        true
    }

    pub fn toggle_popover(&mut self, node_id: NodeId, invoker: Option<NodeId>) -> bool {
        if self.is_popover_open(node_id) {
            self.hide_popover(node_id, FocusReturn::Previous)
        } else {
            self.request_popover(node_id, invoker)
        }
    }

    pub fn request_popover(&mut self, node_id: NodeId, invoker: Option<NodeId>) -> bool {
        if self.popover_mode(node_id).is_none() || self.is_popover_open(node_id) {
            return false;
        }
        if let Some(invoker) = invoker {
            self.overlay.popover_invokers.insert(node_id, invoker);
        }
        self.queue_event(DomEvent::new(
            node_id,
            DomEventData::BeforeToggle(PageframeToggleEvent::opening()),
        ));
        true
    }

    pub(crate) fn run_popover_action(
        &mut self,
        node_id: NodeId,
        action: PopoverAction,
        invoker: NodeId,
    ) -> bool {
        let open = self.is_popover_open(node_id);
        match action {
            PopoverAction::Toggle | PopoverAction::Hide if open => {
                self.hide_popover(node_id, FocusReturn::Previous)
            }
            PopoverAction::Toggle | PopoverAction::Show if !open => {
                self.request_popover(node_id, Some(invoker))
            }
            PopoverAction::Toggle | PopoverAction::Show | PopoverAction::Hide => false,
        }
    }

    pub(crate) fn finish_popover_request(&mut self, node_id: NodeId) {
        let invoker = self.overlay.popover_invokers.get(&node_id).copied();
        if !self.show_popover(node_id, invoker) {
            self.overlay.popover_invokers.remove(&node_id);
        }
    }

    pub(crate) fn popover_pointer_down(&mut self, target: Option<NodeId>) {
        self.overlay.popover_pointerdown = Some(crate::overlay::PopoverPress {
            popover: target.and_then(|id| self.topmost_clicked_popover(id)),
        });
    }

    pub(crate) fn popover_pointer_up(&mut self, target: Option<NodeId>) {
        let Some(down) = self.overlay.popover_pointerdown.take() else {
            return;
        };
        let up = target.and_then(|id| self.topmost_clicked_popover(id));
        if down.popover == up {
            self.hide_popovers_above(up, FocusReturn::Stay);
        }
    }

    pub(crate) fn handle_escape(&mut self) -> bool {
        let control_open = self
            .focus_node_id
            .and_then(|id| self.nodes.get(id))
            .is_some_and(|node| {
                node.element_state().contains(ElementState::OPEN)
                    && node.element_data().is_some_and(|element| {
                        element.name.local == local_name!("select")
                            || matches!(
                                element.special_data,
                                crate::node::SpecialElementData::DateField(_)
                            )
                    })
            });
        if control_open {
            return false;
        }
        if self.dismiss_topmost_popover() {
            return true;
        }
        match self.active_modal() {
            Some(modal) if self.top_layer_top() == Some(modal) => self.request_close_dialog(modal),
            _ => false,
        }
    }

    pub(crate) fn dismiss_topmost_popover(&mut self) -> bool {
        let Some(top) = self.top_layer_top() else {
            return false;
        };
        let dismissable = self.is_popover_open(top)
            && self
                .popover_mode(top)
                .is_some_and(PopoverMode::light_dismisses);
        dismissable && self.hide_popover(top, FocusReturn::Previous)
    }

    fn hide_popovers_above(&mut self, endpoint: Option<NodeId>, focus: FocusReturn) {
        let endpoint = endpoint.filter(|id| self.light_dismiss_stack().contains(id));
        loop {
            let Some(top) = self.light_dismiss_stack().last().copied() else {
                return;
            };
            if Some(top) == endpoint {
                return;
            }
            if !self.hide_popover(top, focus) {
                return;
            }
        }
    }

    fn hide_unrelated_hints(&mut self, node_id: NodeId, invoker: Option<NodeId>) {
        let related = |doc: &Self, hint: NodeId| {
            doc.is_inclusive_ancestor(hint, node_id)
                || invoker.is_some_and(|id| doc.is_inclusive_ancestor(hint, id))
        };
        let hints: Vec<NodeId> = self
            .light_dismiss_stack()
            .into_iter()
            .filter(|&id| self.popover_mode(id) == Some(PopoverMode::Hint) && !related(self, id))
            .collect();
        for hint in hints.into_iter().rev() {
            self.hide_popover(hint, FocusReturn::Stay);
        }
    }

    fn light_dismiss_stack(&self) -> Vec<NodeId> {
        self.top_layer
            .iter()
            .copied()
            .filter(|&id| {
                self.is_popover_open(id)
                    && self
                        .popover_mode(id)
                        .is_some_and(PopoverMode::light_dismisses)
            })
            .collect()
    }

    fn stack_rank(&self, node_id: NodeId) -> Option<usize> {
        self.light_dismiss_stack()
            .iter()
            .position(|&id| id == node_id)
    }

    fn higher_in_stack(&self, first: Option<NodeId>, second: Option<NodeId>) -> Option<NodeId> {
        match (first, second) {
            (Some(one), Some(two)) => {
                if self.stack_rank(two) > self.stack_rank(one) {
                    Some(two)
                } else {
                    Some(one)
                }
            }
            (one, two) => one.or(two),
        }
    }

    fn popover_ancestor(&self, node_id: NodeId, invoker: Option<NodeId>) -> Option<NodeId> {
        let parent = self.nodes.get(node_id).and_then(|node| node.parent);
        let from_parent = parent.and_then(|id| self.nearest_open_popover(id));
        let from_invoker = invoker.and_then(|id| self.nearest_open_popover(id));
        self.higher_in_stack(from_parent, from_invoker)
    }

    fn topmost_clicked_popover(&self, target: NodeId) -> Option<NodeId> {
        let clicked = self.nearest_open_popover(target);
        let invoked = self.nearest_invoked_popover(target);
        self.higher_in_stack(clicked, invoked)
    }

    fn nearest_open_popover(&self, start: NodeId) -> Option<NodeId> {
        let mut current = Some(start);
        while let Some(id) = current {
            if self.is_popover_open(id)
                && self
                    .popover_mode(id)
                    .is_some_and(PopoverMode::light_dismisses)
            {
                return Some(id);
            }
            current = self.nodes.get(id).and_then(|node| node.parent);
        }
        None
    }

    fn nearest_invoked_popover(&self, start: NodeId) -> Option<NodeId> {
        let mut current = Some(start);
        while let Some(id) = current {
            if let Some(target) = self.popover_target_of(id)
                && self.is_popover_open(target)
            {
                return Some(target);
            }
            current = self.nodes.get(id).and_then(|node| node.parent);
        }
        None
    }

    fn can_refocus(&self, node_id: NodeId) -> bool {
        self.nodes.get(node_id).is_some_and(|node| {
            node.flags.is_in_document() && node.is_focussable() && !self.is_inert(node_id)
        })
    }

    pub(crate) fn autofocus_target(&self, root: NodeId) -> Option<NodeId> {
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let node = self.nodes.get(id)?;
            if node.attr(local_name!("autofocus")).is_some() && node.is_focussable() {
                return Some(id);
            }
            stack.extend(node.children.iter().rev().copied());
        }
        None
    }
}
