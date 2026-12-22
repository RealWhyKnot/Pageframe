use crate::PageframeShellProvider;
use crate::convert_events::{
    button_source_to_pageframe, color_scheme_to_theme, pointer_kind_to_pageframe,
    pointer_source_to_pageframe, pointer_source_to_pageframe_details, theme_to_color_scheme,
    winit_ime_to_pageframe, winit_key_event_to_pageframe, winit_modifiers_to_kbt_modifiers,
};
use crate::event::{PageframeShellEvent, PageframeShellProxy, create_waker};
use pageframe_dom::Document;
use pageframe_paint::{paint_canvas, paint_scene};
use pageframe_render::WindowRenderer;
#[cfg(feature = "vello")]
use pageframe_render::{FrameStatus, VelloWindowRenderer};
use pageframe_traits::events::{
    MouseEventButton, MouseEventButtons, PageframePointerEvent, PageframePointerId,
    PageframeWheelDelta, PageframeWheelEvent, Point, PointerCoords, PointerDetails, UiEvent,
};
use pageframe_traits::shell::Viewport;
use winit::dpi::{LogicalPosition, PhysicalInsets, PhysicalPosition, PhysicalSize};
use winit::keyboard::PhysicalKey;

use atomic_refcell::AtomicRefCell;
use std::any::Any;
use std::sync::Arc;
use std::task::Waker;
use web_time::{Duration, Instant};
use winit::event::{
    ButtonSource, ElementState, KeyEvent, MouseButton, MouseScrollDelta, PointerKind, PointerSource,
};
use winit::event_loop::ActiveEventLoop;
use winit::window::{Theme, WindowAttributes, WindowId};
use winit::{event::Modifiers, event::WindowEvent, keyboard::KeyCode, window::Window};

#[cfg(feature = "accessibility")]
use crate::accessibility::AccessibilityState;

// Ignore safe_area_insets on macOS because we don't want to avoid
// drawing in the titlebar.
#[cfg(target_os = "macos")]
fn get_safe_area_insets(_window: &dyn Window) -> PhysicalInsets<u32> {
    PhysicalInsets::default()
}
#[cfg(not(target_os = "macos"))]
fn get_safe_area_insets(window: &dyn Window) -> PhysicalInsets<u32> {
    window.safe_area()
}

fn f64_to_f32(value: f64) -> f32 {
    LogicalPosition::new(value, 0.0).cast::<f32>().x
}

const FRAME_RETRY: Duration = Duration::from_millis(16);
#[cfg(feature = "vello")]
const GPU_BUSY_RETRY: Duration = Duration::from_millis(2);
const RENDERER_RETRY: Duration = Duration::from_millis(250);

#[derive(Copy, Clone, PartialEq, Eq)]
enum FrameOutcome {
    Presented,
    Retry(Duration),
    #[cfg(feature = "vello")]
    DeviceLost,
}

pub struct WindowConfig<Rend: WindowRenderer> {
    doc: Box<dyn Document>,
    pub(crate) attributes: WindowAttributes,
    renderer: Rend,
}

impl<Rend: WindowRenderer> WindowConfig<Rend> {
    pub fn new(doc: Box<dyn Document>, renderer: Rend) -> Self {
        Self::with_attributes(doc, renderer, WindowAttributes::default())
    }

    pub fn with_attributes(
        doc: Box<dyn Document>,
        renderer: Rend,
        attributes: WindowAttributes,
    ) -> Self {
        WindowConfig {
            doc,
            attributes,
            renderer,
        }
    }
}

pub struct View<Rend: WindowRenderer> {
    pub doc: Box<dyn Document>,

    pub renderer: Rend,
    pub waker: Option<Waker>,

    pub proxy: PageframeShellProxy,
    pub window: Arc<dyn Window>,

    /// The state of the keyboard modifiers (ctrl, shift, etc). Winit/Tao don't track these for us so we
    /// need to store them in order to have access to them when processing keypress events
    pub theme_override: Option<Theme>,
    pub keyboard_modifiers: Modifiers,
    pub buttons: MouseEventButtons,
    pub pointer_pos: PhysicalPosition<f64>,
    /// The non-mouse pointers (touch/pen) that are currently pressed, in the
    /// order they were pressed.
    ///
    /// This serves two purposes:
    /// - Multi-touch: it is cloned (cheaply, via [`Arc`]) into every dispatched
    ///   [`PageframePointerEvent`] so that touch events can report all concurrent
    ///   touches via their `touches` list.
    /// - Cancellation detection: winit signals a cancelled touch with a
    ///   [`WindowEvent::PointerLeft`] that is *not* preceded by a
    ///   [`WindowEvent::PointerButton`] with [`ElementState::Released`]. If a
    ///   pointer is still in this list when it leaves, it was cancelled.
    ///
    /// The events stored here always have an empty `active_pointers` list to
    /// avoid a reference cycle.
    pub active_events: Arc<AtomicRefCell<Vec<PageframePointerEvent>>>,
    pub animation_timer: Option<Instant>,
    retry_redraw_at: Option<Instant>,
    surfaces_available: bool,
    pub is_visible: bool,
    pub safe_area_insets: PhysicalInsets<u32>,

