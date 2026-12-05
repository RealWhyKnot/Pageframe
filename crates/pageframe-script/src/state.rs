//! Shared state accessible from both the Rust side (`ScriptDocument`) and the
//! JavaScript side (native functions registered with the Boa `Context`).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use boa_engine::object::JsObject;
use boa_engine::{Finalize, JsData, Trace};
use pageframe_dom::{BaseDocument, NodeId};
use url::Url;

use crate::clock::ScriptClock;
use crate::fetch::ScriptFetcher;
use crate::timers::TimerQueue;

/// Prototype objects for the DOM wrapper classes
pub(crate) struct DomProtos {
    pub node: JsObject,
    pub element: JsObject,
    pub character_data: JsObject,
    pub document: JsObject,
    pub event: JsObject,
    pub style: JsObject,
    pub computed_style: JsObject,
}

/// The document's `readyState`
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ReadyState {
    #[default]
    Loading,
    Interactive,
    Complete,
}

impl ReadyState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Interactive => "interactive",
            Self::Complete => "complete",
        }
    }
}

/// An event listener registered via `addEventListener`
#[derive(Clone)]
pub(crate) struct Listener {
    pub callback: JsObject,
    pub capture: bool,
    pub once: bool,
    pub handler: bool,
}

pub(crate) type ListenerMap = HashMap<String, Vec<Listener>>;

/// State owned by the script runtime but shared (via `Rc`) with the native
/// functions exposed to JavaScript.
///
/// Note: this struct stores Boa GC handles (`JsObject`s) in ordinary Rust
/// collections. That is sound because Boa GC handles held outside of the GC
/// heap act as roots (they keep their referents alive).
#[derive(Default)]
pub(crate) struct RuntimeState {
    /// Prototypes for DOM wrapper objects. Set once during runtime initialisation.
    pub protos: Option<DomProtos>,
    /// Cache of JS wrapper objects, keyed by node id.
    ///
    /// DOM wrappers must be cached so that a given DOM node is always represented
    /// by the *same* JS object: scripts rely on object identity (`===`) and on
    /// expando properties persisting across accesses.
    pub node_wrappers: HashMap<NodeId, JsObject>,
    /// The document's single JS Selection wrapper.
    pub selection: Option<JsObject>,
    /// Event listeners registered on nodes, keyed by node id then event type.
    pub node_listeners: HashMap<NodeId, ListenerMap>,
    /// Inline `on<event>` HTML attributes explicitly suppressed via `el.on<event> = null`
    /// (or a non-callable value), so stale DOM attributes are not re-compiled.
    pub cleared_inline_handlers: HashMap<NodeId, HashSet<String>>,
    /// Event listeners registered on `window`.
    pub window_listeners: ListenerMap,
    /// Pending timers (`setTimeout`/`setInterval`/`requestAnimationFrame`)
    pub timers: TimerQueue,
    /// The clock driving timer deadlines and `Date`
    pub clock: ScriptClock,
    /// Messages sent from JavaScript to the embedder via the
    /// `__pageframe_send_message` native function. Drained with
    /// [`ScriptDocument::take_messages`](crate::ScriptDocument::take_messages).
    pub outbound_messages: Vec<String>,
    /// The value exposed as `document.readyState`
    pub ready_state: ReadyState,
    /// Uncaught JavaScript errors (from script loading/evaluation, event
    /// listeners, timer callbacks and promise jobs). Drained with
    /// [`ScriptDocument::take_js_errors`](crate::ScriptDocument::take_js_errors).
    pub uncaught_errors: Vec<String>,
    pub js_logs: crate::runtime::JsLogLimiter,
    /// Set while a window `error` event is being dispatched for an uncaught
    /// exception, so that exceptions thrown by `error` handlers themselves are
    /// only recorded and not re-dispatched
    pub dispatching_error_event: bool,
    /// The document base URL, against which `fetch()` URLs are resolved
    pub base_url: Option<Url>,
    /// Fetcher backing `fetch()` (shared with `<script src>` and module loading)
    pub fetcher: Option<Rc<RefCell<Box<dyn ScriptFetcher>>>>,
    pub net: crate::net::NetQueue,
    pub time_origin: Option<web_time::Instant>,
    pub watched_images: Vec<NodeId>,
    pub media_snapshot: Option<(u32, u32, u32, bool)>,
    pub random_keys: std::collections::hash_map::RandomState,
    pub random_counter: u64,
    pub mutations: crate::dom::mutations::MutationQueue,
    pub ipc_outbound: Vec<crate::ipc::IpcMessage>,
    pub url_changes: Vec<Url>,
    pub canvas: crate::canvas::CanvasRegistry,
    pub media: crate::media::MediaRegistry,
    /// Bitmask of lazily-loaded JS bootstrap modules that have been evaluated.
    pub loaded_modules: u16,
    /// Native lazy-bootstrap trap state and cleanup entries.
    pub lazy: crate::runtime::native_bootstrap::lazy::LazyState,
    /// Native IPC pending requests and channel subscriptions.
    pub ipc: crate::runtime::native_bootstrap::ipc::IpcState,
    /// Shared prototype for `Element.prototype.classList` (`DOMTokenList`) objects.
    pub token_list_proto: Option<JsObject>,
    /// Core `DOMException` constructor cached during native bootstrap.
    pub dom_exception_ctor: Option<JsObject>,
    /// Core `Event` constructor cached right after core bootstrap (immune to user global overrides).
    pub event_ctor: Option<JsObject>,
    /// Core `EventTarget` constructor cached right after core bootstrap (immune to user global overrides).
    pub event_target_ctor: Option<JsObject>,
    /// Detached subtree roots retained while JS wrappers or mutation records may reference them.
    pub detached_nodes: HashSet<NodeId>,
    /// Approximate external native heap bytes allocated since the last forced Boa GC.
    pub external_bytes_since_gc: usize,
}

