//! [`ScriptDocument`]: a [`Document`] implementation with JavaScript support

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context as TaskContext, Waker};

use pageframe_dom::{BaseDocument, DocGuard, DocGuardMut, Document, DocumentConfig, EventDriver};
use pageframe_html::{DocumentHtmlParser, HtmlProvider};
use pageframe_traits::events::{DomEvent, UiEvent};
use url::Url;
use web_time::Instant;

use crate::clock::ScriptClock;
use crate::event_handler::ScriptEventHandler;
use crate::fetch::{DefaultScriptFetcher, FetchError, ScriptFetcher, document_may_load};
use crate::runtime::ScriptRuntime;
use crate::state::ReadyState;

/// A `<script>` element found in the document
struct PendingScript {
    src: Option<String>,
    inline_text: String,
    is_module: bool,
}

/// Result of a single pre-boot DOM scan for scripts, media elements, and `<body onload>`.
struct DocumentScan {
    scripts: Vec<PendingScript>,
    has_media: bool,
    has_body_onload: bool,
}

/// A [`Document`] which executes `<script>` tags with Boa and exposes DOM APIs
/// backed by `pageframe-dom`. Boa is initialized lazily on demand so static
/// pages without scripts, media elements, or triggered event handlers pay zero
/// JS startup cost.
pub struct ScriptDocument {
    inner: Rc<RefCell<BaseDocument>>,
    runtime: Option<ScriptRuntime>,
    base_url: Option<Url>,
    /// Shared with the module loader registered on the Boa context
    fetcher: Rc<RefCell<Box<dyn ScriptFetcher>>>,
    clock: ScriptClock,
    scripts_executed: bool,

    // Timer wakeups: a background thread which wakes the event loop (via the
    // `Waker` passed to `poll`) when the next JS timer is due.
    waker: Arc<Mutex<Option<Waker>>>,
    timer_thread: Option<Sender<Instant>>,
    timer_thread_enabled: bool,
}

impl ScriptDocument {
    /// Parse HTML into a [`ScriptDocument`] without booting Boa or running scripts yet.
    #[must_use]
    pub fn from_html(html: &str, mut config: DocumentConfig) -> Self {
        if config.html_parser_provider.is_none() {
            config.html_parser_provider = Some(Arc::new(HtmlProvider));
        }

        let mut doc = BaseDocument::new(config);
        let mut mutr = doc.mutate();
        DocumentHtmlParser::parse_into_mutator(&mut mutr, html);
        drop(mutr);

        Self::from_base_document(doc)
    }

    /// Wrap an already-parsed [`BaseDocument`] in a [`ScriptDocument`] without booting Boa.
    pub fn from_base_document(doc: BaseDocument) -> Self {
        // The default base url (set when `DocumentConfig.base_url` is `None`) is a
        // meaningless data url. Treat it as "no base url".
        let base_url = Some(doc.base_url().clone()).filter(|url| url.scheme() != "data");

        let inner = Rc::new(RefCell::new(doc));
        let fetcher: Rc<RefCell<Box<dyn ScriptFetcher>>> =
            Rc::new(RefCell::new(Box::new(DefaultScriptFetcher)));

        Self {
            inner,
            runtime: None,
            base_url,
            fetcher,
            clock: ScriptClock::default(),
            scripts_executed: false,
            waker: Arc::new(Mutex::new(None)),
            timer_thread: None,
            timer_thread_enabled: true,
        }
    }

    #[cfg(test)]
    pub(crate) fn has_runtime(&self) -> bool {
        self.runtime.is_some()
    }

    #[cfg(test)]
    pub(crate) fn loaded_modules(&self) -> u16 {
        self.runtime
            .as_ref()
            .map_or(0, |runtime| runtime.ctx.state.borrow().loaded_modules)
    }

