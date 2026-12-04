//! Programmatic input synthesis.
//!
//! Free functions construct raw Pageframe input events; methods on [`Harness`] synthesize
//! complete interactions (click, tap, drag, typing) and dispatch them through the
//! document's real event pipeline.

use std::sync::Arc;

use keyboard_types::{Code, Key, Location, Modifiers};
use pageframe_dom::Document;
use pageframe_traits::events::{
    KeyState, MouseEventButton, MouseEventButtons, PageframeImeEvent, PageframeKeyEvent,
    PageframePointerEvent, PageframePointerId, PageframeWheelDelta, PageframeWheelEvent, Point,
    PointerCoords, PointerDetails, UiEvent,
};
use smol_str::SmolStr;

use crate::Harness;

fn coords(pos_x: f32, pos_y: f32) -> PointerCoords {
    PointerCoords {
        page_x: pos_x,
        page_y: pos_y,
        screen_x: pos_x,
        screen_y: pos_y,
        client_x: pos_x,
        client_y: pos_y,
    }
}

fn u32_to_f32(value: u32) -> f32 {
    let [lo0, lo1, hi0, hi1] = value.to_le_bytes();
    let low = u16::from_le_bytes([lo0, lo1]);
    let high = u16::from_le_bytes([hi0, hi1]);
    f32::from(high).mul_add(65_536.0, f32::from(low))
}

/// Construct a [`PageframePointerEvent`] at page coordinates `(pos_x, pos_y)`
#[must_use]
pub fn pointer_event(
    id: PageframePointerId,
    pos_x: f32,
    pos_y: f32,
    button: MouseEventButton,
    buttons: MouseEventButtons,
    mods: Modifiers,
) -> PageframePointerEvent {
    PageframePointerEvent {
        id,
        is_primary: true,
        coords: coords(pos_x, pos_y),
        button,
        buttons,
        mods,
        details: PointerDetails::default(),
        element: Point::default(),
        active_pointers: Arc::default(),
    }
}

/// Construct a main-button mouse [`PageframePointerEvent`] at page coordinates `(pos_x, pos_y)`
#[must_use]
pub fn mouse_pointer_event(pos_x: f32, pos_y: f32) -> PageframePointerEvent {
    pointer_event(
        PageframePointerId::Mouse,
        pos_x,
        pos_y,
        MouseEventButton::Main,
        MouseEventButtons::from(MouseEventButton::Main),
        Modifiers::default(),
    )
}

/// Construct a finger [`PageframePointerEvent`] at page coordinates `(pos_x, pos_y)`
#[must_use]
pub fn touch_pointer_event(finger: u64, pos_x: f32, pos_y: f32) -> PageframePointerEvent {
    pointer_event(
        PageframePointerId::Finger(finger),
        pos_x,
        pos_y,
        MouseEventButton::Main,
        MouseEventButtons::from(MouseEventButton::Main),
        Modifiers::default(),
    )
}

/// Construct a [`PageframeKeyEvent`] for `key` in the given `state`.
///
/// For [`Key::Character`] keys, `text` is populated with the character(s) on press.
#[must_use]
pub fn key_event(key: Key, state: KeyState, modifiers: Modifiers) -> PageframeKeyEvent {
    let text = match (&key, state) {
        (Key::Character(text), KeyState::Pressed) => Some(SmolStr::new(text)),
        _ => None,
    };
    PageframeKeyEvent {
        key,
        code: Code::Unidentified,
        modifiers,
        location: Location::Standard,
        is_auto_repeating: false,
        is_composing: false,
        state,
        text,
    }
}

impl<D: Document> Harness<D> {
    /// Click (pointer down + up) the center of the first element matching `selector`
    pub fn click(&mut self, selector: &str) {
        let (pos_x, pos_y) = self.center_of(selector);
        self.click_at(pos_x, pos_y);
    }

    /// Click (pointer down + up) at page coordinates `(pos_x, pos_y)`
    pub fn click_at(&mut self, pos_x: f32, pos_y: f32) {
        let event = mouse_pointer_event(pos_x, pos_y);
        self.dispatch(UiEvent::PointerDown(event.clone()));
        self.dispatch(UiEvent::PointerUp(event));
        self.pump();
    }

    pub fn click_at_with(&mut self, pos_x: f32, pos_y: f32, modifiers: Modifiers) {
        let mut event = mouse_pointer_event(pos_x, pos_y);
        event.mods = modifiers;
        self.dispatch(UiEvent::PointerDown(event.clone()));
        self.dispatch(UiEvent::PointerUp(event));
        self.pump();
    }

    /// Press the main mouse button at page coordinates `(pos_x, pos_y)`
    pub fn mouse_down_at(&mut self, pos_x: f32, pos_y: f32) {
        self.dispatch(UiEvent::PointerDown(mouse_pointer_event(pos_x, pos_y)));
        self.pump();
    }

