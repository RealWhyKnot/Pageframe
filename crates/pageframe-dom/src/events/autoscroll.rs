use pageframe_traits::node_id::NodeId;
use taffy::AbsoluteAxis;
use web_time::{Duration, Instant};

use super::pointer::{DragMode, extend_drag_selection, scrollbar_step};
use crate::node::{OverflowControl, ScrollbarPart, ScrollbarRef};
use crate::scrolling::{
    ScrollAmount, ScrollBehavior, ScrollOverflow, ScrollRequest, ScrollSource, ScrollTarget,
};
use crate::util::Point;
use crate::{BaseDocument, Node};

const REPEAT_DELAY: Duration = Duration::from_millis(250);
const REPEATS_PER_SECOND: f64 = 20.0;
const EDGE_BELT: f64 = 20.0;
const FRAMES_PER_SECOND: f64 = 60.0;
const LONGEST_FRAME: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug)]
pub(crate) struct HeldPointer {
    client: Point<f64>,
    pressed: Instant,
    advanced: Instant,
}

#[derive(Clone, Copy)]
enum Autoscroll {
    Box(ScrollTarget, Point<f64>),
    Field(NodeId, f64),
}

fn past_edge(pointer: f64, start: f64, length: f64) -> f64 {
    let (first, last) = (start + EDGE_BELT, start + length - 1.0 - EDGE_BELT);
    if pointer < first {
        pointer - first
    } else if pointer > last {
        pointer - last
    } else {
        0.0
    }
}

fn is_repeating(part: ScrollbarPart) -> bool {
    !matches!(part, ScrollbarPart::Bar | ScrollbarPart::Thumb)
}

impl BaseDocument {
    pub(super) fn hold_pointer(&mut self, page_x: f32, page_y: f32) {
        let now = Instant::now();
        self.scratch.held_pointer = Some(HeldPointer {
            client: self.client_point(page_x, page_y),
            pressed: now,
            advanced: now,
        });
    }

    pub(super) fn move_held_pointer(&mut self, page_x: f32, page_y: f32) {
        let client = self.client_point(page_x, page_y);
        let was_idle = !self.scrolls_while_held();
        if let Some(held) = &mut self.scratch.held_pointer {
            held.client = client;
        }
        if was_idle && self.scrolls_while_held() {
            if let Some(held) = &mut self.scratch.held_pointer {
                held.advanced = Instant::now();
            }
            self.shell_provider.request_redraw();
        }
    }

    pub(crate) fn scrolls_while_held(&self) -> bool {
        match &self.drag_mode {
            DragMode::ScrollbarDrag(state) => is_repeating(state.scrollbar.part),
            DragMode::Selecting => self.autoscroll().is_some(),
            _ => false,
        }
    }

    pub(crate) fn scroll_under_held_pointer(&mut self) {
        let Some(held) = self.scratch.held_pointer else {
            return;
        };
        let now = Instant::now();
        let since = match &self.drag_mode {
            DragMode::ScrollbarDrag(state) if is_repeating(state.scrollbar.part) => {
                held.advanced.max(held.pressed + REPEAT_DELAY)
            }
            DragMode::Selecting => held.advanced,
            _ => return,
        };
        let seconds = now
            .saturating_duration_since(since)
            .min(LONGEST_FRAME)
            .as_secs_f64();
        if seconds == 0.0 {
            return;
        }
        if let Some(held) = &mut self.scratch.held_pointer {
            held.advanced = now;
        }
        if let DragMode::ScrollbarDrag(state) = self.drag_mode {
            self.repeat_scrollbar(state.scrollbar, seconds);
        } else {
            self.autoscroll_selection(seconds * FRAMES_PER_SECOND);
        }
    }

    fn repeat_scrollbar(&mut self, scrollbar: ScrollbarRef, seconds: f64) {
        let Some((page_x, page_y)) = self.held_page_point() else {
            return;
        };
        let pressed = self.hit_with_control(page_x, page_y).1;
        if pressed.and_then(OverflowControl::scrollbar) != Some(scrollbar) {
            return;
        }
        let Some(step) = scrollbar_step(self, scrollbar) else {
            return;
        };
        let amount = step * REPEATS_PER_SECOND * seconds;
        let by = match scrollbar.axis {
            AbsoluteAxis::Horizontal => Point { x: amount, y: 0.0 },
            AbsoluteAxis::Vertical => Point { x: 0.0, y: amount },
        };
        self.scroll_held(ScrollTarget::Node(scrollbar.node_id), by);
    }