    fn ensure_runtime(&mut self) -> &mut ScriptRuntime {
        let scripts_executed = self.scripts_executed;
        let inner = &self.inner;
        let base_url = self.base_url.as_ref();
        let fetcher = &self.fetcher;
        let clock = &self.clock;
        let waker = &self.waker;
        self.runtime.get_or_insert_with(|| {
            let mut runtime = ScriptRuntime::new(
                Rc::clone(inner),
                base_url,
                Rc::clone(fetcher),
                clock.clone(),
                Arc::clone(waker),
            );
            if scripts_executed {
                runtime.set_ready_state(ReadyState::Complete);
            }
            runtime
        })
    }

    /// Disable the background timer wakeup thread (for embedders polling manually).
    #[must_use]
    pub fn without_timer_thread(mut self) -> Self {
        self.timer_thread_enabled = false;
        self
    }

    /// Switch the document clock (`Date` and timers) to virtual time, advancing
    /// only via [`advance_clock_to`](Self::advance_clock_to).
    #[must_use]
    pub fn with_virtual_time(self) -> Self {
        self.clock.make_virtual();
        self
    }

    /// The current time according to the document's clock (virtual or real)
    #[must_use]
    pub fn clock_now(&self) -> Instant {
        self.clock.now()
    }

    /// Advance a virtual clock to `deadline` (never backwards). Does nothing
    /// unless [`with_virtual_time`](Self::with_virtual_time) was used.
    pub fn advance_clock_to(&mut self, deadline: Instant) {
        self.clock.advance_to(deadline);
    }

    /// Override the [`ScriptFetcher`] used to load external (`src="..."`) scripts
    /// and ES module imports. The default fetcher supports `file:` and `data:` URLs.
    #[must_use]
    pub fn with_fetcher(self, fetcher: impl ScriptFetcher) -> Self {
        *self.fetcher.borrow_mut() = Box::new(fetcher);
        self
    }

    /// Execute the document's `<script>` elements in document order, then fire
    /// the `DOMContentLoaded` and `load` events.
    ///
    /// Does nothing if scripts have already been executed, and skips booting
    /// Boa on static pages with no `<script>`, `<audio>`/`<video>`, or `<body onload>`.
    pub fn execute_scripts(&mut self) {
        if self.scripts_executed {
            return;
        }
        self.scripts_executed = true;

        let scan = self.scan_document();
        if self.runtime.is_none()
            && scan.scripts.is_empty()
            && !scan.has_media
            && !scan.has_body_onload
        {
            return;
        }

        let base_url = self.base_url.clone();
        let fetcher = Rc::clone(&self.fetcher);
        let runtime = self.ensure_runtime();
        runtime.set_ready_state(ReadyState::Loading);
        if scan.has_media {
            crate::media::scan(&runtime.ctx);
        }

        for script in scan.scripts {
            // HTML named element access: elements with ids are exposed as globals
            runtime.sync_named_element_globals();
            let (code, url) = match script.src {
                Some(src) => {
                    let Some(url) = resolve_script_url(base_url.as_ref(), &src) else {
                        record_runtime_error(
                            runtime,
                            format!("could not resolve script URL {src:?}"),
                        );
                        continue;
                    };
                    if !document_may_load(base_url.as_ref(), &url) {
                        record_runtime_error(
                            runtime,
                            format!(
                                "failed to fetch script {url}: {}",
                                FetchError::Forbidden(url.clone())
                            ),
                        );
                        continue;
                    }
                    let fetch_result = fetcher.borrow().fetch(&url);
                    let code = match fetch_result {
                        Ok(code) => code,
                        Err(error) => {
                            record_runtime_error(
                                runtime,
                                format!("failed to fetch script {url}: {error}"),
                            );
                            continue;
                        }
                    };
                    (code, Some(url))
                }
                None => (script.inline_text, None),
            };

            if script.is_module {
                // Inline modules resolve imports against the document base URL
                let module_url = url.or_else(|| base_url.clone());
                runtime.eval_module(&code, module_url.as_ref());
            } else {
                let description = url
                    .as_ref()
                    .map_or("<inline script>", Url::as_str)
                    .to_string();
                runtime.eval(&code, &description);
            }
        }

        runtime.set_ready_state(ReadyState::Interactive);
        runtime.dispatch_document_event("DOMContentLoaded");
        runtime.set_ready_state(ReadyState::Complete);
        runtime.install_body_onload_attribute();
        runtime.dispatch_window_event("load");

        self.request_redraw();
        self.arm_timer_thread();
    }

