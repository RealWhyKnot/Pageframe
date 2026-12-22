use crate::Document;
use crate::events::DragMode;
use pageframe_traits::events::{
    DomEvent, DomEventData, EventState, PageframeDragEvent, PageframePointerEvent,
    PageframePointerId, Point, PointerCoords, UiEvent,
};
use pageframe_traits::node_id::NodeId;
use std::collections::VecDeque;

pub trait EventHandler {
    fn handle_event(
        &mut self,
        chain: &[NodeId],
        event: &mut DomEvent,
        doc: &mut dyn Document,
        event_state: &mut EventState,
    );
}

pub struct NoopEventHandler;
impl EventHandler for NoopEventHandler {
    fn handle_event(
        &mut self,
        _chain: &[NodeId],
        _event: &mut DomEvent,
        _doc: &mut dyn Document,
        _event_state: &mut EventState,
    ) {
        // Do nothing
    }
}

pub struct EventDriver<'doc, Handler: EventHandler> {
    doc: &'doc mut dyn Document,
    handler: Handler,
    queue: VecDeque<DomEvent>,
}

impl<'doc, Handler: EventHandler> EventDriver<'doc, Handler> {
    pub fn new(doc: &'doc mut dyn Document, handler: Handler) -> Self {
        EventDriver {
            doc,
            handler,
            queue: VecDeque::with_capacity(4),
        }
    }

    pub fn handle_pointer_move(&mut self, event: &PageframePointerEvent) -> Option<NodeId> {
        let mut doc = self.doc.inner_mut();

        let prev_hover_node_id = doc.hover_node_id;
        let changed = doc.set_hover_to(event.page_x(), event.page_y());
        let hover_node_id = doc.hover_node_id;
        doc.update_tooltip(event.client_x(), event.client_y());

        drop(doc);

        if !changed {
            return prev_hover_node_id;
        }

        self.dispatch_hover_change(prev_hover_node_id, hover_node_id, event);

        self.doc.inner().hover_node_id
    }

    /// End hover when the pointer leaves the document, dispatching out/leave
    /// events to the previously hovered chain
    pub fn handle_pointer_leave(&mut self, event: &PageframePointerEvent) {
        let mut doc = self.doc.inner_mut();
        let prev_hover_node_id = doc.hover_node_id;
        doc.clear_hover();
        doc.clear_tooltip();
        drop(doc);

        self.dispatch_hover_change(prev_hover_node_id, None, event);
    }

    fn dispatch_hover_change(
        &mut self,
        prev_hover_node_id: Option<NodeId>,
        hover_node_id: Option<NodeId>,
        event: &PageframePointerEvent,
    ) {
        let doc = self.doc.inner();
        let mut old_chain = prev_hover_node_id.map_or_default(|id| doc.node_chain(id));
        let mut new_chain = hover_node_id.map_or_default(|id| doc.node_chain(id));
        old_chain.reverse();
        new_chain.reverse();

        // Find the difference in the node chain of the last hovered objected and the newest
        let old_len = old_chain.len();
        let new_len = new_chain.len();

        let first_difference_index = old_chain
            .iter()
            .zip(&new_chain)
            .position(|(old, new)| old != new)
            .unwrap_or_else(|| old_len.min(new_len));

        drop(doc);

        let is_mouse = event.is_mouse();

        if let Some(target) = prev_hover_node_id {
            self.handle_dom_event(DomEvent::new(
                target,
                DomEventData::PointerOut(event.clone()),
            ));
            if is_mouse {
                self.handle_dom_event(DomEvent::new(target, DomEventData::MouseOut(event.clone())));
            }

            // Send an mouseleave event to all old elements on the chain
            for node_id in old_chain.get(first_difference_index..).unwrap_or(&[]) {
                self.handle_dom_event(DomEvent::new(
                    *node_id,
                    DomEventData::PointerLeave(event.clone()),
                ));
                if is_mouse {
                    self.handle_dom_event(DomEvent::new(
                        *node_id,
                        DomEventData::MouseLeave(event.clone()),
                    ));
                }
            }
        }

        if let Some(target) = hover_node_id {
            self.handle_dom_event(DomEvent::new(
                target,
                DomEventData::PointerOver(event.clone()),
            ));

            if is_mouse {
                self.handle_dom_event(DomEvent::new(
                    target,
                    DomEventData::MouseOver(event.clone()),
                ));
            }

            // Send an mouseenter event to all new elements on the chain
            for node_id in new_chain.get(first_difference_index..).unwrap_or(&[]) {
                self.handle_dom_event(DomEvent::new(
                    *node_id,
                    DomEventData::PointerEnter(event.clone()),
                ));

                if is_mouse {
                    self.handle_dom_event(DomEvent::new(
                        *node_id,
                        DomEventData::MouseEnter(event.clone()),
                    ));
                }
            }
        }
    }