    fn autoscroll_selection(&mut self, frames: f64) {
        let Some(autoscroll) = self.autoscroll() else {
            return;
        };
        match autoscroll {
            Autoscroll::Box(target, step) => {
                let by = Point {
                    x: step.x * frames,
                    y: step.y * frames,
                };
                self.scroll_held(target, by);
            }
            Autoscroll::Field(id, step) => self.scroll_field_by(id, step * frames),
        }
        if let Some((page_x, page_y)) = self.held_page_point() {
            extend_drag_selection(self, page_x, page_y);
        }
        self.shell_provider.request_redraw();
    }

    fn scroll_held(&mut self, target: ScrollTarget, by: Point<f64>) {
        self.scroll(ScrollRequest {
            target,
            amount: ScrollAmount::By(by),
            overflow: ScrollOverflow::Clamp,
            source: ScrollSource::User,
            behavior: ScrollBehavior::Instant,
            interrupt_animation: true,
        });
    }

    fn client_point(&self, page_x: f32, page_y: f32) -> Point<f64> {
        let scroll = self.viewport_scroll();
        Point {
            x: f64::from(page_x) - scroll.x,
            y: f64::from(page_y) - scroll.y,
        }
    }

    fn held_page_point(&self) -> Option<(f32, f32)> {
        let client = self.scratch.held_pointer?.client;
        let scroll = self.viewport_scroll();
        Some((
            super::f64_to_f32(client.x + scroll.x),
            super::f64_to_f32(client.y + scroll.y),
        ))
    }

    fn autoscroll(&self) -> Option<Autoscroll> {
        let held = self.scratch.held_pointer?;
        let mut next = ScrollTarget::Node(self.mousedown_node_id?);
        loop {
            let target = self.canonical_scroll_target(next);
            if let ScrollTarget::Node(id) = target
                && let Some(step) = self.field_autoscroll(id, held.client)
            {
                return Some(Autoscroll::Field(id, step));
            }
            if let Some(step) = self.box_autoscroll(target, held.client) {
                return Some(Autoscroll::Box(target, step));
            }
            next = self.next_scroller_in_chain(target)?;
        }
    }

    fn field_autoscroll(&self, id: NodeId, client: Point<f64>) -> Option<f64> {
        let node = self.nodes.get(id)?;
        let input = node
            .element_data()?
            .text_input_data()
            .filter(|input| !input.is_multiline)?;
        let layout = node.final_layout();
        let left = self.client_origin(node).x + f64::from(layout.border.left + layout.padding.left);
        let width = layout.content_box_width();
        let step = past_edge(client.x, left, f64::from(width));
        let can_move = if step > 0.0 {
            input.scroll_offset < input.max_scroll_offset(width)
        } else {
            step < 0.0 && input.scroll_offset > 0.0
        };
        can_move.then_some(step)
    }

    fn box_autoscroll(&self, target: ScrollTarget, client: Point<f64>) -> Option<Point<f64>> {
        let (current, min, max) = self.scroll_state(target, false);
        if min == max {
            return None;
        }
        let (origin, view) = match target {
            ScrollTarget::Viewport => (Point::ZERO, self.visible_viewport()),
            ScrollTarget::Node(id) => {
                let node = self.nodes.get(id)?;
                let layout = node.final_layout();
                let origin = self.client_origin(node);
                (
                    Point {
                        x: origin.x + f64::from(layout.border.left),
                        y: origin.y + f64::from(layout.border.top),
                    },
                    (
                        f64::from(node.client_width()),
                        f64::from(node.client_height()),
                    ),
                )
            }
        };
        let step = Point {
            x: past_edge(client.x, origin.x, view.0),
            y: past_edge(client.y, origin.y, view.1),
        };
        let moves = |now: f64, step: f64, min: f64, max: f64| {
            (step > 0.0 && now < max) || (step < 0.0 && now > min)
        };
        (moves(current.x, step.x, min.x, max.x) || moves(current.y, step.y, min.y, max.y))
            .then_some(step)
    }

    fn client_origin(&self, node: &Node) -> Point<f64> {
        let own = node.scroll_offset();
        let page = node.absolute_position(super::f64_to_f32(own.x), super::f64_to_f32(own.y));
        self.client_point(page.x, page.y)
    }

    fn scroll_field_by(&mut self, id: NodeId, amount: f64) {
        let Some(node) = self.nodes.get_mut(id) else {
            return;
        };
        let width = node.final_layout().content_box_width();
        if let Some(input) = node
            .element_data_mut()
            .and_then(|element| element.text_input_data_mut())
        {
            input.scroll_by(super::f64_to_f32(-amount), width);
            self.invalidate_paint_epochs_for_node(id);
        }
    }
}
