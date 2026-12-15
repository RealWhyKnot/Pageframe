use keyboard_types::{Code, Key, Modifiers, NamedKey};
use pageframe_traits::events::{
    KeyState, MouseEventButton, PageframeImeEvent, PageframeKeyEvent, PageframeWheelDelta,
};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::keyboard::{Key as WindowKey, ModifiersState, PhysicalKey};

use super::HostInputEvent;

#[derive(Default)]
pub struct WinitInput {
    mods: Modifiers,
}

fn mods_from(state: ModifiersState) -> Modifiers {
    let mut mods = Modifiers::empty();
    mods.set(Modifiers::SHIFT, state.shift_key());
    mods.set(Modifiers::CONTROL, state.control_key());
    mods.set(Modifiers::ALT, state.alt_key());
    mods.set(Modifiers::META, state.meta_key());
    mods
}

fn button_from(button: MouseButton) -> Option<MouseEventButton> {
    match button {
        MouseButton::Left => Some(MouseEventButton::Main),
        MouseButton::Right => Some(MouseEventButton::Secondary),
        MouseButton::Middle => Some(MouseEventButton::Auxiliary),
        MouseButton::Back => Some(MouseEventButton::Fourth),
        MouseButton::Forward => Some(MouseEventButton::Fifth),
        _ => None,
    }
}

fn key_from(event: &winit::event::KeyEvent, mods: Modifiers) -> PageframeKeyEvent {
    let key = match &event.logical_key {
        WindowKey::Named(key) => Key::Named(*key),
        WindowKey::Character(text) => Key::Character(text.to_string()),
        WindowKey::Unidentified(_) => Key::Named(NamedKey::Unidentified),
        WindowKey::Dead(_) => Key::Named(NamedKey::Dead),
    };
    let code = match event.physical_key {
        PhysicalKey::Code(code) => code,
        PhysicalKey::Unidentified(_) => Code::Unidentified,
    };
    PageframeKeyEvent {
        key,
        code,
        modifiers: mods,
        location: event.location,
        is_auto_repeating: event.repeat,
        is_composing: false,
        state: if event.state == ElementState::Pressed {
            KeyState::Pressed
        } else {
            KeyState::Released
        },
        text: event.text.clone(),
    }
}

fn ime_from(ime: &Ime) -> PageframeImeEvent {
    match ime {
        Ime::Commit(text) => PageframeImeEvent::Commit(text.clone()),
        Ime::Preedit(text, cursor) => PageframeImeEvent::Preedit(text.clone(), *cursor),
        Ime::Enabled => PageframeImeEvent::Enabled,
        Ime::Disabled => PageframeImeEvent::Disabled,
        Ime::DeleteSurrounding {
            before_bytes,
            after_bytes,
        } => PageframeImeEvent::DeleteSurrounding {
            before_bytes: *before_bytes,
            after_bytes: *after_bytes,
        },
    }
}

impl WinitInput {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn modifiers(&self) -> Modifiers {
        self.mods
    }

    pub fn translate(&mut self, event: &WindowEvent) -> Option<HostInputEvent> {
        Some(match event {
            WindowEvent::SurfaceResized(size) => HostInputEvent::Resized {
                width: size.width,
                height: size.height,
            },
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                HostInputEvent::ScaleFactorChanged(*scale_factor)
            }
            WindowEvent::PointerMoved {
                position,
                primary: true,
                ..
            } => HostInputEvent::PointerMoved {
                x: position.x,
                y: position.y,
            },
            WindowEvent::PointerLeft { primary: true, .. } => HostInputEvent::PointerLeft,
            WindowEvent::PointerButton {
                button,
                position,
                state,
                primary: true,
                ..
            } => {
                let button = button_from(button.clone().mouse_button()?)?;
                if state.is_pressed() {
                    HostInputEvent::PointerDown {
                        x: position.x,
                        y: position.y,
                        button,
                    }
                } else {
                    HostInputEvent::PointerUp {
                        x: position.x,
                        y: position.y,
                        button,
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => HostInputEvent::Wheel(match delta {
                MouseScrollDelta::LineDelta(columns, lines) => {
                    PageframeWheelDelta::Lines(f64::from(*columns), f64::from(*lines))
                }
                MouseScrollDelta::PixelDelta(at) => PageframeWheelDelta::Pixels(at.x, at.y),
                _ => return None,
            }),
            WindowEvent::ModifiersChanged(modifiers) => {
                self.mods = mods_from(modifiers.state());
                HostInputEvent::ModifiersChanged(self.mods)
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let key = key_from(event, self.mods);
                if event.state == ElementState::Pressed {
                    HostInputEvent::KeyDown(key)
                } else {
                    HostInputEvent::KeyUp(key)
                }
            }
            WindowEvent::Ime(ime) => HostInputEvent::Ime(ime_from(ime)),
            WindowEvent::Focused(focused) => HostInputEvent::Focused(*focused),
            _ => return None,
        })
    }
}