    /// The resolved URLs of the document's external (`<script src="...">`) scripts,
    /// in document order, omitting those the document may not load
    /// (see [`document_may_load`]).
    ///
    /// The [`ScriptFetcher`] API is synchronous, so embedders with asynchronous
    /// networking can use this to prefetch script sources before calling
    /// [`execute_scripts`](Self::execute_scripts), and then serve them from memory
    /// via a custom fetcher (see [`with_fetcher`](Self::with_fetcher)).
    #[must_use]
    pub fn external_script_urls(&self) -> Vec<Url> {
        self.scan_document()
            .scripts
            .iter()
            .filter_map(|script| script.src.as_deref())
            .filter_map(|src| resolve_script_url(self.base_url.as_ref(), src))
            .filter(|url| document_may_load(self.base_url.as_ref(), url))
            .collect()
    }

    /// Evaluate arbitrary JavaScript code in the document's script context
    pub fn eval(&mut self, code: &str) {
        let runtime = self.ensure_runtime();
        runtime.sync_named_element_globals();
        runtime.eval(code, "<eval>");
        self.request_redraw();
        self.arm_timer_thread();
    }

    #[must_use]
    pub fn pending_network_requests(&self) -> usize {
        self.runtime
            .as_ref()
            .map_or(0, ScriptRuntime::pending_network_requests)
    }

    /// Drain messages sent from JavaScript via the global
    /// `__pageframe_send_message(message)` native function.
    ///
    /// This provides a simple JS -> embedder communication channel (used, for
    /// example, by the WPT runner to collect testharness.js results).
    pub fn take_messages(&mut self) -> Vec<String> {
        self.runtime.as_mut().map_or_else(Vec::new, |runtime| {
            std::mem::take(&mut runtime.ctx.state.borrow_mut().outbound_messages)
        })
    }

    pub fn take_ipc(&mut self) -> Vec<crate::IpcMessage> {
        self.runtime.as_mut().map_or_else(Vec::new, |runtime| {
            std::mem::take(&mut runtime.ctx.state.borrow_mut().ipc_outbound)
        })
    }

    pub fn take_url_changes(&mut self) -> Vec<Url> {
        self.runtime.as_mut().map_or_else(Vec::new, |runtime| {
            std::mem::take(&mut runtime.ctx.state.borrow_mut().url_changes)
        })
    }

    pub fn settle_ipc(&mut self, id: u64, result: Result<&str, &str>) {
        let runtime = self.ensure_runtime();
        crate::ipc::settle(runtime, id, result);
        self.after_script();
    }

    pub fn emit_ipc(&mut self, channel: &str, payload_json: &str) {
        let runtime = self.ensure_runtime();
        crate::ipc::emit(runtime, channel, payload_json);
        self.after_script();
    }

    pub fn dispatch_window_event(&mut self, name: &str) {
        if self.runtime.is_none() {
            let body_has_handler = {
                let doc = self.inner.borrow();
                doc.find_body_node()
                    .is_some_and(|body| crate::dom::listeners::has_inline_attr(&doc, body.id, name))
            };
            if !body_has_handler {
                return;
            }
            let runtime = self.ensure_runtime();
            runtime.sync_named_element_globals();
            if name == "load" {
                runtime.install_body_onload_attribute();
            }
        }
        if let Some(runtime) = &mut self.runtime {
            crate::ipc::dispatch_window_event(runtime, name);
            self.after_script();
        }
    }

