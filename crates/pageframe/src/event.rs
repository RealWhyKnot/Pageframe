use keyboard_types::Key;
use pageframe_traits::NodeId;
use pageframe_traits::events::EventState;

use crate::events::{EventData, EventKind};

pub struct Event<'event> {
    data: &'event EventData,
    target: NodeId,
    current: NodeId,
    state: &'event mut EventState,
}

impl<'event> Event<'event> {
    pub(crate) fn new(
        data: &'event EventData,
        target: NodeId,
        current: NodeId,
        state: &'event mut EventState,
    ) -> Self {
        Self {
            data,
            target,
            current,
            state,
        }
    }

    #[must_use]
    pub fn kind(&self) -> EventKind {
        self.data.kind()
    }

    #[must_use]
    pub fn data(&self) -> &EventData {
        self.data
    }

    #[must_use]
    pub fn target(&self) -> NodeId {
        self.target
    }

    #[must_use]
    pub fn current_target(&self) -> NodeId {
        self.current
    }

    #[must_use]
    pub fn value(&self) -> Option<&str> {
        match self.data {
            EventData::Input(input) | EventData::Change(input) => Some(&input.value),
            _ => None,
        }
    }

    #[must_use]
    pub fn key(&self) -> Option<&Key> {
        match self.data {
            EventData::KeyDown(key) | EventData::KeyUp(key) | EventData::KeyPress(key) => {
                Some(&key.key)
            }
            _ => None,
        }
    }

    pub fn prevent_default(&mut self) {
        self.state.prevent_default();
    }

    pub fn stop_propagation(&mut self) {
        self.state.stop_propagation();
    }
}
