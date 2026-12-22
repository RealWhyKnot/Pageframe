use std::str::FromStr;

#[derive(Copy, Clone, Debug, PartialEq)]
#[repr(u8)]
pub enum DomEventKind {
    PointerMove,
    PointerDown,
    PointerUp,
    PointerCancel,
    PointerEnter,
    PointerLeave,
    PointerOver,
    PointerOut,

    MouseMove,
    MouseDown,
    MouseUp,
    MouseEnter,
    MouseLeave,
    MouseOver,
    MouseOut,

    TouchStart,
    TouchMove,
    TouchEnd,
    TouchCancel,

    Scroll,
    ScrollEnd,
    Wheel,

    Click,
    ContextMenu,
    DoubleClick,

    KeyPress,
    KeyDown,
    KeyUp,
    Input,
    Change,
    Ime,

    Focus,
    Blur,
    FocusIn,
    FocusOut,

    AppleStandardKeybinding,

    BeforeToggle,
    Toggle,
    Cancel,
    Close,

    DragEnter,
    DragOver,
    DragLeave,
    Drop,
}
impl DomEventKind {
    #[must_use]
    #[expect(
        clippy::as_conversions,
        reason = "fieldless repr(u8) enum discriminant"
    )]
    pub fn discriminant(self) -> u8 {
        self as u8
    }
}
impl FromStr for DomEventKind {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, ()> {
        match s.trim_start_matches("on") {
            "pointermove" => Ok(Self::PointerMove),
            "pointerdown" => Ok(Self::PointerDown),
            "pointerup" => Ok(Self::PointerUp),
            "pointercancel" => Ok(Self::PointerCancel),
            "pointerenter" => Ok(Self::PointerEnter),
            "pointerleave" => Ok(Self::PointerLeave),
            "pointerover" => Ok(Self::PointerOver),
            "pointerout" => Ok(Self::PointerOut),

            "mousemove" => Ok(Self::MouseMove),
            "mousedown" => Ok(Self::MouseDown),
            "mouseup" => Ok(Self::MouseUp),
            "mouseenter" => Ok(Self::MouseEnter),
            "mouseleave" => Ok(Self::MouseLeave),
            "mouseover" => Ok(Self::MouseOver),
            "mouseout" => Ok(Self::MouseOut),

            "touchstart" => Ok(Self::TouchStart),
            "touchmove" => Ok(Self::TouchMove),
            "touchend" => Ok(Self::TouchEnd),
            "touchcancel" => Ok(Self::TouchCancel),

            "scroll" => Ok(Self::Scroll),
            "scrollend" => Ok(Self::ScrollEnd),
            "wheel" => Ok(Self::Wheel),

            "click" => Ok(Self::Click),
            "contextmenu" => Ok(Self::ContextMenu),
            "dblclick" => Ok(Self::DoubleClick),

            "keypress" => Ok(Self::KeyPress),
            "keydown" => Ok(Self::KeyDown),
            "keyup" => Ok(Self::KeyUp),
            "input" => Ok(Self::Input),
            "change" => Ok(Self::Change),
            "composition" => Ok(Self::Ime),

            "focus" => Ok(Self::Focus),
            "blur" => Ok(Self::Blur),
            "focusin" => Ok(Self::FocusIn),
            "focusout" => Ok(Self::FocusOut),

            "beforetoggle" => Ok(Self::BeforeToggle),
            "toggle" => Ok(Self::Toggle),
            "cancel" => Ok(Self::Cancel),
            "close" => Ok(Self::Close),

            "dragenter" => Ok(Self::DragEnter),
            "dragover" => Ok(Self::DragOver),
            "dragleave" => Ok(Self::DragLeave),
            "drop" => Ok(Self::Drop),
            _ => Err(()),
        }
    }
}
