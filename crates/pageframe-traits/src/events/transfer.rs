use std::path::PathBuf;
use std::sync::Arc;

use keyboard_types::Modifiers;

use super::{Point, PointerCoords};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ToggleState {
    Open,
    Closed,
}

impl ToggleState {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
        }
    }

    #[must_use]
    pub fn from_open(open: bool) -> Self {
        if open { Self::Open } else { Self::Closed }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PageframeToggleEvent {
    pub old_state: ToggleState,
    pub new_state: ToggleState,
}

impl PageframeToggleEvent {
    #[must_use]
    pub fn opening() -> Self {
        Self {
            old_state: ToggleState::Closed,
            new_state: ToggleState::Open,
        }
    }

    #[must_use]
    pub fn closing() -> Self {
        Self {
            old_state: ToggleState::Open,
            new_state: ToggleState::Closed,
        }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum DropEffect {
    #[default]
    None,
    Copy,
    Move,
    Link,
}

impl DropEffect {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Copy => "copy",
            Self::Move => "move",
            Self::Link => "link",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "none" => Some(Self::None),
            "copy" => Some(Self::Copy),
            "move" => Some(Self::Move),
            "link" => Some(Self::Link),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PageframeDragEvent {
    pub coords: PointerCoords,
    pub element: Point<f32>,
    pub mods: Modifiers,
    pub files: Arc<[PathBuf]>,
}

impl PageframeDragEvent {
    #[must_use]
    pub fn new(coords: PointerCoords, mods: Modifiers, files: Arc<[PathBuf]>) -> Self {
        Self {
            coords,
            element: Point::default(),
            mods,
            files,
        }
    }

    #[must_use]
    pub fn page_x(&self) -> f32 {
        self.coords.page_x
    }

    #[must_use]
    pub fn page_y(&self) -> f32 {
        self.coords.page_y
    }
}