    #[cfg(target_arch = "wasm32")]
    pending_resize: Option<winit::dpi::PhysicalSize<u32>>,
    #[cfg(target_arch = "wasm32")]
    last_resize_at: Option<web_time::Instant>,
    /// True iff a setTimeout has been scheduled and not yet observed by
    /// `apply_pending_resize_if_settled`. Prevents the timer storm that would
    /// otherwise allocate a fresh `Closure` per resize event during a drag.
    #[cfg(target_arch = "wasm32")]
    resize_timer_scheduled: bool,

    #[cfg(feature = "accessibility")]
    /// Accessibility adapter for `accesskit`.
    pub accessibility: AccessibilityState,

    // Calling request_redraw within a WindowEvent doesn't work on iOS. So on iOS we track the state
    // with a boolean and call request_redraw in about_to_wait
    //
    // See https://github.com/rust-windowing/winit/issues/3406
    #[cfg(target_os = "ios")]
    pub ios_request_redraw: std::cell::Cell<bool>,
}

impl<Rend: WindowRenderer> Drop for View<Rend> {
    fn drop(&mut self) {
        // Release the renderer's window surface before the window is dropped.
        // The renderer may be shared (e.g. provided as a context to user code),
        // in which case it can outlive the `View`. A GPU surface must not
        // outlive the window/display it is attached to: dropping it after the
        // event loop has shut down segfaults on Wayland.
        self.renderer.suspend();
    }
}

