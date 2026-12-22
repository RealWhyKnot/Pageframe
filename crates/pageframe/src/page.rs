use std::task::Context as TaskContext;

use pageframe_dom::{DocGuard, DocGuardMut, Document, EventDriver, EventHandler};
use pageframe_html::HtmlDocument;
use pageframe_traits::NodeId;
use pageframe_traits::events::{DomEvent, EventState, UiEvent};
use selectors::SelectorList;
use style::selector_parser::SelectorImpl;

use crate::event::Event;
use crate::events::EventKind;
use crate::ui::Ui;

pub(crate) type Callback<State> = Box<dyn FnMut(&mut State, &mut Ui<'_>, &mut Event<'_>)>;

pub(crate) struct Handler<State> {
    pub(crate) kind: EventKind,
    pub(crate) selector: SelectorList<SelectorImpl>,
    pub(crate) callback: Callback<State>,
}

pub struct Page<State> {
    doc: HtmlDocument,
    state: State,
    handlers: Vec<Handler<State>>,
}

impl<State> Page<State> {
    pub(crate) fn new(doc: HtmlDocument, state: State, handlers: Vec<Handler<State>>) -> Self {
        Self {
            doc,
            state,
            handlers,
        }
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut State {
        &mut self.state
    }

    pub fn ui(&mut self) -> Ui<'_> {
        Ui::new(&mut self.doc)
    }

    pub fn update(&mut self, change: impl FnOnce(&mut State, &mut Ui<'_>)) {
        change(&mut self.state, &mut Ui::new(&mut self.doc));
        self.flush_queued_events();
    }

    fn flush_queued_events(&mut self) -> bool {
        if !self.doc.inner().has_queued_events() {
            return false;
        }
        let dispatch = Dispatch {
            state: &mut self.state,
            handlers: &mut self.handlers,
        };
        EventDriver::new(&mut self.doc, dispatch).flush_queued_events();
        true
    }
}

struct Dispatch<'page, State> {
    state: &'page mut State,
    handlers: &'page mut [Handler<State>],
}

impl<State> EventHandler for Dispatch<'_, State> {
    fn handle_event(
        &mut self,
        chain: &[NodeId],
        event: &mut DomEvent,
        doc: &mut dyn Document,
        event_state: &mut EventState,
    ) {
        let kind = event.data.kind();
        if !self.handlers.iter().any(|handler| handler.kind == kind) {
            return;
        }
        let mut guard = doc.inner_mut();
        for &node in chain {
            for handler in self.handlers.iter_mut().filter(|item| item.kind == kind) {
                let matches = guard
                    .get_node(node)
                    .is_some_and(|target| target.matches_selector_raw(&handler.selector));
                if matches {
                    let mut ui = Ui::new(&mut guard);
                    let mut current = Event::new(&event.data, event.target, node, event_state);
                    (handler.callback)(self.state, &mut ui, &mut current);
                }
            }
            if event_state.propagation_is_stopped() {
                break;
            }
        }
        if guard.get_node(event.target).is_none() {
            event_state.prevent_default();
        }
        drop(guard);
    }
}

impl<State: 'static> Document for Page<State> {
    fn inner(&self) -> DocGuard<'_> {
        self.doc.inner()
    }

    fn inner_mut(&mut self) -> DocGuardMut<'_> {
        self.doc.inner_mut()
    }

    fn handle_ui_event(&mut self, event: UiEvent) {
        let dispatch = Dispatch {
            state: &mut self.state,
            handlers: &mut self.handlers,
        };
        let mut driver = EventDriver::new(&mut self.doc, dispatch);
        driver.handle_ui_event(event);
    }

    fn poll(&mut self, _: Option<TaskContext>) -> bool {
        self.flush_queued_events()
    }
}