    /// Release the main mouse button at page coordinates `(pos_x, pos_y)`
    pub fn mouse_up_at(&mut self, pos_x: f32, pos_y: f32) {
        self.dispatch(UiEvent::PointerUp(mouse_pointer_event(pos_x, pos_y)));
        self.pump();
    }

    /// Move the mouse (no buttons pressed) to page coordinates `(pos_x, pos_y)`
    pub fn move_mouse_to(&mut self, pos_x: f32, pos_y: f32) {
        let event = pointer_event(
            PageframePointerId::Mouse,
            pos_x,
            pos_y,
            MouseEventButton::Main,
            MouseEventButtons::empty(),
            Modifiers::default(),
        );
        self.dispatch(UiEvent::PointerMove(event));
        self.pump();
    }

    /// Drag the mouse from `(from_x, from_y)` to `(to_x, to_y)` with the main button
    /// pressed, moving in `steps` increments
    pub fn drag(&mut self, from: (f32, f32), to: (f32, f32), steps: u32) {
        let steps = steps.max(1);
        let total_steps = u32_to_f32(steps);
        self.dispatch(UiEvent::PointerDown(mouse_pointer_event(from.0, from.1)));
        for step in 1..=steps {
            let progress = u32_to_f32(step) / total_steps;
            let pos_x = from.0 + (to.0 - from.0) * progress;
            let pos_y = from.1 + (to.1 - from.1) * progress;
            self.dispatch(UiEvent::PointerMove(mouse_pointer_event(pos_x, pos_y)));
        }
        self.dispatch(UiEvent::PointerUp(mouse_pointer_event(to.0, to.1)));
        self.pump();
    }

    /// Tap (touch down + up) the center of the first element matching `selector`
    pub fn tap(&mut self, selector: &str) {
        let (pos_x, pos_y) = self.center_of(selector);
        self.tap_at(pos_x, pos_y);
    }

    /// Tap (touch down + up) at page coordinates `(pos_x, pos_y)`
    pub fn tap_at(&mut self, pos_x: f32, pos_y: f32) {
        let event = touch_pointer_event(0, pos_x, pos_y);
        self.dispatch(UiEvent::PointerDown(event.clone()));
        self.dispatch(UiEvent::PointerUp(event));
        self.pump();
    }

    /// Press `finger` down at page coordinates `(pos_x, pos_y)`
    pub fn touch_down(&mut self, finger: u64, pos_x: f32, pos_y: f32) {
        self.dispatch(UiEvent::PointerDown(touch_pointer_event(
            finger, pos_x, pos_y,
        )));
        self.pump();
    }

    /// Move `finger` to page coordinates `(pos_x, pos_y)`
    pub fn touch_move(&mut self, finger: u64, pos_x: f32, pos_y: f32) {
        self.dispatch(UiEvent::PointerMove(touch_pointer_event(
            finger, pos_x, pos_y,
        )));
        self.pump();
    }

    /// Lift `finger` at page coordinates `(pos_x, pos_y)`
    pub fn touch_up(&mut self, finger: u64, pos_x: f32, pos_y: f32) {
        self.dispatch(UiEvent::PointerUp(touch_pointer_event(
            finger, pos_x, pos_y,
        )));
        self.pump();
    }

    /// Scroll with the mouse wheel at page coordinates `(pos_x, pos_y)` by `(delta_x, delta_y)` pixels.
    ///
    /// Negative `delta_y` scrolls the content down (like rolling the wheel towards you).
    /// The mouse is first moved to `(pos_x, pos_y)` so the wheel targets the hovered element.
    pub fn wheel_at(&mut self, pos_x: f32, pos_y: f32, delta_x: f64, delta_y: f64) {
        self.move_mouse_to(pos_x, pos_y);
        let event = PageframeWheelEvent {
            delta: PageframeWheelDelta::Pixels(delta_x, delta_y),
            coords: coords(pos_x, pos_y),
            buttons: MouseEventButtons::empty(),
            mods: Modifiers::default(),
            element: Point::default(),
        };
        self.dispatch(UiEvent::Wheel(event));
        self.pump();
    }

    /// Press and release `key`
    pub fn press(&mut self, key: Key) {
        self.press_with(key, Modifiers::default());
    }

    /// Press and release `key` with `modifiers` held
    pub fn press_with(&mut self, key: Key, modifiers: Modifiers) {
        self.dispatch(UiEvent::KeyDown(key_event(
            key.clone(),
            KeyState::Pressed,
            modifiers,
        )));
        self.dispatch(UiEvent::KeyUp(key_event(
            key,
            KeyState::Released,
            modifiers,
        )));
        self.pump();
    }

    /// Type `text` into the currently focused element, one character at a time
    pub fn type_text(&mut self, text: &str) {
        for ch in text.chars() {
            self.press(Key::Character(ch.to_string()));
        }
    }

    /// Dispatch an IME event
    pub fn ime(&mut self, event: PageframeImeEvent) {
        self.dispatch(UiEvent::Ime(event));
        self.pump();
    }
}
