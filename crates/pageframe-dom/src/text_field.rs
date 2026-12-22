use keyboard_types::{Key, Modifiers, NamedKey};
use kurbo::Rect;
use num_traits::ToPrimitive as _;
use pageframe_traits::events::PageframeKeyEvent;
use pageframe_traits::node_id::NodeId;

use crate::layout::damage::ONLY_RELAYOUT;
use crate::node::{Node, SCROLLBAR_PAGE_RATIO, TextBrush, TextInputData};
use crate::scrolling::{ScrollBehavior, ScrollLogicalPosition, ScrollTarget};
use crate::{BaseDocument, Point};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CaretReveal {
    Edge,
    MiddleIfHidden,
    Top,
}

#[derive(Clone, Copy)]
enum PageStep {
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CaretPlace {
    node: NodeId,
    generation: parley::Generation,
    index: usize,
    affinity: parley::Affinity,
}

const SNAP_SLACK: f64 = 1.0 / 128.0;

fn snap_down(offset: f64, scale: f64) -> f64 {
    (offset * scale + SNAP_SLACK).floor() / scale
}

struct Reach {
    start: f64,
    size: f64,
    current: f64,
    viewport: f64,
}

impl Reach {
    fn offset(&self, reveal: CaretReveal) -> f64 {
        let position = match reveal {
            CaretReveal::MiddleIfHidden => ScrollLogicalPosition::CenterIfHidden,
            CaretReveal::Top => ScrollLogicalPosition::Start,
            CaretReveal::Edge => ScrollLogicalPosition::Nearest,
        };
        BaseDocument::aligned_scroll_offset(
            self.current,
            self.viewport,
            self.start,
            self.size,
            position,
        )
    }
}

fn multiline_input(node: &Node) -> Option<&TextInputData> {
    node.element_data()?
        .text_input_data()
        .filter(|input| input.is_multiline)
}

fn text_input(node: &Node) -> Option<&TextInputData> {
    node.element_data()?.text_input_data()
}

fn move_by_page(
    driver: &mut parley::PlainEditorDriver<'_, TextBrush>,
    page: f64,
    step: PageStep,
    extends: bool,
) {
    let layout = driver.layout();
    let scale = f64::from(layout.scale());
    let end = f64::from(layout.height());
    let line_height = layout
        .lines()
        .next()
        .map_or(0.0, |line| f64::from(line.metrics().line_height));
    if line_height <= 0.0 {
        return;
    }
    let reach = (page * scale / line_height).to_usize().unwrap_or(0);
    for _ in 0..reach.min(layout.len()) {
        match (step, extends) {
            (PageStep::Down, false) => driver.move_down(),
            (PageStep::Down, true) => driver.select_down(),
            (PageStep::Up, false) => driver.move_up(),
            (PageStep::Up, true) => driver.select_up(),
        }
    }
    let Some(caret) = driver.editor.cursor_geometry(0.0) else {
        return;
    };
    let is_on_last_line = f64::midpoint(caret.y0, caret.y1) > end - line_height;
    let is_on_first_line = f64::midpoint(caret.y0, caret.y1) < line_height;
    match (step, extends) {
        (PageStep::Down, false) if is_on_last_line => driver.move_to_text_end(),
        (PageStep::Down, true) if is_on_last_line => driver.select_to_text_end(),
        (PageStep::Up, false) if is_on_first_line => driver.move_to_text_start(),
        (PageStep::Up, true) if is_on_first_line => driver.select_to_text_start(),
        _ => {}
    }
}

impl BaseDocument {
    pub fn take_edited_text(&mut self, node_id: NodeId) -> Option<String> {
        let input = self
            .nodes
            .get_mut(node_id)?
            .element_data_mut()?
            .text_input_data_mut()?;
        let before = input.before_edit.take()?;
        (before != input.value()).then(|| input.value().to_owned())
    }

    pub(crate) fn relayout_text_field(&mut self, node_id: NodeId) {
        if let Some(node) = self.nodes.get_mut(node_id)
            && multiline_input(node).is_some()
        {
            node.insert_damage(ONLY_RELAYOUT);
        }
    }

    pub(crate) fn follow_caret_of_single_line(&mut self, node_id: NodeId) {
        let Some(node) = self.nodes.get_mut(node_id) else {
            return;
        };
        let content_width = node.final_layout().content_box_width();
        if let Some(input) = node
            .element_data_mut()
            .and_then(|element| element.text_input_data_mut())
            .filter(|input| !input.is_multiline)
        {
            input.clamp_scroll_offset(content_width);
        }
    }

    pub(crate) fn caret_of_focused_field(&self) -> Option<CaretPlace> {
        let node = self.nodes.get(self.focus_node_id?)?;
        let editor = &text_input(node)?.editor;
        let focus = editor.raw_selection().focus();
        Some(CaretPlace {
            node: node.id,
            generation: editor.generation(),
            index: focus.index(),
            affinity: focus.affinity(),
        })
    }