    pub fn handle_ui_event(&mut self, event: UiEvent) {
        let event = match event {
            UiEvent::DragEnter(drag) | UiEvent::DragOver(drag) => {
                self.handle_drag_over(drag);
                return;
            }
            UiEvent::DragLeave(drag) => {
                self.handle_drag_leave(drag);
                return;
            }
            UiEvent::Drop(drag) => {
                self.handle_drop(&drag);
                return;
            }
            other => other,
        };
        let doc = self.doc.inner();

        // A non-hovering pointer (finger) ends hover once it is lifted or cancelled
        let mut hover_end_event = None;
        let mut hover_node_id = doc.hover_node_id;
        let focussed_node_id = doc.focus_node_id;
        let prev_hover = doc.hover_state();
        drop(doc);

        // A document the pointer has left has no say over the cursor
        let is_leave = matches!(event, UiEvent::PointerLeave(_));

        // Update document input state (hover, focus, active, etc)
        match &event {
            UiEvent::PointerMove(event) => {
                hover_node_id = self.handle_pointer_move(event);
            }
            UiEvent::PointerDown(event) => {
                hover_node_id = self.handle_pointer_move(event);
                let mut doc = self.doc.inner_mut();
                doc.active_node();
                doc.set_mousedown_node_id(hover_node_id);
                doc.popover_pointer_down(hover_node_id);
                doc.dismiss_tooltip();
            }
            UiEvent::PointerUp(event) => {
                hover_node_id = self.handle_pointer_move(event);
                let mut doc = self.doc.inner_mut();
                doc.unactive_node();
                doc.popover_pointer_up(hover_node_id);
                drop(doc);

                if event.is_primary && matches!(event.id, PageframePointerId::Finger(_)) {
                    hover_end_event = Some(event.clone());
                }
            }
            UiEvent::PointerCancel(event) => {
                self.abort_range_drag();
                hover_node_id = self.handle_pointer_move(event);
                self.doc.inner_mut().unactive_node();

                if event.is_primary && matches!(event.id, PageframePointerId::Finger(_)) {
                    hover_end_event = Some(event.clone());
                }
            }
            UiEvent::PointerLeave(event) => {
                self.abort_range_drag();
                self.handle_pointer_leave(event);
                hover_node_id = None;
            }
            _ => {}
        }

        let target = match event {
            UiEvent::DropFiles { target, .. } => Some(target),
            UiEvent::DragEnter(_)
            | UiEvent::DragOver(_)
            | UiEvent::DragLeave(_)
            | UiEvent::Drop(_) => None,
            UiEvent::PointerMove(_)
            | UiEvent::PointerUp(_)
            | UiEvent::PointerDown(_)
            | UiEvent::PointerCancel(_)
            | UiEvent::PointerLeave(_)
            | UiEvent::Wheel(_) => hover_node_id,
            UiEvent::KeyUp(_)
            | UiEvent::KeyDown(_)
            | UiEvent::Ime(_)
            | UiEvent::Paste(_)
            | UiEvent::AppleStandardKeybinding(_) => {
                focussed_node_id.filter(|&id| !self.doc.inner().is_inert(id))
            }
        };
        // Fall back to the root element. A document without a root element (e.g. an
        // empty iframe sub-document) has no event target, so there is nothing to do.
        let Some(target) = target.or_else(|| self.doc.inner().try_root_element().map(|el| el.id))
        else {
            return;
        };

        self.dispatch_ui_event(target, event);

        // Update document input state (hover, focus, active, etc)
        if let Some(event) = hover_end_event {
            self.handle_pointer_leave(&event);
        }

        // Update the cursor once the event (including any forwarding to a
        // sub-document) has been fully handled
        let doc = self.doc.inner();
        if !is_leave && doc.hover_state() != prev_hover {
            doc.update_cursor();
        }
    }