    pub fn set_hidden(&mut self, hidden: bool) -> bool {
        if let Some(runtime) = &mut self.runtime {
            let changed = runtime.set_hidden(hidden);
            if changed {
                self.after_script();
            }
            changed
        } else {
            self.inner.borrow_mut().set_page_hidden(hidden)
        }
    }

    #[must_use]
    pub fn is_hidden(&self) -> bool {
        self.inner.borrow().is_page_hidden()
    }

    fn after_script(&mut self) {
        self.request_redraw();
        self.arm_timer_thread();
    }

    /// Drain uncaught JavaScript errors (from script loading/evaluation, event
    /// listeners, timer callbacks and promise jobs).
    ///
    /// Errors are captured rather than printed: it is up to the embedder to
    /// drain them and decide how to surface them (log, record as test
    /// failures, ...). At most 256 errors are retained between drains. When the
    /// `tracing` feature is enabled errors are additionally logged via
    /// [`tracing::error!`].
    pub fn take_js_errors(&mut self) -> Vec<String> {
        self.runtime.as_mut().map_or_else(Vec::new, |runtime| {
            std::mem::take(&mut runtime.ctx.state.borrow_mut().uncaught_errors)
        })
    }

    /// The deadline of the soonest pending JS timer (if any).
    ///
    /// Embedders which drive the document manually (rather than through an
    /// event loop `Waker`) can sleep until this deadline and then call
    /// [`poll`](Document::poll) to run due timers.
    #[must_use]
    pub fn next_timer_deadline(&self) -> Option<Instant> {
        self.runtime
            .as_ref()
            .and_then(ScriptRuntime::next_timer_deadline)
    }

    fn run_event_driver(&mut self, run: impl FnOnce(&mut EventDriver<'_, ScriptEventHandler<'_>>)) {
        let handler = ScriptEventHandler {
            runtime: &mut self.runtime,
            inner: Rc::clone(&self.inner),
            base_url: self.base_url.as_ref(),
            fetcher: &self.fetcher,
            clock: &self.clock,
            waker: &self.waker,
            scripts_executed: self.scripts_executed,
        };
        let mut driver = EventDriver::new(&mut self.inner, handler);
        run(&mut driver);

        if self.runtime.is_some() {
            self.request_redraw();
            self.arm_timer_thread();
        }
    }

    /// Dispatch a synthetic DOM event (e.g. a click created with
    /// [`Node::synthetic_click_event`](pageframe_dom::Node::synthetic_click_event))
    /// through the document's event driver.
    pub fn dispatch_dom_event(&mut self, event: DomEvent) {
        self.run_event_driver(|driver| driver.handle_dom_event(event));
    }

    /// Walk the document once to collect `<script>` elements in document order
    /// and detect `<audio>`/`<video>` elements or `<body onload="...">`.
    fn scan_document(&self) -> DocumentScan {
        let doc = self.inner.borrow();
        let mut scripts = Vec::new();
        let mut has_media = false;
        let mut has_body_onload = false;
        let mut stack = vec![doc.root_node().id];

        while let Some(node_id) = stack.pop() {
            let Some(node) = doc.get_node(node_id) else {
                continue;
            };

            if let Some(element) = node.element_data() {
                if element.name.local == pageframe_dom::local_name!("script") {
                    let script_type = element
                        .attr(pageframe_dom::local_name!("type"))
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase();
                    let is_js = matches!(
                        script_type.as_str(),
                        "" | "text/javascript" | "application/javascript" | "module"
                    );
                    if is_js {
                        scripts.push(PendingScript {
                            src: element
                                .attr(pageframe_dom::local_name!("src"))
                                .map(str::to_string),
                            inline_text: node.text_content(),
                            is_module: script_type == "module",
                        });
                    }
                    continue;
                }
                if element.name.local == pageframe_dom::local_name!("audio")
                    || element.name.local == pageframe_dom::local_name!("video")
                {
                    has_media = true;
                } else if element.name.local == pageframe_dom::local_name!("body")
                    && element.attr(pageframe_dom::local_name!("onload")).is_some()
                {
                    has_body_onload = true;
                }
            }

            stack.extend(node.children.iter().rev().copied());
        }

        DocumentScan {
            scripts,
            has_media,
            has_body_onload,
        }
    }