impl<Rend: WindowRenderer + 'static> View<Rend> {
    pub fn init(
        config: WindowConfig<Rend>,
        event_loop: &dyn ActiveEventLoop,
        proxy: &PageframeShellProxy,
    ) -> Self {
        // We create window as invisble and then later make window visible
        // after AccessKit has initialised to avoid AccessKit panics
        let is_visible = config.attributes.visible;
        // Capture the requested surface size before consuming `attributes`, so we can
        // seed the viewport on platforms (winit-web) that report `surface_size() == 0×0`
        // until a layout pass fires.
        let requested_surface_size = config.attributes.surface_size;
        let attrs = config.attributes.with_visible(false);

        let winit_window: Arc<dyn Window> = Arc::from(
            event_loop
                .create_window(attrs)
                .expect("failed to create winit window"),
        );
        #[cfg(feature = "accessibility")]
        let accessibility = AccessibilityState::new(&*winit_window, proxy.clone());

        if is_visible {
            winit_window.set_visible(true);
        }

        // Create viewport
        let scale = f64_to_f32(winit_window.scale_factor());
        let mut size = winit_window.surface_size();
        if (size.width == 0 || size.height == 0)
            && let Some(requested) = requested_surface_size
        {
            size = requested.to_physical(f64::from(scale));
        }
        // On wasm, when the embedder didn't call `with_surface_size`, winit-web's
        // initial `surface_size()` is 0×0 — its ResizeObserver hasn't fired yet.
        // Resuming the renderer at 0×0 trips a wgpu swapchain-size-0 error, so
        // seed from the canvas element's CSS layout box (host-stylesheet result).
        #[cfg(target_arch = "wasm32")]
        if size.width == 0 || size.height == 0 {
            use winit::platform::web::WindowExtWeb;
            if let Some(canvas) = winit_window.canvas() {
                let css_w = u32::try_from(canvas.offset_width()).unwrap_or(0);
                let css_h = u32::try_from(canvas.offset_height()).unwrap_or(0);
                if css_w > 0 && css_h > 0 {
                    size = winit::dpi::LogicalSize::new(css_w, css_h).to_physical(f64::from(scale));
                }
            }
        }
        let safe_area_insets = get_safe_area_insets(&*winit_window);
        let theme = winit_window.theme().unwrap_or(Theme::Light);
        let color_scheme = theme_to_color_scheme(theme);
        // The viewport is the window surface minus the safe area insets
        let viewport_width = size
            .width
            .saturating_sub(safe_area_insets.left + safe_area_insets.right);
        let viewport_height = size
            .height
            .saturating_sub(safe_area_insets.top + safe_area_insets.bottom);
        let viewport = Viewport::new(viewport_width, viewport_height, scale, color_scheme);

        // Create shell provider
        let shell_provider =
            PageframeShellProvider::new(Arc::clone(&winit_window), proxy.clone(), config.doc.id());

        let mut doc = config.doc;
        let mut inner = doc.inner_mut();
        inner.set_viewport(viewport);
        inner.set_shell_provider(Arc::new(shell_provider));

        // If the document title is set prior to the window being created then it will
        // have been sent to a dummy ShellProvider and won't get picked up.
        // So we look for it here and set it if present.
        let title = inner
            .find_title_node()
            .map(pageframe_dom::Node::text_content);
        if let Some(title) = title {
            winit_window.set_title(&title);
        }

        drop(inner);

        let is_visible = winit_window.is_visible().unwrap_or(true);

        Self {
            renderer: config.renderer,
            waker: None,
            animation_timer: None,
            retry_redraw_at: None,
            surfaces_available: false,
            keyboard_modifiers: Modifiers::default(),
            proxy: proxy.clone(),
            window: winit_window,
            doc,
            theme_override: None,
            buttons: MouseEventButtons::None,
            active_events: Arc::new(AtomicRefCell::new(Vec::new())),
            safe_area_insets,
            #[cfg(target_arch = "wasm32")]
            pending_resize: None,
            #[cfg(target_arch = "wasm32")]
            last_resize_at: None,
            #[cfg(target_arch = "wasm32")]
            resize_timer_scheduled: false,
            pointer_pos: PhysicalPosition::default(),
            is_visible,
            #[cfg(feature = "accessibility")]
            accessibility,

            #[cfg(target_os = "ios")]
            ios_request_redraw: std::cell::Cell::new(false),
        }
    }

    pub fn replace_document(&mut self, new_doc: Box<dyn Document>, retain_scroll_position: bool) {
        let inner = self.doc.inner();
        let scroll = inner.viewport_scroll();
        let viewport = inner.viewport().clone();
        let shell_provider = Arc::clone(&inner.shell_provider);
        drop(inner);

        self.doc = new_doc;

        let mut inner = self.doc.inner_mut();
        inner.set_viewport(viewport);
        inner.set_shell_provider(shell_provider);
        drop(inner);

        self.poll();
        self.request_redraw();

        if retain_scroll_position {
            self.doc.inner_mut().set_viewport_scroll(scroll);
        }
    }

    pub fn theme_override(&self) -> Option<Theme> {
        self.theme_override
    }

    pub fn current_theme(&self) -> Theme {
        color_scheme_to_theme(self.doc.inner().viewport().color_scheme)
    }

    pub fn set_theme_override(&mut self, theme: Option<Theme>) {
        self.theme_override = theme;
        let theme = theme.or(self.window.theme()).unwrap_or(Theme::Light);
        self.with_viewport(|viewport| viewport.color_scheme = theme_to_color_scheme(theme));
    }

    pub fn downcast_doc_mut<T: 'static>(&mut self) -> &mut T {
        let doc: &mut dyn Any = &mut *self.doc;
        doc.downcast_mut::<T>()
            .expect("document does not match requested concrete type")
    }

    pub fn current_animation_time(&mut self) -> f64 {
        if let Some(start) = &self.animation_timer {
            Instant::now().duration_since(*start).as_secs_f64()
        } else {
            self.animation_timer = Some(Instant::now());
            0.0
        }
    }
}