    fn dispatch_ui_event(&mut self, target: NodeId, event: UiEvent) {
        match event {
            UiEvent::PointerMove(data) => {
                self.handle_pointer_event(
                    target,
                    data,
                    DomEventData::PointerMove,
                    Some(DomEventData::MouseMove),
                    DomEventData::TouchMove,
                );
            }
            UiEvent::PointerUp(data) => {
                self.handle_pointer_event(
                    target,
                    data,
                    DomEventData::PointerUp,
                    Some(DomEventData::MouseUp),
                    DomEventData::TouchEnd,
                );
            }
            UiEvent::PointerDown(data) => {
                self.handle_pointer_event(
                    target,
                    data,
                    DomEventData::PointerDown,
                    Some(DomEventData::MouseDown),
                    DomEventData::TouchStart,
                );
            }
            UiEvent::PointerCancel(data) => {
                // `pointercancel` has no mouse-compatibility event, but does
                // generate a `touchcancel` for touch-like inputs.
                self.handle_pointer_event(
                    target,
                    data,
                    DomEventData::PointerCancel,
                    None::<fn(PageframePointerEvent) -> DomEventData>,
                    DomEventData::TouchCancel,
                );
            }
            // Out/leave events were dispatched by `handle_pointer_leave`
            UiEvent::PointerLeave(_) => {}
            UiEvent::Wheel(data) => {
                self.doc.inner_mut().dismiss_tooltip();
                self.handle_dom_event(DomEvent::new(target, DomEventData::Wheel(data)));
            }
            UiEvent::KeyUp(data) => {
                self.handle_dom_event(DomEvent::new(target, DomEventData::KeyUp(data)));
            }
            UiEvent::KeyDown(data) => {
                self.doc.inner_mut().dismiss_tooltip();
                self.handle_dom_event(DomEvent::new(target, DomEventData::KeyDown(data)));
            }
            UiEvent::Ime(data) => {
                self.handle_dom_event(DomEvent::new(target, DomEventData::Ime(data)));
            }
            #[cfg(not(feature = "file-input"))]
            UiEvent::DropFiles { .. } => {}
            #[cfg(feature = "file-input")]
            UiEvent::DropFiles { uris, .. } => {
                super::files::dropped(&mut self.doc.inner_mut(), target, &uris, &mut |event| {
                    self.queue.push_back(event);
                });
                self.process_queue();
            }
            UiEvent::Paste(text) => {
                super::ime::handle_ime_event(
                    &mut self.doc.inner_mut(),
                    pageframe_traits::events::PageframeImeEvent::Commit(text),
                    |event| self.queue.push_back(event),
                );
                self.process_queue();
            }
            UiEvent::AppleStandardKeybinding(data) => {
                let mut dom_event =
                    DomEvent::new(target, DomEventData::AppleStandardKeybinding(data));
                self.run_default_action(&mut dom_event);
                self.process_queue();
            }
            UiEvent::DragEnter(_)
            | UiEvent::DragOver(_)
            | UiEvent::DragLeave(_)
            | UiEvent::Drop(_) => {}
        }
    }

    fn drag_target_at(&self, drag: &PageframeDragEvent) -> Option<NodeId> {
        let doc = self.doc.inner();
        doc.hit(drag.page_x(), drag.page_y())
            .and_then(|hit| doc.nearest_non_anonymous_ancestor(hit.node_id))
            .or_else(|| doc.try_root_element().map(|root| root.id))
    }

    fn run_drag_event(&mut self, target: NodeId, data: DomEventData) -> bool {
        let mut event = DomEvent::new(target, data);
        let state = self.run_handler_event(&mut event, EventState::default());
        if !state.is_cancelled() {
            self.run_default_action(&mut event);
        }
        self.process_queue();
        state.is_cancelled()
    }

