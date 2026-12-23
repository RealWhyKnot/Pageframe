use keyboard_types::{Key, Modifiers, NamedKey};
use markup5ever::local_name;
use pageframe_traits::events::PageframeKeyEvent;
use pageframe_traits::node_id::NodeId;
use style_dom::ElementState;
use taffy::AbsoluteAxis;

use crate::BaseDocument;
use crate::node::{SCROLLBAR_ARROW_STEP, page_step};
use crate::scrolling::{
    ScrollAmount, ScrollBehavior, ScrollOverflow, ScrollRequest, ScrollSource, ScrollTarget,
};
use crate::util::Point;

#[derive(Clone, Copy, PartialEq)]
enum Distance {
    Line,
    Page,
    Edge,
}

#[derive(Clone, Copy)]
struct KeyScroll {
    axis: AbsoluteAxis,
    distance: Distance,
    is_forward: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum KeyUse {
    Nothing,
    Typing,
    Choosing,
    Sliding,
}

impl KeyUse {
    fn leaves(self, event: &PageframeKeyEvent, scroll: KeyScroll) -> bool {
        match self {
            Self::Nothing => true,
            Self::Typing => scroll.distance == Distance::Page && !super::keyboard::is_space(event),
            Self::Choosing => {
                scroll.distance == Distance::Edge && event.modifiers.contains(Modifiers::CONTROL)
            }
            Self::Sliding => super::keyboard::is_space(event),
        }
    }
}

fn key_scroll(event: &PageframeKeyEvent) -> Option<KeyScroll> {
    use AbsoluteAxis::{Horizontal, Vertical};
    let held = event.modifiers
        & (Modifiers::SHIFT | Modifiers::CONTROL | Modifiers::ALT | Modifiers::META);
    let is_plain = held.is_empty();
    let (axis, distance, is_forward) = match &event.key {
        Key::Character(text) if text == " " && (is_plain || held == Modifiers::SHIFT) => {
            (Vertical, Distance::Page, is_plain)
        }
        Key::Named(NamedKey::PageDown) if is_plain => (Vertical, Distance::Page, true),
        Key::Named(NamedKey::PageUp) if is_plain => (Vertical, Distance::Page, false),
        Key::Named(NamedKey::End) if is_plain || held == Modifiers::CONTROL => {
            (Vertical, Distance::Edge, true)
        }
        Key::Named(NamedKey::Home) if is_plain || held == Modifiers::CONTROL => {
            (Vertical, Distance::Edge, false)
        }
        Key::Named(NamedKey::ArrowDown) if is_plain => (Vertical, Distance::Line, true),
        Key::Named(NamedKey::ArrowUp) if is_plain => (Vertical, Distance::Line, false),
        Key::Named(NamedKey::ArrowDown) if held == Modifiers::ALT => {
            (Vertical, Distance::Page, true)
        }
        Key::Named(NamedKey::ArrowUp) if held == Modifiers::ALT => {
            (Vertical, Distance::Page, false)
        }
        Key::Named(NamedKey::ArrowRight) if is_plain => (Horizontal, Distance::Line, true),
        Key::Named(NamedKey::ArrowLeft) if is_plain => (Horizontal, Distance::Line, false),
        _ => return None,
    };
    Some(KeyScroll {
        axis,
        distance,
        is_forward,
    })
}

fn end_along(current: f64, min: f64, max: f64, view: f64, scroll: KeyScroll) -> f64 {
    let step = match scroll.distance {
        Distance::Line => SCROLLBAR_ARROW_STEP,
        Distance::Page => page_step(view),
        Distance::Edge => f64::INFINITY,
    };
    let end = if scroll.is_forward {
        current + step
    } else {
        current - step
    };
    end.clamp(min, max)
}

impl BaseDocument {
    pub(crate) fn scroll_by_key(&mut self, target: NodeId, event: &PageframeKeyEvent) -> bool {
        if !event.state.is_pressed() || event.is_composing {
            return false;
        }
        let Some(scroll) = key_scroll(event) else {
            return false;
        };
        if self.focus_node_id.is_some_and(|focused| {
            focused != target || !self.key_use(focused).leaves(event, scroll)
        }) {
            return false;
        }
        let start = self.focus_node_id.or(self.mousedown_node_id);
        let Some((target, end)) = self.scroller_for_key(start, scroll) else {
            return false;
        };
        self.scroll(ScrollRequest {
            target,
            amount: ScrollAmount::To(end),
            overflow: ScrollOverflow::Clamp,
            source: ScrollSource::User,
            behavior: ScrollBehavior::Instant,
            interrupt_animation: true,
        })
    }

    fn key_use(&self, id: NodeId) -> KeyUse {
        let Some(element) = self.nodes.get(id).and_then(crate::Node::element_data) else {
            return KeyUse::Nothing;
        };
        if element.is_range_input() {
            KeyUse::Sliding
        } else if element.name.local == local_name!("select") {
            KeyUse::Choosing
        } else if element.text_input_data().is_some()
            || element.element_state.contains(ElementState::READWRITE)
        {
            KeyUse::Typing
        } else {
            KeyUse::Nothing
        }
    }

    fn scroller_for_key(
        &self,
        start: Option<NodeId>,
        scroll: KeyScroll,
    ) -> Option<(ScrollTarget, Point<f64>)> {
        let mut next = start.map_or(ScrollTarget::Viewport, ScrollTarget::Node);
        loop {
            let target = self.canonical_scroll_target(next);
            let (current, min, max) = self.scroll_state(target, false);
            let view = match target {
                ScrollTarget::Viewport => self.visible_viewport(),
                ScrollTarget::Node(id) => {
                    let node = self.nodes.get(id)?;
                    (
                        f64::from(node.client_width()),
                        f64::from(node.client_height()),
                    )
                }
            };
            let mut end = current;
            match scroll.axis {
                AbsoluteAxis::Horizontal => {
                    end.x = end_along(current.x, min.x, max.x, view.0, scroll);
                }
                AbsoluteAxis::Vertical => {
                    end.y = end_along(current.y, min.y, max.y, view.1, scroll);
                }
            }
            if end != current {
                return Some((target, end));
            }
            next = self.next_scroller_in_chain(target)?;
        }
    }
}
