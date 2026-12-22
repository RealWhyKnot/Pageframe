use pageframe_traits::events::{DomEvent, DomEventData, PageframeScrollEvent};
use pageframe_traits::node_id::NodeId;

use crate::BaseDocument;
use crate::events::DragMode;
use crate::scrolling::{ScrollAnimationState, ScrollTarget, scroll_size_to_i32};

#[derive(Default)]
pub(crate) struct ScrollReport {
    moved: Vec<ScrollTarget>,
    unsettled: Vec<ScrollTarget>,
}

fn add(targets: &mut Vec<ScrollTarget>, target: ScrollTarget) {
    if !targets.contains(&target) {
        targets.push(target);
    }
}

impl BaseDocument {
    pub(crate) fn note_scroll(&mut self, target: ScrollTarget) {
        let report = &mut self.overlay.scroll_report;
        add(&mut report.moved, target);
        add(&mut report.unsettled, target);
    }

    pub(crate) fn has_scroll_events(&self) -> bool {
        let report = &self.overlay.scroll_report;
        !report.moved.is_empty()
            || report
                .unsettled
                .iter()
                .any(|&target| !self.is_still_scrolling(target))
    }

    pub(crate) fn take_scroll_events(&mut self) -> Vec<DomEvent> {
        if self.overlay.scroll_report.unsettled.is_empty() {
            return Vec::new();
        }
        let report = std::mem::take(&mut self.overlay.scroll_report);
        let mut moved = Vec::with_capacity(report.unsettled.len() * 2);
        let mut ended = Vec::new();
        for target in report.unsettled {
            let has_moved = report.moved.contains(&target);
            let has_ended = !self.is_still_scrolling(target);
            if !has_ended {
                self.overlay.scroll_report.unsettled.push(target);
            }
            if !has_moved && !has_ended {
                continue;
            }
            let Some((id, event)) = self.scroll_event(target) else {
                continue;
            };
            if has_ended {
                ended.push(DomEvent::new(id, DomEventData::ScrollEnd(event.clone())));
            }
            if has_moved {
                moved.push(DomEvent::new(id, DomEventData::Scroll(event)));
            }
        }
        moved.append(&mut ended);
        moved
    }

    fn is_still_scrolling(&self, target: ScrollTarget) -> bool {
        let is_dragged = matches!(
            self.drag_mode,
            DragMode::ScrollbarDrag(_) | DragMode::Panning(_) | DragMode::Selecting
        );
        is_dragged
            || match &self.scroll_animation {
                ScrollAnimationState::None => false,
                ScrollAnimationState::Fling(_) => true,
                ScrollAnimationState::ScrollTo(state) => {
                    self.canonical_scroll_target(state.target) == target
                }
            }
    }

    fn scroll_event(&self, target: ScrollTarget) -> Option<(NodeId, PageframeScrollEvent)> {
        let (id, offset, content, view) = match target {
            ScrollTarget::Viewport => {
                let content = self.viewport_content_size();
                (
                    self.try_root_element()?.id,
                    self.viewport_scroll(),
                    (f64::from(content.width), f64::from(content.height)),
                    self.visible_viewport(),
                )
            }
            ScrollTarget::Node(id) => {
                let node = self.nodes.get(id)?;
                (
                    id,
                    *node.scroll_offset(),
                    (
                        f64::from(node.scroll_width()),
                        f64::from(node.scroll_height()),
                    ),
                    (
                        f64::from(node.client_width()),
                        f64::from(node.client_height()),
                    ),
                )
            }
        };
        let event = PageframeScrollEvent {
            scroll_top: offset.y,
            scroll_left: offset.x,
            scroll_width: scroll_size_to_i32(content.0),
            scroll_height: scroll_size_to_i32(content.1),
            client_width: scroll_size_to_i32(view.0),
            client_height: scroll_size_to_i32(view.1),
        };
        Some((id, event))
    }
}