    fn handle_drag_over(&mut self, drag: PageframeDragEvent) {
        let target = self.drag_target_at(&drag);
        let previous = self.doc.inner().overlay.drag_target;
        if previous != target {
            self.doc.inner_mut().overlay.drag_target = target;
            if let Some(target) = target {
                self.run_drag_event(target, DomEventData::DragEnter(drag.clone()));
            }
            if let Some(previous) = previous {
                self.run_drag_event(previous, DomEventData::DragLeave(drag.clone()));
            }
        }
        let accepts =
            target.is_some_and(|target| self.run_drag_event(target, DomEventData::DragOver(drag)));
        self.doc.inner_mut().overlay.drag_page_accepts = accepts;
    }

    fn handle_drag_leave(&mut self, drag: PageframeDragEvent) {
        let previous = self.doc.inner_mut().overlay.drag_target.take();
        if let Some(previous) = previous {
            self.run_drag_event(previous, DomEventData::DragLeave(drag));
        }
        self.doc.inner_mut().overlay.drag_page_accepts = false;
    }

    fn handle_drop(&mut self, drag: &PageframeDragEvent) {
        if self.doc.inner().overlay.drag_target.is_none() {
            self.handle_drag_over(drag.clone());
        }
        let target = self.doc.inner_mut().overlay.drag_target.take();
        let accepted = std::mem::take(&mut self.doc.inner_mut().overlay.drag_page_accepts);
        if accepted
            && let Some(target) = target
            && self.run_drag_event(target, DomEventData::Drop(drag.clone()))
        {
            return;
        }
        self.drop_on_file_input(drag);
    }

    #[cfg(feature = "file-input")]
    fn drop_on_file_input(&mut self, drag: &PageframeDragEvent) {
        let input = self
            .doc
            .inner()
            .file_drop_target(drag.page_x(), drag.page_y());
        if let Some(input) = input {
            super::files::dropped_paths(
                &mut self.doc.inner_mut(),
                input,
                &drag.files,
                &mut |event| {
                    self.queue.push_back(event);
                },
            );
            self.process_queue();
        }
    }

    #[cfg(not(feature = "file-input"))]
    fn drop_on_file_input(&mut self, _drag: &PageframeDragEvent) {}

    fn abort_range_drag(&mut self) {
        let mut events = Vec::new();
        {
            let mut doc = self.doc.inner_mut();
            if let DragMode::Range(state) = doc.drag_mode {
                doc.drag_mode = DragMode::None;
                doc.finish_range_drag(state, &mut |event| events.push(event));
            }
        }
        for event in events {
            self.handle_dom_event(event);
        }
    }

    pub fn handle_dom_event(&mut self, event: DomEvent) {
        self.queue.push_back(event);
        self.process_queue();
    }

    fn handle_pointer_event(
        &mut self,
        target: NodeId,
        data: PageframePointerEvent,
        make_ptr_data: impl FnOnce(PageframePointerEvent) -> DomEventData,
        make_mouse_data: Option<impl FnOnce(PageframePointerEvent) -> DomEventData>,
        make_touch_data: impl FnOnce(PageframePointerEvent) -> DomEventData,
    ) {
        let mut ptr_event = DomEvent::new(target, make_ptr_data(data.clone()));
        let mut event_state = EventState::default();
        event_state = self.run_handler_event(&mut ptr_event, event_state);

        // Generate the corresponding compatibility event (mouse events for the
        // mouse, touch events for fingers and pen/stylus input) and expose it to
        // script. The default action is always run on the pointer event so that
        // the shell layer and default actions remain pointer-based.
        //
        // `pointercancel` has no mouse equivalent, so `make_mouse_data` is `None`
        // in that case and no mouse event is generated.
        if !event_state.is_cancelled() {
            if data.is_mouse() {
                if let Some(make_mouse_data) = make_mouse_data {
                    let mut mouse_event = DomEvent::new(target, make_mouse_data(data));
                    event_state = self.run_handler_event(&mut mouse_event, event_state);
                }
            } else if data.is_finger() || data.is_pen() {
                let mut touch_event = DomEvent::new(target, make_touch_data(data));
                event_state = self.run_handler_event(&mut touch_event, event_state);
            }
        }

        if !event_state.is_cancelled() {
            self.run_default_action(&mut ptr_event);
        }
        self.process_queue();
    }

