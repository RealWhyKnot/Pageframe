//! Integration with pageframe-dom's event driver

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::task::Waker;

use pageframe_dom::{BaseDocument, Document, EventHandler, NodeId};
use pageframe_traits::events::{DomEvent, DomEventData, EventState};
use url::Url;

use crate::clock::ScriptClock;
use crate::dom::listeners::has_inline_attr;
use crate::fetch::ScriptFetcher;
use crate::runtime::ScriptRuntime;
use crate::state::ReadyState;

/// An [`EventHandler`] which dispatches DOM events to JavaScript event listeners
/// before Pageframe's default actions run, booting Boa on demand when an event
/// hits an element carrying a matching inline `on*` HTML attribute.
pub(crate) struct ScriptEventHandler<'doc> {
    pub runtime: &'doc mut Option<ScriptRuntime>,
    pub inner: Rc<RefCell<BaseDocument>>,
    pub base_url: Option<&'doc Url>,
    pub fetcher: &'doc Rc<RefCell<Box<dyn ScriptFetcher>>>,
    pub clock: &'doc ScriptClock,
    pub waker: &'doc Arc<Mutex<Option<Waker>>>,
    pub scripts_executed: bool,
}

impl ScriptEventHandler<'_> {
    fn chain_has_inline_handler(doc: &BaseDocument, chain: &[NodeId], event: &DomEvent) -> bool {
        let name = event.name();
        if chain
            .iter()
            .any(|node_id| has_inline_attr(doc, *node_id, name))
        {
            return true;
        }
        if matches!(event.data, DomEventData::Input(_))
            && doc
                .get_node(event.target)
                .and_then(pageframe_dom::Node::element_data)
                .is_some_and(|element| {
                    element.name.local == pageframe_dom::local_name!("input")
                        && matches!(element.input_type().as_deref(), Some("checkbox" | "radio"))
                })
        {
            return chain
                .iter()
                .any(|node_id| has_inline_attr(doc, *node_id, "change"));
        }
        false
    }
}

impl EventHandler for ScriptEventHandler<'_> {
    fn handle_event(
        &mut self,
        chain: &[NodeId],
        event: &mut DomEvent,
        doc: &mut dyn Document,
        event_state: &mut EventState,
    ) {
        if self.runtime.is_none() {
            let needs_runtime = {
                let inner = doc.inner();
                Self::chain_has_inline_handler(&inner, chain, event)
                    || (matches!(event.data, DomEventData::Click(_))
                        && crate::runtime::events::fragment_link(&inner, chain).is_some())
            };
            if !needs_runtime {
                return;
            }
            let mut runtime = ScriptRuntime::new(
                Rc::clone(&self.inner),
                self.base_url,
                Rc::clone(self.fetcher),
                self.clock.clone(),
                Arc::clone(self.waker),
            );
            if self.scripts_executed {
                runtime.set_ready_state(ReadyState::Complete);
            }
            runtime.sync_named_element_globals();
            *self.runtime = Some(runtime);
        }
        if let Some(runtime) = self.runtime.as_mut() {
            runtime.dispatch_dom_event(chain, event, event_state);
        }
    }
}