    fn request_redraw(&self) {
        if let Some(runtime) = &self.runtime {
            crate::canvas::flush(&runtime.ctx);
        }
        self.inner.borrow().shell_provider.request_redraw();
    }

    /// Ensure the timer thread is armed to wake the event loop when the next
    /// JS timer is due.
    fn arm_timer_thread(&mut self) {
        if !self.timer_thread_enabled {
            return;
        }
        let Some(deadline) = self
            .runtime
            .as_ref()
            .and_then(ScriptRuntime::next_timer_deadline)
        else {
            return;
        };

        let sender = self.timer_thread.get_or_insert_with(|| {
            let (sender, deadlines) = channel::<Instant>();
            let waker = Arc::clone(&self.waker);
            std::thread::Builder::new()
                .name("pageframe-script-timers".to_string())
                .spawn(move || crate::timers::timer_thread_main(&deadlines, &waker))
                .expect("failed to spawn timer thread");
            sender
        });

        // If the thread has exited (channel disconnected) drop the sender so a
        // new thread is spawned next time.
        if sender.send(deadline).is_err() {
            self.timer_thread = None;
        }
    }
}

/// Resolve a script `src` attribute against the document's base URL
fn resolve_script_url(base_url: Option<&Url>, src: &str) -> Option<Url> {
    match base_url {
        Some(base) => base.join(src).ok(),
        None => Url::parse(src).ok(),
    }
}

/// Record an error for collection via [`ScriptDocument::take_js_errors`]
fn record_runtime_error(runtime: &mut ScriptRuntime, message: String) {
    #[cfg(feature = "tracing")]
    tracing::error!("pageframe-script: {message}");
    runtime.ctx.state.borrow_mut().record_error(message);
}

impl Drop for ScriptDocument {
    fn drop(&mut self) {
        if let Some(runtime) = &self.runtime {
            crate::media::close_all(&runtime.ctx);
        }
    }
}

impl Document for ScriptDocument {
    fn inner(&self) -> DocGuard<'_> {
        DocGuard::RefCell(self.inner.borrow())
    }

    fn inner_mut(&mut self) -> DocGuardMut<'_> {
        DocGuardMut::RefCell(self.inner.borrow_mut())
    }

    fn handle_ui_event(&mut self, event: UiEvent) {
        self.run_event_driver(|driver| driver.handle_ui_event(event));
    }

    fn poll(&mut self, task_context: Option<TaskContext>) -> bool {
        // Store the waker so the timer thread can wake the event loop
        if let Some(cx) = &task_context {
            let mut waker = self.waker.lock().unwrap_or_else(PoisonError::into_inner);
            let stale = waker.as_ref().is_none_or(|old| !old.will_wake(cx.waker()));
            if stale {
                *waker = Some(cx.waker().clone());
            }
        }

        // Execute scripts on first poll if they haven't been run explicitly
        let mut ran = false;
        if !self.scripts_executed {
            self.execute_scripts();
            ran = self.runtime.is_some();
        }

        let Some(runtime) = &mut self.runtime else {
            return ran;
        };

        ran |= runtime.deliver_network();
        ran |= runtime.deliver_image_events();
        ran |= runtime.deliver_media_changes();
        let (media_ran, media_redraw) = runtime.deliver_media();
        ran |= media_ran;
        if media_redraw {
            self.inner.borrow().shell_provider.request_redraw();
        }
        ran |= runtime.run_due_timers();
        crate::canvas::flush(&runtime.ctx);
        self.arm_timer_thread();
        ran
    }
}
