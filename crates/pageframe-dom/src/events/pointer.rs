use num_traits::ToPrimitive as _;
use pageframe_traits::node_id::NodeId;
use std::collections::VecDeque;
use stylo_taffy::CopyStyleGetters;

use web_time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use keyboard_types::Modifiers;
use markup5ever::local_name;
use pageframe_traits::{
    events::{
        DomEvent, DomEventData, HitResult, MouseEventButton, MouseEventButtons,
        PageframeInputEvent, PageframePointerEvent, PageframePointerId, PageframeWheelDelta,
        PageframeWheelEvent,
    },
    navigation::NavigationOptions,
};
use style::values::computed::{Overflow, TouchAction, UserSelect};
use style_dom::ElementState;
use taffy::AbsoluteAxis;

use crate::{
    BaseDocument,
    node::{
        SCROLLBAR_ARROW_STEP, SCROLLBAR_PAGE_RATIO, ScrollbarPart, ScrollbarRef, SpecialElementData,
    },
    range_input::RangeDragState,
    scrolling::{
        FlingState, ScrollAmount, ScrollAnimationState, ScrollBehavior, ScrollOverflow,
        ScrollRequest, ScrollSource, ScrollTarget,
    },
};

use super::focus::{generate_focus_events, pointer_focus_target};

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PanState {
    pub(crate) target: NodeId,
    pub(crate) last_x: f32,
    pub(crate) last_y: f32,
    /// Whether horizontal panning is permitted by the `touch-action` property.
    pub(crate) allow_x: bool,
    /// Whether vertical panning is permitted by the `touch-action` property.
    pub(crate) allow_y: bool,
    pub(crate) samples: VecDeque<PanSample>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PanSample {
    pub(crate) time: u64,
    pub(crate) dx: f32,
    pub(crate) dy: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ScrollbarDragState {
    /// The thumb being dragged
    pub(crate) scrollbar: ScrollbarRef,
    /// Last pointer position along the drag axis, in page coordinates
    pub(crate) last_pos: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum DragMode {
    /// We are not currently dragging
    None,
    /// We are currently dragging a selection (probably mouse)
    Selecting,
    /// We are currently panning the document with a drag (probably touch)
    Panning(PanState),
    /// We are currently dragging a scrollbar thumb
    ScrollbarDrag(ScrollbarDragState),
    Resize(ResizeDragState),
    Range(RangeDragState),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ResizeDragState {
    pub(crate) node_id: NodeId,
    pub(crate) start: (f64, f64),
    pub(crate) start_size: (f64, f64),
}

impl DragMode {
    pub(crate) fn take(&mut self) -> DragMode {
        std::mem::replace(self, DragMode::None)
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|dur| u64::try_from(dur.as_millis()).ok())
        .unwrap_or(0)
}

impl PanState {
    fn update(&mut self, time_ms: u64, screen_x: f32, screen_y: f32) -> (f64, f64) {
        // Constrain panning to the axes permitted by the `touch-action` property. Positions are
        // still tracked on both axes so that deltas remain correct after a disallowed movement.
        let delta_x = if self.allow_x {
            screen_x - self.last_x
        } else {
            0.0
        };
        let delta_y = if self.allow_y {
            screen_y - self.last_y
        } else {
            0.0
        };
        self.last_x = screen_x;
        self.last_y = screen_y;

        self.samples.push_back(PanSample {
            time: time_ms,
            // TODO: account for scroll delta not applied due to clamping
            dx: delta_x,
            dy: delta_y,
        });

        // Remove samples older than 100ms
        if self.samples.len() > 50
            && self
                .samples
                .front()
                .is_some_and(|first| time_ms - first.time > 100)
        {
            let idx = self
                .samples
                .partition_point(|sample| time_ms - sample.time > 100);
            // FIXME: use truncate_front once stable
            for _ in 0..idx {
                self.samples.pop_front();
            }
        }

        (f64::from(delta_x), f64::from(delta_y))
    }

    fn generate_fling(&self, time_ms: u64) -> Option<FlingState> {
        // Generate "fling"
        if let Some(last_sample) = self.samples.back()
            && time_ms - last_sample.time < 100
        {
            let idx = self
                .samples
                .partition_point(|sample| time_ms - sample.time > 100);

            // Compute pan_time. Will always be <= 100ms as we ignore samples older than that.
            let pan_start_time = self.samples[idx].time;
            let pan_time = (time_ms - pan_start_time).to_f32().unwrap_or(0.0);

            // Avoid division by 0
            if pan_time > 0.0 {
                let (pan_x, pan_y) = self
                    .samples
                    .iter()
                    .skip(idx)
                    .fold((0.0, 0.0), |(dx, dy), sample| {
                        (dx + sample.dx, dy + sample.dy)
                    });

                let x_velocity = if pan_x.abs() > pan_y.abs() {
                    pan_x / pan_time
                } else {
                    0.0
                };

                let y_velocity = if pan_y.abs() > pan_x.abs() {
                    pan_y / pan_time
                } else {
                    0.0
                };

                return Some(FlingState {
                    target: self.target,
                    last_seen_time: time_ms.to_f64().unwrap_or(0.0),
                    x_velocity: f64::from(x_velocity) * 2.0,
                    y_velocity: f64::from(y_velocity) * 2.0,
                });
            }
        }

        None
    }
}

/// Compute which axes a touch pan gesture starting on `node_id` is allowed to scroll, according to
/// the `touch-action` property.
///
/// Per the Pointer Events spec the effective behaviour is the intersection of the `touch-action`
/// values of the target and its ancestors up to and including the nearest ancestor that implements
/// the pan (the nearest scroll container which can actually scroll on that axis), so the walk stops
/// per-axis at that scroller: `touch-action` values on elements *above* it do not restrict pans it
/// handles. `touch-action: none` blocks panning entirely, `pan-x`/`pan-y` restrict it to a single
/// axis, and `auto` / `manipulation` permit both.
fn touch_action_pan_axes(doc: &BaseDocument, node_id: NodeId) -> (bool, bool) {
    let horizontal_pan_flags = TouchAction::AUTO | TouchAction::MANIPULATION | TouchAction::PAN_X;
    let vertical_pan_flags = TouchAction::AUTO | TouchAction::MANIPULATION | TouchAction::PAN_Y;

    let mut allow_x = true;
    let mut allow_y = true;
    // Whether the nearest scroller for the axis has been reached (its own `touch-action` counts,
    // but its ancestors' do not).
    let mut done_x = false;
    let mut done_y = false;
    let mut current = Some(node_id);
    while let Some(id) = current {
        let node = &doc.nodes[id];
        if let Some(style) = node.primary_styles() {
            let touch_action = style.clone_touch_action();
            if !done_x {
                allow_x &= touch_action.intersects(horizontal_pan_flags);
            }
            if !done_y {
                allow_y &= touch_action.intersects(vertical_pan_flags);
            }

            let (overflow_x, overflow_y) = node
                .used_overflow()
                .unwrap_or((Overflow::Visible, Overflow::Visible));
            let scrolls_x = matches!(overflow_x, Overflow::Scroll | Overflow::Auto)
                && node.scroll_width() > node.client_width();
            let scrolls_y = matches!(overflow_y, Overflow::Scroll | Overflow::Auto)
                && node.scroll_height() > node.client_height();
            done_x |= scrolls_x;
            done_y |= scrolls_y;

            if (done_x || !allow_x) && (done_y || !allow_y) {
                break;
            }
        }
        current = node.parent;
    }

    (allow_x, allow_y)
}

fn maybe_start_drag(
    doc: &mut BaseDocument,
    target: NodeId,
    event: &PageframePointerEvent,
    page_x: f32,
    page_y: f32,
) {
    if event.buttons == MouseEventButtons::None || doc.drag_mode != DragMode::None {
        return;
    }
    let dx = page_x - doc.mousedown_position.x;
    let dy = page_y - doc.mousedown_position.y;
    if dx.abs() <= 2.0 && dy.abs() <= 2.0 {
        return;
    }
    match event.id {
        PageframePointerId::Mouse | PageframePointerId::Pen => {
            if let Some(mousedown_node_id) = doc.mousedown_node_id {
                let node = &doc.nodes[mousedown_node_id];
                if let Some(style) = node.primary_styles() {
                    let user_select = style.clone_user_select();
                    if user_select == UserSelect::Auto
                        && let Some(parent) = node.parent
                        && let Some(parent_style) = doc.nodes[parent].primary_styles()
                        && parent_style.clone_user_select() != UserSelect::None
                    {
                        doc.drag_mode = DragMode::Selecting;
                    }
                }
            }
        }
        PageframePointerId::Finger(_) => {
            let (allow_x, allow_y) = touch_action_pan_axes(doc, target);
            // If `touch-action` forbids panning on both axes (e.g. `touch-action: none`)
            // there is nothing to scroll, so don't enter the panning drag mode.
            if allow_x || allow_y {
                doc.drag_mode = DragMode::Panning(PanState {
                    target,
                    last_x: event.screen_x(),
                    last_y: event.screen_y(),
                    allow_x,
                    allow_y,
                    samples: VecDeque::with_capacity(200),
                });
            }
        }
    }
}

fn extend_text_input_selection(doc: &mut BaseDocument, target: NodeId, hit: HitResult) -> bool {
    let Some(el) = doc.nodes[target].data.downcast_element_mut() else {
        return false;
    };
    let final_layout = el.layout_data().final_layout;
    let SpecialElementData::TextInput(ref mut text_input_data) = el.special_data else {
        return false;
    };

    let mut content_box_offset = taffy::Point {
        x: final_layout.padding.left + final_layout.border.left,
        y: final_layout.padding.top + final_layout.border.top,
    };
    if !text_input_data.is_multiline
        && let Some(layout) = text_input_data.editor.try_layout()
    {
        let content_box_height = final_layout.content_box_height();
        let input_height = layout.height() / layout.scale();
        let y_offset = ((content_box_height - input_height) / 2.0).max(0.0);
        content_box_offset.y += y_offset;
    }

    // Account for the input's scroll offset (stored in CSS pixels, scaled here to device
    // pixels) when mapping the pointer location into the text content's coordinate space.
    let scroll_offset = f64::from(text_input_data.scroll_offset) * doc.viewport.scale_f64();
    let (scroll_x, scroll_y) = if text_input_data.is_multiline {
        (0.0, scroll_offset)
    } else {
        (scroll_offset, 0.0)
    };

    let input_x = f64::from(hit.x - content_box_offset.x) * doc.viewport.scale_f64() + scroll_x;
    let input_y = f64::from(hit.y - content_box_offset.y) * doc.viewport.scale_f64() + scroll_y;

    text_input_data
        .editor
        .driver(
            &mut doc
                .font_ctx
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            &mut doc.layout_ctx,
        )
        .extend_selection_to_point(super::f64_to_f32(input_x), super::f64_to_f32(input_y));
    true
}

pub(crate) fn handle_pointermove<F: FnMut(DomEvent)>(
    doc: &mut BaseDocument,
    target: NodeId,
    event: &PageframePointerEvent,
    mut dispatch_event: F,
) -> bool {
    let page_x = event.page_x();
    let page_y = event.page_y();
    let buttons = event.buttons;

    let mut changed = doc.set_hover_to(page_x, page_y);
    doc.hover_select_popup(page_x, page_y);

    // Check if we've moved enough to be considered a selection drag (2px threshold)
    maybe_start_drag(doc, target, event, page_x, page_y);

    if let DragMode::Panning(state) = &mut doc.drag_mode {
        let time_ms = now_millis();
        let target = state.target;
        let (dx, dy) = state.update(time_ms, event.screen_x(), event.screen_y());
        return doc.scroll_chain_by(Some(target), dx, dy, &mut dispatch_event);
    }
    if let DragMode::Resize(state) = doc.drag_mode {
        return resize_to(doc, state, page_x, page_y) || changed;
    }
    if let DragMode::Range(state) = doc.drag_mode {
        return doc.drag_range(state, page_x, &mut dispatch_event) || changed;
    }
    if let DragMode::ScrollbarDrag(state) = &mut doc.drag_mode
        && state.scrollbar.part == ScrollbarPart::Thumb
    {
        let ScrollbarRef { node_id, axis, .. } = state.scrollbar;
        let pos = match axis {
            AbsoluteAxis::Horizontal => page_x,
            AbsoluteAxis::Vertical => page_y,
        };
        let delta_px = f64::from(pos - state.last_pos);
        state.last_pos = pos;
        // Thumb px -> content px. scroll_by uses wheel-delta semantics
        // (positive delta decreases the offset), so negate.
        let ratio = doc.nodes[node_id].scrollbar_drag_ratio(axis);
        let (dx, dy) = match axis {
            AbsoluteAxis::Horizontal => (-delta_px * ratio, 0.0),
            AbsoluteAxis::Vertical => (0.0, -delta_px * ratio),
        };
        return doc.scroll_chain_by(Some(node_id), dx, dy, &mut dispatch_event);
    }

    let Some(hit) = doc.hit(page_x, page_y) else {
        return changed;
    };

    if changed {
        dispatch_event(DomEvent::new(
            hit.node_id,
            DomEventData::MouseEnter(event.clone()),
        ));
    }

    // `target` is the event's canonicalized target (never a layout-generated
    // node), while the hit may be an anonymous block (e.g. bare text wrapped
    // in an anonymous box). Compare against the hit's canonical DOM ancestor
    // so selection drags keep working over anonymous blocks.
    if doc.nearest_non_anonymous_ancestor(hit.node_id) != Some(target) {
        return changed;
    }

    let (is_element, is_disabled, is_text_input) = doc.nodes[target]
        .data
        .downcast_element()
        .map_or((false, false, false), |el| {
            (
                true,
                el.is_disabled(),
                matches!(el.special_data, SpecialElementData::TextInput(_)),
            )
        });

    if !is_element {
        // Handle text selection extension for non-element nodes
        if buttons != MouseEventButtons::None
            && doc.drag_mode == DragMode::Selecting
            && doc.extend_text_selection_to_point(page_x, page_y)
        {
            changed = true;
        }
        return changed;
    }
    if is_disabled {
        return changed;
    }

    if is_text_input {
        if buttons != MouseEventButtons::None && extend_text_input_selection(doc, target, hit) {
            changed = true;
        }
    } else if event.is_mouse()
        && buttons != MouseEventButtons::None
        && doc.drag_mode == DragMode::Selecting
        && doc.extend_text_selection_to_point(page_x, page_y)
    {
        changed = true;
    }

    changed
}

enum ClickTarget {
    TextInput {
        content_box_offset: taffy::Point<f32>,
        /// Scroll offset of the input along each axis, in scaled (device) pixels.
        scroll: taffy::Point<f64>,
    },
    Disabled,
    SelectableText,
}

fn classify_click_target(doc: &BaseDocument, actual_target: NodeId) -> ClickTarget {
    let node = &doc.nodes[actual_target];
    match node.data.downcast_element() {
        Some(el) if el.is_disabled() => ClickTarget::Disabled,
        Some(el) => {
            if let SpecialElementData::TextInput(ref text_input_data) = el.special_data {
                let mut content_box_offset = taffy::Point {
                    x: node.final_layout().padding.left + node.final_layout().border.left,
                    y: node.final_layout().padding.top + node.final_layout().border.top,
                };
                if !text_input_data.is_multiline
                    && let Some(layout) = text_input_data.editor.try_layout()
                {
                    let content_box_height = node.final_layout().content_box_height();
                    let input_height = layout.height() / layout.scale();
                    let y_offset = ((content_box_height - input_height) / 2.0).max(0.0);
                    content_box_offset.y += y_offset;
                }
                // `scroll_offset` is stored in CSS pixels; scale it to device pixels to
                // match the editor's coordinate space.
                let scroll_offset =
                    f64::from(text_input_data.scroll_offset) * doc.viewport.scale_f64();
                let scroll = if text_input_data.is_multiline {
                    taffy::Point {
                        x: 0.0,
                        y: scroll_offset,
                    }
                } else {
                    taffy::Point {
                        x: scroll_offset,
                        y: 0.0,
                    }
                };
                ClickTarget::TextInput {
                    content_box_offset,
                    scroll,
                }
            } else {
                ClickTarget::SelectableText
            }
        }
        None => ClickTarget::SelectableText,
    }
}

fn press_scrollbar(
    doc: &mut BaseDocument,
    scrollbar: ScrollbarRef,
    dispatch_event: &mut dyn FnMut(DomEvent),
) {
    let Some(node) = doc.get_node(scrollbar.node_id) else {
        return;
    };
    let viewport = f64::from(match scrollbar.axis {
        AbsoluteAxis::Horizontal => node.client_width(),
        AbsoluteAxis::Vertical => node.client_height(),
    });
    let page = (viewport * SCROLLBAR_PAGE_RATIO).max(1.0);
    let amount = match scrollbar.part {
        ScrollbarPart::Bar | ScrollbarPart::Thumb => return,
        ScrollbarPart::StartButton | ScrollbarPart::EndBackButton => -SCROLLBAR_ARROW_STEP,
        ScrollbarPart::EndButton | ScrollbarPart::StartForwardButton => SCROLLBAR_ARROW_STEP,
        ScrollbarPart::TrackBeforeThumb => -page,
        ScrollbarPart::TrackAfterThumb => page,
    };
    let by = match scrollbar.axis {
        AbsoluteAxis::Horizontal => crate::Point { x: amount, y: 0.0 },
        AbsoluteAxis::Vertical => crate::Point { x: 0.0, y: amount },
    };
    doc.scroll(
        ScrollRequest {
            target: ScrollTarget::Node(scrollbar.node_id),
            amount: ScrollAmount::By(by),
            overflow: ScrollOverflow::Clamp,
            source: ScrollSource::User,
            behavior: ScrollBehavior::Instant,
            interrupt_animation: true,
        },
        dispatch_event,
    );
    doc.shell_provider.request_redraw();
}

pub(crate) fn handle_pointerdown(
    doc: &mut BaseDocument,
    _target: NodeId,
    page_x: f32,
    page_y: f32,
    button: MouseEventButton,
    mods: Modifiers,
    dispatch_event: &mut dyn FnMut(DomEvent),
) {
    // Compute click count using the previous mousedown position (before updating)
    // This handles both double-click detection and text input word/line selection
    // TODO: For text inputs, only increment click count if click maps to the same/similar caret position
    doc.click_count = if doc
        .last_mousedown_time
        .is_some_and(|time| time.elapsed() < Duration::from_millis(500))
        && (doc.mousedown_position.x - page_x).abs() <= 2.0
        && (doc.mousedown_position.y - page_y).abs() <= 2.0
    {
        doc.click_count + 1
    } else {
        1
    };

    // Update mousedown tracking for next click and selection drag detection
    doc.last_mousedown_time = Some(Instant::now());
    doc.mousedown_position = taffy::Point {
        x: page_x,
        y: page_y,
    };
    doc.drag_mode = DragMode::None;
    doc.scroll_animation = ScrollAnimationState::None;
    doc.dismiss_select_popup_outside(page_x, page_y);

    let Some(hit) = doc.hit(page_x, page_y) else {
        // Clear text selection when clicking outside any element
        doc.clear_text_selection();
        return;
    };

    // Scrollbar thumb drags take precedence over content interactions and
    // are not dispatched to the page (matching native scrollbars). A
    // faded-out thumb doesn't capture: the click goes to the content.
    if button == MouseEventButton::Main {
        let control = doc.hit_with_control(page_x, page_y).1;
        if let Some(node_id) = control.and_then(crate::node::OverflowControl::resizer) {
            start_resize(doc, node_id, page_x, page_y);
            return;
        }
        if let Some(scrollbar) = control.and_then(crate::node::OverflowControl::scrollbar)
            && doc.scrollbar_is_live(scrollbar)
        {
            doc.drag_mode = DragMode::ScrollbarDrag(ScrollbarDragState {
                scrollbar,
                last_pos: match scrollbar.axis {
                    AbsoluteAxis::Horizontal => page_x,
                    AbsoluteAxis::Vertical => page_y,
                },
            });
            doc.invalidate_paint_epochs_for_node(scrollbar.node_id);
            doc.shell_provider.request_redraw();
            press_scrollbar(doc, scrollbar, dispatch_event);
            return;
        }
    }

    if button == MouseEventButton::Main
        && doc.date_pointer(hit.node_id, page_x, page_y, dispatch_event)
    {
        return;
    }

    if button == MouseEventButton::Main
        && doc.nodes[hit.node_id]
            .element_data()
            .is_some_and(|el| el.is_range_input() && !el.is_disabled())
    {
        doc.clear_text_selection();
        doc.start_range_drag(hit.node_id, page_x, dispatch_event);
        return;
    }

    // Use hit.node_id for determining the actual clicked element.
    // This may differ from `target` for anonymous blocks (which are layout children
    // but not DOM children), so we use the hit result for text selection.
    let actual_target = hit.node_id;

    match classify_click_target(doc, actual_target) {
        ClickTarget::Disabled => (),
        ClickTarget::SelectableText => {
            if button == MouseEventButton::Main
                && let Some(id) = pointer_focus_target(doc, actual_target)
            {
                super::focus_node(doc, id, dispatch_event);
            }
            // Handle text selection for non-input elements
            if let Some((inline_root_id, byte_offset)) = doc.find_text_position(page_x, page_y) {
                doc.set_text_selection(inline_root_id, byte_offset, inline_root_id, byte_offset);
                doc.shell_provider.request_redraw();
            } else {
                doc.clear_text_selection();
            }
        }
        ClickTarget::TextInput {
            content_box_offset,
            scroll,
        } => {
            focus_text_input_at_hit(doc, hit, content_box_offset, scroll, mods, dispatch_event);
        }
    }
}

fn focus_text_input_at_hit(
    doc: &mut BaseDocument,
    hit: HitResult,
    content_box_offset: taffy::Point<f32>,
    scroll: taffy::Point<f64>,
    mods: Modifiers,
    dispatch_event: &mut dyn FnMut(DomEvent),
) {
    // Clear general text selection when focusing a text input
    doc.clear_text_selection();

    let tx = f64::from(hit.x - content_box_offset.x) * doc.viewport.scale_f64() + scroll.x;
    let ty = f64::from(hit.y - content_box_offset.y) * doc.viewport.scale_f64() + scroll.y;
    let target_x = super::f64_to_f32(tx);
    let target_y = super::f64_to_f32(ty);

    // Now get mutable access to the text input
    let click_count = doc.click_count;
    if let Some(el) = doc.nodes[hit.node_id].data.downcast_element_mut()
        && let SpecialElementData::TextInput(ref mut text_input_data) = el.special_data
    {
        let mut font_ctx = doc
            .font_ctx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut driver = text_input_data
            .editor
            .driver(&mut font_ctx, &mut doc.layout_ctx);

        match click_count {
            1 => {
                if mods.shift() {
                    driver.shift_click_extension(target_x, target_y);
                } else {
                    driver.move_to_point(target_x, target_y);
                }
            }
            2 => driver.select_word_at_point(target_x, target_y),
            _ => driver.select_hard_line_at_point(target_x, target_y),
        }

        drop(font_ctx);
    }

    generate_focus_events(
        doc,
        &mut |doc| {
            doc.set_focus_from_pointer(hit.node_id);
        },
        dispatch_event,
    );
}

pub(crate) fn handle_pointerup<F: FnMut(DomEvent)>(
    doc: &mut BaseDocument,
    target: NodeId,
    event: &PageframePointerEvent,
    mut dispatch_event: F,
) {
    if doc.devtools().highlight_hover {
        if let Some(mut node) = doc.get_node(target) {
            if event.button == MouseEventButton::Secondary
                && let Some(parent_id) = node.layout_parent.get()
                && let Some(parent) = doc.get_node(parent_id)
            {
                node = parent;
            }
            doc.debug_log_node(node.id);
        }
        doc.devtools_mut().highlight_hover = false;
        return;
    }

    // Reset Document's drag state to DragMode::None, storing the state
    // locally for use within this function
    let drag_mode = doc.drag_mode.take();

    // Don't dispatch click if we were doing a text selection drag or panning
    // the document with a touch
    let do_click = matches!(
        drag_mode,
        DragMode::None | DragMode::Resize(_) | DragMode::Range(_)
    );

    if let DragMode::Range(state) = drag_mode {
        doc.finish_range_drag(state, &mut dispatch_event);
    }

    // Repaint so a dragged scrollbar thumb drops its active styling, and
    // restart its fade-out delay now that the drag no longer holds it shown
    if let DragMode::ScrollbarDrag(state) = &drag_mode {
        doc.show_scrollbars(state.scrollbar.node_id);
        doc.shell_provider.request_redraw();
    }

    let time_ms = now_millis();

    if let DragMode::Panning(state) = &drag_mode
        && let Some(fling) = state.generate_fling(time_ms)
    {
        doc.scroll_animation = ScrollAnimationState::Fling(fling);
        doc.shell_provider.request_redraw();
    }

    // Dispatch a click event
    if do_click && event.button == MouseEventButton::Main {
        dispatch_event(DomEvent::new(target, DomEventData::Click(event.clone())));
    }

    // Dispatch a context menu event
    if do_click && event.button == MouseEventButton::Secondary {
        dispatch_event(DomEvent::new(
            target,
            DomEventData::ContextMenu(event.clone()),
        ));
    }
}

fn handle_checkbox_click(
    doc: &mut BaseDocument,
    node_id: NodeId,
    dispatch_event: &mut dyn FnMut(DomEvent),
) {
    let mut is_checked = false;
    doc.set_indeterminate(node_id, false);
    doc.snapshot_node_and(node_id, ElementState::CHECKED, |node| {
        if let Some(el) = node.element_data_mut() {
            is_checked = BaseDocument::toggle_checkbox(el);
        }
        node.mark_ancestors_dirty();
    });
    doc.flush_form_state(node_id);
    doc.invalidate_paint_epochs_for_node(node_id);
    let value = is_checked.to_string();
    dispatch_event(DomEvent::new(
        node_id,
        DomEventData::Input(PageframeInputEvent { value }),
    ));
    generate_focus_events(
        doc,
        &mut |doc| {
            doc.set_focus_from_pointer(node_id);
        },
        dispatch_event,
    );
}

fn handle_radio_click(
    doc: &mut BaseDocument,
    node_id: NodeId,
    has_checkbox_data: bool,
    dispatch_event: &mut dyn FnMut(DomEvent),
) {
    if has_checkbox_data {
        doc.toggle_radio(node_id);
    }
    let value = String::from("true");
    dispatch_event(DomEvent::new(
        node_id,
        DomEventData::Input(PageframeInputEvent { value }),
    ));
    generate_focus_events(
        doc,
        &mut |doc| {
            doc.set_focus_from_pointer(node_id);
        },
        dispatch_event,
    );
}

fn activate_label(
    doc: &mut BaseDocument,
    label: NodeId,
    event: &PageframePointerEvent,
    dispatch_event: &mut dyn FnMut(DomEvent),
) -> bool {
    let Some(id) = doc.label_control(label) else {
        return false;
    };
    let target = &doc.nodes[id];
    if target.is_disabled() || doc.is_inert(id) {
        return false;
    }
    let click = target.synthetic_click_event_data(event.mods);
    super::focus_node(doc, id, dispatch_event);
    dispatch_event(DomEvent::new(id, DomEventData::Click(click)));
    true
}

fn submits_form(element: &crate::node::ElementData) -> bool {
    matches!(element.input_type().as_deref(), Some("submit" | "reset"))
        || element.is_submit_button()
}

fn activate_button(doc: &mut BaseDocument, id: NodeId, submits: bool) {
    let form_action = submits && doc.controls_to_form.contains_key(&id);
    if form_action || !doc.activate_invoker(id) {
        activate_form_button(doc, id);
    }
}

fn activate_form_button(doc: &mut BaseDocument, id: NodeId) {
    let Some(&form) = doc.controls_to_form.get(&id) else {
        return;
    };
    let Some(element) = doc.nodes[id].element_data() else {
        return;
    };
    let submits = match element.input_type().as_deref() {
        Some("reset") => {
            doc.reset_form(form);
            return;
        }
        Some("submit") => true,
        _ => element.is_submit_button(),
    };
    if !submits {
        return;
    }
    if doc.form_targets_dialog(form, id)
        && let Some(dialog) = doc.nearest_dialog(form)
    {
        let value = element.attr(local_name!("value")).map(str::to_owned);
        doc.close_dialog(dialog, value.as_deref());
        return;
    }
    doc.submit_form(form, id);
}

fn handle_element_click(
    doc: &mut BaseDocument,
    node_id: NodeId,
    event: &PageframePointerEvent,
    dispatch_event: &mut dyn FnMut(DomEvent),
) -> bool {
    #[cfg(feature = "file-input")]
    if let Some(parent) = doc.nodes[node_id].parent
        && doc.is_file_input(parent)
    {
        return false;
    }
    let Some(el) = doc.nodes[node_id].data.downcast_element_mut() else {
        return false;
    };

    if el.is_disabled() || matches!(el.special_data, SpecialElementData::TextInput(_)) {
        return true;
    }

    if matches!(el.special_data, SpecialElementData::DateField(_)) {
        doc.date_click(node_id, event.page_x(), event.page_y(), dispatch_event);
        return true;
    }
    match el.name.local {
        local_name!("select") => {
            generate_focus_events(
                doc,
                &mut |doc| {
                    doc.set_focus_from_pointer(node_id);
                },
                dispatch_event,
            );
            doc.click_select(node_id, event.page_x(), event.page_y(), dispatch_event);
            return true;
        }
        local_name!("input") if el.input_type().as_deref() == Some("checkbox") => {
            handle_checkbox_click(doc, node_id, dispatch_event);
            return true;
        }
        local_name!("input") if el.input_type().as_deref() == Some("radio") => {
            let has_checkbox_data = el.checkbox_input_checked().is_some();
            handle_radio_click(doc, node_id, has_checkbox_data, dispatch_event);
            return true;
        }
        local_name!("summary") => {
            // Activating the first <summary> of a <details> element toggles
            // the details' `open` attribute (expand/collapse).
            if let Some(parent_id) = doc.nodes[node_id].parent {
                let parent = &doc.nodes[parent_id];
                let is_first_summary = parent
                    .data
                    .is_element_with_tag_name(&local_name!("details"))
                    && parent.children.iter().copied().find(|&child_id| {
                        doc.nodes[child_id]
                            .data
                            .is_element_with_tag_name(&local_name!("summary"))
                    }) == Some(node_id);

                if is_first_summary {
                    doc.toggle_details_open(parent_id);
                    generate_focus_events(
                        doc,
                        &mut |doc| {
                            doc.set_focus_from_pointer(node_id);
                        },
                        dispatch_event,
                    );
                    return true;
                }
            }
        }
        local_name!("label") => return activate_label(doc, node_id, event, dispatch_event),
        local_name!("a") => {
            if let Some(href) = el.attr(local_name!("href")).map(str::to_string) {
                if let Some(url) = doc.url.resolve_relative(&href) {
                    // If the link only differs from the current document URL by its
                    // fragment (this includes links whose href is just `#fragment`),
                    // perform in-page fragment navigation (scrolling) instead of a
                    // full navigation.
                    if url.fragment().is_some() && doc.url.is_same_document(&url) {
                        doc.scroll_to_fragment(url.fragment().unwrap_or_default());
                    } else {
                        doc.navigation_provider.navigate_to(NavigationOptions::new(
                            url,
                            None,
                            doc.id(),
                        ));
                    }
                } else {
                    #[cfg(feature = "tracing")]
                    tracing::warn!("{href} is not parseable as a url. : {:?}", *doc.url);
                }
                return true;
            }
            #[cfg(feature = "tracing")]
            tracing::info!("Clicked link without href: {:?}", el.attrs());
        }
        _ if el.is_button_input() || el.name.local == local_name!("button") => {
            let submits = submits_form(el);
            activate_button(doc, node_id, submits);
            return true;
        }
        #[cfg(feature = "file-input")]
        local_name!("input") if el.input_type().as_deref() == Some("file") => {
            super::files::choose(doc, node_id, dispatch_event);
            return true;
        }
        _ if el.is_labelable() => return true,
        _ => {}
    }

    false
}

pub(crate) fn handle_click(
    doc: &mut BaseDocument,
    target: NodeId,
    event: &PageframePointerEvent,
    dispatch_event: &mut dyn FnMut(DomEvent),
) {
    let double_click_event = event.clone();

    let mut maybe_node_id = Some(target);
    let mut matched = false;
    while let Some(node_id) = maybe_node_id {
        let toggle = event.mods.contains(crate::util::ACTION_MOD);
        if let Some(select) = doc.click_list_option(node_id, toggle, dispatch_event) {
            generate_focus_events(
                doc,
                &mut |doc| {
                    doc.set_focus_from_pointer(select);
                },
                dispatch_event,
            );
            matched = true;
            break;
        }
        if handle_element_click(doc, node_id, event, dispatch_event) {
            matched = true;
            break;
        }
        // No match. Recurse up to parent.
        maybe_node_id = doc.nodes[node_id].parent;
    }

    // If nothing is matched then clear focus
    if !matched && !doc.has_focus_in_modal() && pointer_focus_target(doc, target).is_none() {
        generate_focus_events(doc, &mut |doc| doc.clear_focus(), dispatch_event);
    }

    // Dispatch double-click event if this is the second click in quick succession
    // (click_count was already computed in handle_mousedown)
    if doc.click_count == 2 {
        dispatch_event(DomEvent::new(
            target,
            DomEventData::DoubleClick(double_click_event),
        ));
    }
}

pub(crate) fn handle_wheel<F: FnMut(DomEvent)>(
    doc: &mut BaseDocument,
    _: NodeId,
    event: &PageframeWheelEvent,
    mut dispatch_event: F,
) {
    let (scroll_x, scroll_y) = match event.delta {
        PageframeWheelDelta::Lines(dx, dy) => (dx * 20.0, dy * 20.0),
        PageframeWheelDelta::Pixels(dx, dy) => (dx, dy),
    };
    let rows = if scroll_y > 0.0 { -3 } else { 3 };
    if scroll_y != 0.0 && doc.scroll_select_popup(event.page_x(), event.page_y(), rows) {
        return;
    }

    let has_changed = doc.scroll_chain_by(
        doc.get_hover_node_id(),
        scroll_x,
        scroll_y,
        &mut dispatch_event,
    );
    if has_changed {
        doc.shell_provider.request_redraw();
    }
}

fn resize_local(doc: &BaseDocument, node_id: NodeId, page_x: f32, page_y: f32) -> (f64, f64) {
    let node = &doc.nodes[node_id];
    let scroll = node.scroll_offset();
    let origin = node.absolute_position(0.0, 0.0);
    let scale = doc.viewport().scale_f64();
    (
        ((f64::from(page_x) - f64::from(origin.x) - scroll.x) * scale).floor(),
        ((f64::from(page_y) - f64::from(origin.y) - scroll.y) * scale).floor(),
    )
}

fn device_size(doc: &BaseDocument, node_id: NodeId) -> (f64, f64) {
    let size = doc.nodes[node_id].final_layout().size;
    let scale = doc.viewport().scale_f64();
    (
        (f64::from(size.width) * scale).round(),
        (f64::from(size.height) * scale).round(),
    )
}

fn start_resize(doc: &mut BaseDocument, node_id: NodeId, page_x: f32, page_y: f32) {
    doc.drag_mode = DragMode::Resize(ResizeDragState {
        node_id,
        start: resize_local(doc, node_id, page_x, page_y),
        start_size: device_size(doc, node_id),
    });
    doc.update_cursor();
}

fn resize_to(doc: &mut BaseDocument, state: ResizeDragState, page_x: f32, page_y: f32) -> bool {
    use style::computed_values::box_sizing::T as BoxSizing;
    use style::values::computed::Resize;
    let node_id = state.node_id;
    let Some(node) = doc.nodes.get(node_id) else {
        return false;
    };
    let resize = node.resize();
    let Some(style) = node.primary_styles() else {
        return false;
    };
    if resize == Resize::None {
        return false;
    }
    let border_box = style.clone_box_sizing() == BoxSizing::BorderBox;
    drop(style);
    let on_left = node.resizer_on_left();
    let layout = node.final_layout();
    let scale = doc.viewport().scale_f64();
    let current = (f64::from(layout.size.width), f64::from(layout.size.height));
    let edges = |sides: [f32; 4]| {
        if border_box {
            0.0
        } else {
            sides.into_iter().map(f64::from).sum()
        }
    };
    let extra_w = edges([
        layout.border.left,
        layout.border.right,
        layout.padding.left,
        layout.padding.right,
    ]);
    let extra_h = edges([
        layout.border.top,
        layout.border.bottom,
        layout.padding.top,
        layout.padding.bottom,
    ]);
    let local = resize_local(doc, node_id, page_x, page_y);
    let device_w = if on_left {
        device_size(doc, node_id).0 - local.0 + state.start.0
    } else {
        local.0 - state.start.0 + state.start_size.0
    };
    let device_h = local.1 - state.start.1 + state.start_size.1;
    let minimum = crate::node::resizer_size(scale) / scale;
    let diff_w = (device_w / scale).trunc().max(minimum) - current.0;
    let diff_h = (device_h / scale).trunc().max(minimum) - current.1;
    let resize_width = diff_w != 0.0 && resize != Resize::Vertical;
    let resize_height = diff_h != 0.0 && resize != Resize::Horizontal;
    if resize_width {
        let width = (current.0 - extra_w + diff_w).round().max(0.0);
        doc.set_style_property(node_id, "width", &format!("{width}px"));
    }
    if resize_height {
        let height = (current.1 - extra_h + diff_h).round().max(0.0);
        doc.set_style_property(node_id, "height", &format!("{height}px"));
    }
    resize_width || resize_height
}