    pub fn flush_queued_events(&mut self) {
        self.process_queue();
    }

    fn process_queue(&mut self) {
        let mut has_reported_scrolls = false;
        loop {
            let queued = self.doc.inner_mut().take_queued_events();
            self.queue.extend(queued);
            if self.queue.is_empty() && !has_reported_scrolls {
                has_reported_scrolls = true;
                self.queue.extend(self.doc.inner_mut().take_scroll_events());
            }
            let Some(mut event) = self.queue.pop_front() else {
                return;
            };
            let event_state = self.run_handler_event(&mut event, EventState::default());
            if !event_state.is_cancelled() {
                self.run_default_action(&mut event);
            } else if matches!(&event.data, DomEventData::KeyUp(event) if super::keyboard::is_space(event))
            {
                self.doc.inner_mut().space_key_target = None;
            }
        }
    }

    fn adjust_element_coords(
        &self,
        target: NodeId,
        coords: &PointerCoords,
        element: &mut Point<f32>,
    ) {
        if let Some(rect) = self.doc.inner().untransformed_client_rect(target) {
            element.x = coords.client_x - super::f64_to_f32(rect.x);
            element.y = coords.client_y - super::f64_to_f32(rect.y);
        }
    }

    fn run_handler_event(
        &mut self,
        event: &mut DomEvent,
        mut event_state: EventState,
    ) -> EventState {
        let doc = self.doc.inner();
        if doc.get_node(event.target).is_none() {
            event_state.prevent_default();
            return event_state;
        }
        let chain = if event.bubbles {
            let mut chain = doc.node_chain(event.target);
            let root = doc.root_node().id;
            let push_root = chain
                .last()
                .and_then(|id| doc.get_node(*id))
                .is_some_and(|node| node.parent == Some(root));
            if push_root {
                chain.push(root);
            }
            chain
        } else {
            vec![event.target]
        };
        drop(doc);

        match &mut event.data {
            DomEventData::PointerMove(data)
            | DomEventData::PointerDown(data)
            | DomEventData::PointerUp(data)
            | DomEventData::PointerCancel(data)
            | DomEventData::PointerEnter(data)
            | DomEventData::PointerLeave(data)
            | DomEventData::PointerOver(data)
            | DomEventData::PointerOut(data)
            | DomEventData::MouseMove(data)
            | DomEventData::MouseDown(data)
            | DomEventData::MouseUp(data)
            | DomEventData::MouseEnter(data)
            | DomEventData::MouseLeave(data)
            | DomEventData::MouseOver(data)
            | DomEventData::MouseOut(data)
            | DomEventData::TouchStart(data)
            | DomEventData::TouchEnd(data)
            | DomEventData::TouchMove(data)
            | DomEventData::TouchCancel(data)
            | DomEventData::Click(data)
            | DomEventData::ContextMenu(data)
            | DomEventData::DoubleClick(data) => {
                self.adjust_element_coords(event.target, &data.coords, &mut data.element);
            }
            DomEventData::Wheel(data) => {
                self.adjust_element_coords(event.target, &data.coords, &mut data.element);
            }
            DomEventData::DragEnter(data)
            | DomEventData::DragOver(data)
            | DomEventData::DragLeave(data)
            | DomEventData::Drop(data) => {
                self.adjust_element_coords(event.target, &data.coords, &mut data.element);
            }
            _ => {}
        }

        self.handler
            .handle_event(&chain, event, self.doc, &mut event_state);

        event_state
    }

    fn run_default_action(&mut self, event: &mut DomEvent) {
        let mut doc = self.doc.inner_mut();
        doc.handle_dom_event(event, |new_evt| self.queue.push_back(new_evt));
    }
}