/// Maximum number of errors stored in [`RuntimeState::uncaught_errors`] between
/// drains, so that memory use is bounded for embedders which never drain them
const MAX_STORED_ERRORS: usize = 256;

/// External native allocation pressure threshold before prompting Boa's mark-sweep GC.
const EXTERNAL_GC_THRESHOLD_BYTES: usize = 16 * 1024 * 1024;

impl RuntimeState {
    /// Record an error for the embedder to collect via
    /// [`ScriptDocument::take_js_errors`](crate::ScriptDocument::take_js_errors).
    /// Errors beyond [`MAX_STORED_ERRORS`] are dropped (with a marker) until the
    /// stored errors are drained.
    pub(crate) fn record_error(&mut self, message: String) {
        use std::cmp::Ordering;
        match self.uncaught_errors.len().cmp(&MAX_STORED_ERRORS) {
            Ordering::Less => self.uncaught_errors.push(message),
            Ordering::Equal => self
                .uncaught_errors
                .push("(further errors suppressed)".to_string()),
            Ordering::Greater => {}
        }
    }

    pub(crate) fn high_res_now(&self) -> f64 {
        self.high_res_time_at(self.clock.now())
    }

    pub(crate) fn high_res_time_at(&self, now: web_time::Instant) -> f64 {
        let elapsed = self
            .time_origin
            .map_or_default(|origin| now.saturating_duration_since(origin));
        (elapsed.as_secs_f64() * 10_000.0).floor() / 10.0
    }

    pub(crate) fn watch_image(&mut self, node_id: NodeId) {
        if !self.watched_images.contains(&node_id) {
            self.watched_images.push(node_id);
        }
    }

    pub(crate) fn random_bytes(&mut self, count: usize) -> Vec<u8> {
        use std::hash::BuildHasher;
        let mut bytes = Vec::with_capacity(count + 8);
        while bytes.len() < count {
            self.random_counter = self.random_counter.wrapping_add(1);
            let word = self.random_keys.hash_one(self.random_counter);
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        bytes.truncate(count);
        bytes
    }

    pub(crate) fn note_external_allocation(&mut self, bytes: usize) -> bool {
        self.external_bytes_since_gc = self.external_bytes_since_gc.saturating_add(bytes);
        if self.external_bytes_since_gc >= EXTERNAL_GC_THRESHOLD_BYTES {
            self.external_bytes_since_gc = 0;
            true
        } else {
            false
        }
    }

    pub(crate) fn protos(&self) -> &DomProtos {
        self.protos
            .as_ref()
            .expect("DOM prototypes not initialised")
    }
}

/// Account for approximate external native memory growth (canvas bitmaps, large
/// HTML fragments, fetch response buffers) and trigger a Boa GC cycle when the
/// accumulated pressure crosses [`EXTERNAL_GC_THRESHOLD_BYTES`].
///
/// Callers must NOT hold active `RefCell` borrows on `ctx.state` or `ctx.doc`.
pub(crate) fn account_external_bytes(ctx: &DomCtx, bytes: usize) {
    if bytes == 0 {
        return;
    }
    let should_collect = ctx.state.borrow_mut().note_external_allocation(bytes);
    if should_collect {
        boa_gc::force_collect();
    }
}

/// Cloneable handle to the document and the runtime state. This is stored as
/// host-defined data on the Boa [`Context`](boa_engine::Context) so that native
/// functions can access the DOM.
#[derive(Clone, Trace, Finalize, JsData)]
pub(crate) struct DomCtx {
    #[unsafe_ignore_trace]
    pub doc: Rc<RefCell<BaseDocument>>,
    #[unsafe_ignore_trace]
    pub state: Rc<RefCell<RuntimeState>>,
}

impl DomCtx {
    pub(crate) fn new(doc: Rc<RefCell<BaseDocument>>) -> Self {
        Self {
            doc,
            state: Rc::new(RefCell::new(RuntimeState::default())),
        }
    }
}