    pub(crate) fn move_caret_by_page(
        &mut self,
        node_id: NodeId,
        event: &PageframeKeyEvent,
    ) -> bool {
        let step = match event.key {
            Key::Named(NamedKey::PageDown) => PageStep::Down,
            Key::Named(NamedKey::PageUp) => PageStep::Up,
            _ => return false,
        };
        let blocked = Modifiers::CONTROL | Modifiers::META | Modifiers::ALT;
        if !event.state.is_pressed() || event.modifiers.intersects(blocked) {
            return false;
        }
        let Some(node) = self
            .nodes
            .get_mut(node_id)
            .filter(|node| !node.is_disabled())
        else {
            return false;
        };
        let page = f64::from(node.client_height()) * SCROLLBAR_PAGE_RATIO;
        let Some(input) = node
            .element_data_mut()
            .and_then(|element| element.text_input_data_mut())
            .filter(|input| input.is_multiline)
        else {
            return false;
        };
        let extends = event.modifiers.contains(Modifiers::SHIFT);
        let mut font_ctx = self
            .font_ctx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut driver = input.editor.driver(&mut font_ctx, &mut self.layout_ctx);
        move_by_page(&mut driver, page, step, extends);
        drop(font_ctx);
        let reveal = if extends {
            CaretReveal::Edge
        } else {
            CaretReveal::Top
        };
        self.reveal_caret(node_id, reveal);
        self.shell_provider.request_redraw();
        true
    }

    pub(crate) fn follow_moved_caret(&mut self, before: CaretPlace) {
        if let Some(after) = self.caret_of_focused_field()
            && after.node == before.node
            && after != before
        {
            self.reveal_caret(after.node, CaretReveal::Edge);
        }
    }

    pub(crate) fn reveal_caret(&mut self, node_id: NodeId, reveal: CaretReveal) {
        if self
            .nodes
            .get(node_id)
            .and_then(text_input)
            .is_none_or(|input| reveal == CaretReveal::MiddleIfHidden && !input.is_multiline)
        {
            return;
        }
        if self.is_laid_out() {
            self.scroll_to_caret(node_id, reveal);
        } else {
            self.scratch.caret_reveal = Some((node_id, reveal));
            self.shell_provider.request_redraw();
        }
    }

    pub(crate) fn settle_scroll(&mut self, is_laid_out_again: bool) {
        if is_laid_out_again {
            self.clamp_layout_scroll();
        }
        if let Some((node_id, reveal)) = self.scratch.caret_reveal.take() {
            self.scroll_to_caret(node_id, reveal);
        }
    }

    fn scroll_to_caret(&mut self, node_id: NodeId, reveal: CaretReveal) {
        self.scroll_field_to_caret(node_id, reveal);
        self.follow_caret_of_single_line(node_id);
        if reveal == CaretReveal::MiddleIfHidden {
            return;
        }
        let Some(node) = self.nodes.get(node_id) else {
            return;
        };
        let Some(input) = text_input(node) else {
            return;
        };
        let Some(caret) = input.caret_box() else {
            return;
        };
        let scale = self.viewport.scale_f64();
        let offset = *node.scroll_offset();
        let layout = node.final_layout();
        let place = node.absolute_position(
            offset.x.to_f32().unwrap_or(0.0),
            offset.y.to_f32().unwrap_or(0.0),
        );
        let start = Point {
            x: f64::from(place.x + layout.border.left + layout.padding.left),
            y: f64::from(place.y + layout.border.top + layout.padding.top),
        };
        let inner = if input.is_multiline {
            offset
        } else {
            Point {
                x: f64::from(input.scroll_offset),
                y: -node.text_input_v_centering_offset(scale),
            }
        };
        self.scroll_area_into_view(
            node_id,
            Point {
                x: snap_down(start.x + caret.x0 - inner.x, scale),
                y: snap_down(start.y + caret.y0 - inner.y, scale),
            },
            Point {
                x: caret.width(),
                y: caret.height(),
            },
            ScrollBehavior::Auto,
            ScrollLogicalPosition::Nearest,
            ScrollLogicalPosition::Nearest,
        );
    }

    fn scroll_field_to_caret(&mut self, node_id: NodeId, reveal: CaretReveal) {
        let Some(node) = self.nodes.get(node_id) else {
            return;
        };
        let Some(caret) = multiline_input(node).and_then(TextInputData::caret_box) else {
            return;
        };
        let layout = node.final_layout();
        let gutter = node.gutter_before_content();
        let origin = kurbo::Vec2::new(
            f64::from(layout.padding.left - gutter),
            f64::from(layout.padding.top),
        );
        let Rect { x0, y0, x1, y1 } = caret + origin;
        let current = *node.scroll_offset();
        let across = Reach {
            start: x0,
            size: x1 - x0,
            current: current.x,
            viewport: f64::from(node.client_width()),
        };
        let down = Reach {
            start: y0,
            size: y1 - y0,
            current: current.y,
            viewport: f64::from(node.client_height()),
        };
        let scale = self.viewport.scale_f64();
        let snap = |offset: f64| snap_down(offset, scale);
        let target = ScrollTarget::Node(node_id);
        let (_, min, max) = self.scroll_state(target, true);
        let end = Point {
            x: snap(across.offset(match reveal {
                CaretReveal::Top => CaretReveal::Edge,
                other => other,
            }))
            .clamp(min.x, max.x),
            y: snap(down.offset(reveal)).clamp(min.y, max.y),
        };
        self.write_scroll_offset(target, end);
    }
}