impl<Rend: WindowRenderer + 'static> View<Rend> {
    /// Start resuming the renderer. Dispatches [`PageframeShellEvent::ResumeReady`]
    /// when initialization completes — synchronously on native, asynchronously
    /// on wasm32. The embedder must call [`complete_resume`](Self::complete_resume)
    /// in response.
    pub fn resume(&mut self) {
        self.surfaces_available = true;
        self.retry_redraw_at = None;
        if self.renderer.is_active() || self.renderer.is_pending() {
            return;
        }
        let window_id = self.window_id();
        let (width, height) = self.doc.inner().viewport().window_size;

        // The render surface covers the entire window, including the safe area
        let insets = self.safe_area_insets;
        let width = width + insets.left + insets.right;
        let height = height + insets.top + insets.bottom;

        let proxy = self.proxy.clone();
        self.renderer.resume(
            Arc::new(Arc::clone(&self.window)),
            width.max(1),
            height.max(1),
            move || {
                proxy.send_event(PageframeShellEvent::ResumeReady { window_id });
            },
        );
    }

    /// Finalize a previously-started resume. Should be called in response to a
    /// [`PageframeShellEvent::ResumeReady`] event. Paints the first frame and
    /// installs the doc poll waker. Returns `true` if the renderer is now active.
    pub fn complete_resume(&mut self) -> bool {
        if !self.surfaces_available || (self.renderer.is_active() && self.waker.is_some()) {
            return self.renderer.is_active();
        }
        if !self.renderer.complete_resume() {
            if !self.renderer.is_pending() {
                self.retry_redraw_at = Some(Instant::now() + RENDERER_RETRY);
            }
            return false;
        }

        let window_id = self.window_id();

        // Resync the renderer to the current viewport. Resize/scale events that
        // arrived while the renderer was Pending were no-ops on the renderer
        // (its `set_size` only matches Active), so the surface created during
        // resume could be at a stale size by the time we get here.
        let animation_time = self.current_animation_time();
        let mut inner = self.doc.inner_mut();
        inner.resolve(animation_time);
        #[cfg(feature = "accessibility")]
        self.accessibility.update_if_changed(&inner);
        let (width, height) = inner.viewport().window_size;
        let scale = inner.viewport().scale_f64();
        let insets = self.safe_area_insets;

        #[cfg(feature = "custom-widget")]
        inner.can_create_surfaces(&mut self.renderer);

        // The render surface covers the entire window, including the safe area
        self.renderer.set_size(
            width + insets.left + insets.right,
            height + insets.top + insets.bottom,
        );

        let outcome = Self::render_document(
            &mut self.renderer,
            &mut inner,
            scale,
            (width, height),
            insets,
        );
        let is_animating = inner.is_animating();
        drop(inner);

        let installed_waker = self.waker.is_none();
        self.waker
            .get_or_insert_with(|| create_waker(&self.proxy, window_id));
        if installed_waker {
            self.proxy
                .send_event(PageframeShellEvent::Poll { window_id });
        }
        self.finish_frame(outcome, is_animating);
        self.renderer.is_active()
    }

    pub fn suspend(&mut self) {
        self.surfaces_available = false;
        self.retry_redraw_at = None;
        self.waker = None;
        self.release_renderer();
    }

    fn release_renderer(&mut self) {
        self.renderer.suspend();

        #[cfg(feature = "custom-widget")]
        self.doc.inner_mut().destroy_surfaces();
    }

    pub fn poll(&mut self) -> bool {
        if let Some(waker) = &self.waker {
            let cx = std::task::Context::from_waker(waker);
            if self.doc.poll(Some(cx)) {
                self.request_redraw();
                return true;
            }
        }

        false
    }

    pub fn request_redraw(&self) {
        if self.renderer.is_active() {
            self.window.request_redraw();
            #[cfg(target_os = "ios")]
            self.ios_request_redraw.set(true);
        }
    }

    pub fn redraw(&mut self) {
        #[cfg(target_os = "ios")]
        self.ios_request_redraw.set(false);
        let animation_time = self.current_animation_time();
        let is_visible = self.is_visible;
        self.doc.start_frame();

        let mut inner = self.doc.inner_mut();
        inner.resolve(animation_time);
        #[cfg(feature = "accessibility")]
        self.accessibility.update_if_changed(&inner);

        // Unregister resources (e.g. textures) from dropped custom widget nodes
        #[cfg(feature = "custom-widget")]
        for id in inner.take_pending_resource_deallocations() {
            self.renderer.unregister_resource(id);
        }

        let (width, height) = inner.viewport().window_size;
        let scale = inner.viewport().scale_f64();
        let is_animating = inner.is_animating();
        let is_blocked = inner.has_pending_critical_resources();
        let insets = self.safe_area_insets;

        if is_blocked || !is_visible || width == 0 || height == 0 || !self.renderer.is_active() {
            return;
        }
        let outcome = Self::render_document(
            &mut self.renderer,
            &mut inner,
            scale,
            (width, height),
            insets,
        );
        let has_events = inner.has_queued_events();
        drop(inner);
        if has_events {
            let window_id = self.window_id();
            self.proxy
                .send_event(PageframeShellEvent::Poll { window_id });
        }
        self.finish_frame(outcome, is_animating);
    }

    fn render_document(
        renderer: &mut Rend,
        doc: &mut pageframe_dom::BaseDocument,
        scale: f64,
        (width, height): (u32, u32),
        insets: PhysicalInsets<u32>,
    ) -> FrameOutcome {
        #[cfg(feature = "vello")]
        {
            let renderer_any: &mut dyn Any = renderer;
            if let Some(vello) = renderer_any.downcast_mut::<VelloWindowRenderer>() {
                return match vello.render_frame(|scene| {
                    paint_canvas(scene, doc, width, height);
                    paint_scene(scene, doc, scale, width, height, insets.left, insets.top);
                }) {
                    FrameStatus::Presented => FrameOutcome::Presented,
                    FrameStatus::Retry => FrameOutcome::Retry(GPU_BUSY_RETRY),
                    FrameStatus::Occluded => FrameOutcome::Retry(Duration::from_millis(100)),
                    FrameStatus::DeviceLost => FrameOutcome::DeviceLost,
                };
            }
        }
        let mut outcome = FrameOutcome::Retry(FRAME_RETRY);
        renderer.render(|scene| {
            paint_canvas(scene, doc, width, height);
            paint_scene(scene, doc, scale, width, height, insets.left, insets.top);
            outcome = FrameOutcome::Presented;
        });
        outcome
    }

    fn finish_frame(&mut self, outcome: FrameOutcome, is_animating: bool) {
        self.retry_redraw_at = match outcome {
            FrameOutcome::Presented => None,
            FrameOutcome::Retry(delay) => Some(Instant::now() + delay),
            #[cfg(feature = "vello")]
            FrameOutcome::DeviceLost => {
                self.release_renderer();
                Some(Instant::now() + RENDERER_RETRY)
            }
        };
        if outcome == FrameOutcome::Presented && is_animating {
            self.request_redraw();
        }
    }

    pub(crate) fn retry_render(&mut self, now: Instant) -> Option<Instant> {
        let at = self.retry_redraw_at.filter(|_| self.is_visible)?;
        if at > now {
            return Some(at);
        }
        self.retry_redraw_at = None;
        if self.renderer.is_active() {
            self.request_redraw();
        } else {
            self.resume();
        }
        None
    }

    pub fn pointer_coords(&self, position: PhysicalPosition<f64>) -> PointerCoords {
        let (scale, viewport_scroll_offset) = {
            let inner = self.doc.inner();
            (inner.viewport().scale_f64(), inner.viewport_scroll())
        };
        let LogicalPosition::<f32> {
            x: screen_x,
            y: screen_y,
        } = position.to_logical(scale);
        let client_x = screen_x - f64_to_f32(f64::from(self.safe_area_insets.left) / scale);
        let client_y = screen_y - f64_to_f32(f64::from(self.safe_area_insets.top) / scale);
        let page_x = client_x + f64_to_f32(viewport_scroll_offset.x);
        let page_y = client_y + f64_to_f32(viewport_scroll_offset.y);

        PointerCoords {
            screen_x,
            screen_y,
            client_x,
            client_y,
            page_x,
            page_y,
        }
    }

    pub fn window_id(&self) -> WindowId {
        self.window.id()
    }

    /// Store `event` as an active pointer, replacing any existing entry with the
    /// same id. The stored event has an empty `active_pointers` list to avoid a
    /// reference cycle.
    fn set_active_pointer(&self, event: &PageframePointerEvent) {
        let mut stored = event.clone();
        stored.active_pointers = Arc::default();

        let mut active = self.active_events.borrow_mut();
        if let Some(existing) = active.iter_mut().find(|entry| entry.id == stored.id) {
            *existing = stored;
        } else {
            active.push(stored);
        }
    }

    /// Update the stored position/state of an already-active pointer. Does
    /// nothing if the pointer is not currently active (e.g. a hovering pen).
    fn update_active_pointer(&self, event: &PageframePointerEvent) {
        let mut active = self.active_events.borrow_mut();
        if let Some(existing) = active.iter_mut().find(|entry| entry.id == event.id) {
            let mut stored = event.clone();
            stored.active_pointers = Arc::default();
            *existing = stored;
        }
    }

    /// Remove an active pointer by id. Returns `true` if it was present.
    fn remove_active_pointer(&self, id: PageframePointerId) -> bool {
        let mut active = self.active_events.borrow_mut();
        let len_before = active.len();
        active.retain(|entry| entry.id != id);
        active.len() != len_before
    }

    #[inline]
    pub fn with_viewport(&mut self, cb: impl FnOnce(&mut Viewport)) {
        let mut inner = self.doc.inner_mut();
        let mut viewport = inner.viewport_mut();
        cb(&mut viewport);
        let (width, height) = viewport.window_size;
        drop(viewport);
        drop(inner);
        if width > 0 && height > 0 {
            let insets = self.safe_area_insets;
            self.renderer.set_size(
                width + insets.left + insets.right,
                height + insets.top + insets.bottom,
            );
            self.request_redraw();
        }
    }

    #[cfg(feature = "accessibility")]
    pub fn build_accessibility_tree(&mut self) {
        let time = self.current_animation_time();
        self.doc.inner_mut().resolve(time);
        self.accessibility.update_tree(&self.doc.inner());
    }

    #[cfg(target_arch = "wasm32")]
    const RESIZE_DEBOUNCE_MS: u32 = 100;

    #[cfg(target_arch = "wasm32")]
    fn schedule_resize_settle_check(&mut self, delay_ms: u32) {
        use wasm_bindgen::JsCast;
        use wasm_bindgen::closure::Closure;

        let proxy = self.proxy.clone();
        let window_id = self.window_id();
        let cb = Closure::once_into_js(move || {
            proxy.send_event(PageframeShellEvent::ResizeSettleCheck { window_id });
        });
        if let Some(win) = web_sys::window() {
            let timeout_ms = i32::try_from(delay_ms).unwrap_or(i32::MAX);
            let _ = win.set_timeout_with_callback_and_timeout_and_arguments_0(
                cb.unchecked_ref(),
                timeout_ms,
            );
            self.resize_timer_scheduled = true;
        }
    }

    /// Applies the pending resize iff motion has been quiet for the debounce
    /// window; otherwise re-arms the timer for the remaining time. Called
    /// when a previously scheduled timer fires.
    #[cfg(target_arch = "wasm32")]
    pub fn apply_pending_resize_if_settled(&mut self) {
        self.resize_timer_scheduled = false;
        let Some(last) = self.last_resize_at else {
            return;
        };
        let debounce = Duration::from_millis(u64::from(Self::RESIZE_DEBOUNCE_MS));
        let elapsed = Instant::now().saturating_duration_since(last);
        if elapsed < debounce {
            // Motion ongoing — wait out the rest of the window before re-checking.
            let remaining_ms = u32::try_from((debounce - elapsed).as_millis()).unwrap_or(u32::MAX);
            self.schedule_resize_settle_check(remaining_ms);
            return;
        }
        let Some(size) = self.pending_resize.take() else {
            return;
        };
        self.last_resize_at = None;

        let insets = self.safe_area_insets;
        let width = size.width.saturating_sub(insets.left + insets.right);
        let height = size.height.saturating_sub(insets.top + insets.bottom);
        self.with_viewport(|viewport| viewport.window_size = (width, height));
        self.request_redraw();
    }

    #[cfg(target_os = "macos")]
    pub fn handle_apple_standard_keybinding(&mut self, command: &str) {
        use pageframe_traits::SmolStr;
        let event = UiEvent::AppleStandardKeybinding(SmolStr::new(command));
        self.doc.handle_ui_event(event);
    }

    pub fn handle_winit_event(&mut self, event: WindowEvent) {
        let _ = self.handle_winit_event_with_poll_hint(event);
    }

    pub(crate) fn handle_winit_event_with_poll_hint(&mut self, event: WindowEvent) -> bool {
        // Update accessibility focus and window size state in response to a Winit WindowEvent
        #[cfg(feature = "accessibility")]
        self.accessibility
            .process_window_event(&*self.window, &event);

        match event {
            WindowEvent::RedrawRequested => {
                self.redraw();
                false
            }
            WindowEvent::Occluded(is_occluded) => {
                self.is_visible = !is_occluded;
                if self.is_visible {
                    self.request_redraw();
                }
                false
            }
            WindowEvent::SurfaceResized(physical_size) => {
                self.handle_surface_resized(physical_size);
                true
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.with_viewport(|viewport| viewport.set_hidpi_scale(f64_to_f32(scale_factor)));
                self.request_redraw();
                true
            }
            WindowEvent::ThemeChanged(theme) => {
                let color_scheme = theme_to_color_scheme(self.theme_override.unwrap_or(theme));
                let mut inner = self.doc.inner_mut();
                inner.viewport_mut().color_scheme = color_scheme;
                drop(inner);
                self.request_redraw();
                true
            }
            WindowEvent::Ime(ime_event) => {
                self.doc
                    .handle_ui_event(UiEvent::Ime(winit_ime_to_pageframe(ime_event)));
                self.request_redraw();
                true
            }
            WindowEvent::ModifiersChanged(new_state) => {
                // Store new keyboard modifier (ctrl, shift, etc) state for later use
                self.keyboard_modifiers = new_state;
                false
            }
            WindowEvent::KeyboardInput { event, .. } => {
                self.handle_keyboard_input(&event);
                true
            }
            WindowEvent::PointerLeft {
                position,
                primary,
                kind,
                ..
            } => {
                self.handle_pointer_left(position, primary, &kind);
                true
            }
            WindowEvent::PointerMoved {
                position,
                source,
                primary,
                ..
            } => {
                self.handle_pointer_moved(position, &source, primary);
                true
            }
            WindowEvent::PointerButton {
                button,
                state,
                primary,
                position,
                ..
            } => {
                self.handle_pointer_button(&button, state, primary, position);
                true
            }
            WindowEvent::MouseWheel { delta, .. } => {
                self.handle_mouse_wheel(delta);
                true
            }
            // CloseRequested is handled at the level above in application.rs;
            // remaining window events are intentionally ignored.
            _ => false,
        }
    }

    fn handle_surface_resized(&mut self, physical_size: PhysicalSize<u32>) {
        #[cfg(not(target_arch = "wasm32"))]
        let prev_insets = self.safe_area_insets;
        self.safe_area_insets = get_safe_area_insets(&*self.window);
        // On WASM, defer the apply: wgpu's surface.configure clears the canvas,
        // so running it every frame flickers during a drag. The browser stretches
        // the stale backing store until the debounce timer settles.
        #[cfg(target_arch = "wasm32")]
        {
            self.pending_resize = Some(physical_size);
            self.last_resize_at = Some(web_time::Instant::now());
            if !self.resize_timer_scheduled {
                self.schedule_resize_settle_check(Self::RESIZE_DEBOUNCE_MS);
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let insets = self.safe_area_insets;
            let width = physical_size
                .width
                .saturating_sub(insets.left + insets.right);
            let height = physical_size
                .height
                .saturating_sub(insets.top + insets.bottom);
            let current_size = self.doc.inner().viewport().window_size;
            if current_size == (width, height) && insets == prev_insets && self.renderer.is_active()
            {
                return;
            }
            self.with_viewport(|viewport| viewport.window_size = (width, height));
        }
    }

    fn handle_keyboard_input(&mut self, event: &KeyEvent) {
        if let PhysicalKey::Code(key_code) = event.physical_key
            && event.state.is_pressed()
        {
            let ctrl = self.keyboard_modifiers.state().control_key();
            let meta = self.keyboard_modifiers.state().meta_key();
            let alt = self.keyboard_modifiers.state().alt_key();

            // Ctrl/Super keyboard shortcuts
            if ctrl || meta {
                match key_code {
                    KeyCode::Equal => {
                        self.doc.inner_mut().viewport_mut().zoom_by(0.1);
                    }
                    KeyCode::Minus => {
                        self.doc.inner_mut().viewport_mut().zoom_by(-0.1);
                    }
                    KeyCode::Digit0 => {
                        self.doc.inner_mut().viewport_mut().set_zoom(1.0);
                    }
                    _ => {}
                }
            }

            // Alt keyboard shortcuts
            if alt {
                match key_code {
                    KeyCode::KeyD => {
                        let mut inner = self.doc.inner_mut();
                        inner.devtools_mut().toggle_show_layout();
                        drop(inner);
                        self.request_redraw();
                    }
                    KeyCode::KeyH => {
                        let mut inner = self.doc.inner_mut();
                        inner.devtools_mut().toggle_highlight_hover();
                        drop(inner);
                        self.request_redraw();
                    }
                    KeyCode::KeyT => self.doc.inner_mut().print_taffy_tree(),
                    _ => {}
                }
            }
        }

        // Unmodified keypresses
        let key_event_data = winit_key_event_to_pageframe(event, self.keyboard_modifiers.state());
        let ui_event = if event.state.is_pressed() {
            UiEvent::KeyDown(key_event_data)
        } else {
            UiEvent::KeyUp(key_event_data)
        };

        self.doc.handle_ui_event(ui_event);
    }

    fn handle_pointer_left(
        &mut self,
        position: Option<PhysicalPosition<f64>>,
        primary: bool,
        kind: &PointerKind,
    ) {
        let id = pointer_kind_to_pageframe(kind);

        // A `PointerLeft` for a non-mouse pointer that is still pressed
        // (i.e. we never saw a `PointerButton` with `Released` for it)
        // means the system cancelled tracking of this touch/pen. Emit a
        // pointercancel in that case. A mouse simply leaving the window,
        // or a touch that was already released, is not a cancellation.
        // Remove from the active list first so the cancelled pointer is
        // excluded from this event's `touches`. `remove_active_pointer`
        // reports whether the pointer was actually active.
        if id != PageframePointerId::Mouse && self.remove_active_pointer(id) {
            let position = position.unwrap_or(self.pointer_pos);
            self.pointer_pos = position;

            // The pointer is no longer pressed.
            self.buttons ^= MouseEventButton::Main.into();

            let event = PageframePointerEvent {
                id,
                is_primary: primary,
                coords: self.pointer_coords(position),
                button: MouseEventButton::Main,
                buttons: self.buttons,
                mods: winit_modifiers_to_kbt_modifiers(self.keyboard_modifiers.state()),
                details: PointerDetails::default(),
                element: Point::default(),
                active_pointers: Arc::clone(&self.active_events),
            };

            self.doc.handle_ui_event(UiEvent::PointerCancel(event));
        }

        // The pointer left the window: end hover
        let position = position.unwrap_or(self.pointer_pos);
        let event = PageframePointerEvent {
            id,
            is_primary: primary,
            coords: self.pointer_coords(position),
            button: MouseEventButton::default(),
            buttons: self.buttons,
            mods: winit_modifiers_to_kbt_modifiers(self.keyboard_modifiers.state()),
            details: PointerDetails::default(),
            element: Point::default(),
            active_pointers: Arc::clone(&self.active_events),
        };

        self.doc.handle_ui_event(UiEvent::PointerLeave(event));
        self.request_redraw();
    }

    fn handle_pointer_moved(
        &mut self,
        position: PhysicalPosition<f64>,
        source: &PointerSource,
        primary: bool,
    ) {
        self.pointer_pos = position;
        let id = pointer_source_to_pageframe(source);
        let event = PageframePointerEvent {
            id,
            is_primary: primary,
            coords: self.pointer_coords(position),
            button: MouseEventButton::default(),
            buttons: self.buttons,
            mods: winit_modifiers_to_kbt_modifiers(self.keyboard_modifiers.state()),
            details: pointer_source_to_pageframe_details(source),
            element: Point::default(),
            active_pointers: Arc::clone(&self.active_events),
        };
        // Keep multi-touch positions current (no-op for non-active pointers).
        if id != PageframePointerId::Mouse {
            self.update_active_pointer(&event);
        }
        self.doc.handle_ui_event(UiEvent::PointerMove(event));
    }

    fn handle_pointer_button(
        &mut self,
        button: &ButtonSource,
        state: ElementState,
        primary: bool,
        position: PhysicalPosition<f64>,
    ) {
        let id = button_source_to_pageframe(button);
        let coords = self.pointer_coords(position);
        self.pointer_pos = position;
        let button = match button {
            ButtonSource::Mouse(mouse_button) => match mouse_button {
                MouseButton::Left => MouseEventButton::Main,
                MouseButton::Right => MouseEventButton::Secondary,
                // Middle and other button types
                _ => MouseEventButton::Auxiliary,
            },
            _ => MouseEventButton::Main,
        };

        match state {
            ElementState::Pressed => self.buttons |= button.into(),
            ElementState::Released => self.buttons ^= button.into(),
        }

        let pointer_event = PageframePointerEvent {
            id,
            is_primary: primary,
            coords,
            button,
            buttons: self.buttons,
            mods: winit_modifiers_to_kbt_modifiers(self.keyboard_modifiers.state()),

            // TODO: details for pointer up/down events
            details: PointerDetails::default(),
            element: Point::default(),
            active_pointers: Arc::clone(&self.active_events),
        };

        // Maintain the list of active (pressed) non-mouse pointers. A
        // press adds the pointer *before* dispatch (so touchstart's
        // `touches` includes it). A release is handled after the
        // synthetic move below so the move still sees it, but before the
        // pointerup so touchend's `touches` excludes it.
        if id != PageframePointerId::Mouse && state == ElementState::Pressed {
            self.set_active_pointer(&pointer_event);
        }

        // Touch input doesn't emit a `PointerMoved` before the button
        // event the way a mouse does, so synthesise a move to update the
        // hover/hit position to the touch location.
        if id != PageframePointerId::Mouse {
            let event = PageframePointerEvent {
                id,
                is_primary: primary,
                coords,
                button: MouseEventButton::default(),
                buttons: self.buttons,
                mods: winit_modifiers_to_kbt_modifiers(self.keyboard_modifiers.state()),
                details: PointerDetails::default(),
                element: Point::default(),
                active_pointers: Arc::clone(&self.active_events),
            };
            self.doc.handle_ui_event(UiEvent::PointerMove(event));
        }

        if id != PageframePointerId::Mouse && state == ElementState::Released {
            self.remove_active_pointer(id);
        }

        let event = match state {
            ElementState::Pressed => UiEvent::PointerDown(pointer_event),
            ElementState::Released => UiEvent::PointerUp(pointer_event),
        };

        self.doc.handle_ui_event(event);
        self.request_redraw();
    }

    fn handle_mouse_wheel(&mut self, delta: MouseScrollDelta) {
        let pageframe_delta = match delta {
            MouseScrollDelta::LineDelta(delta_x, delta_y) => {
                PageframeWheelDelta::Lines(f64::from(delta_x), f64::from(delta_y))
            }
            MouseScrollDelta::PixelDelta(pos) => PageframeWheelDelta::Pixels(pos.x, pos.y),
            _ => {
                #[cfg(feature = "tracing")]
                tracing::error!("unsupported MouseScrollDelta variant: {delta:?}");
                PageframeWheelDelta::Pixels(0.0, 0.0)
            }
        };

        let event = PageframeWheelEvent {
            delta: pageframe_delta,
            coords: self.pointer_coords(self.pointer_pos),
            buttons: self.buttons,
            mods: winit_modifiers_to_kbt_modifiers(self.keyboard_modifiers.state()),
            element: Point::default(),
        };

        self.doc.handle_ui_event(UiEvent::Wheel(event));
    }
}
