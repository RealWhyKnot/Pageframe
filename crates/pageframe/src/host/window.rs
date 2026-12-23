use std::panic::{self, AssertUnwindSafe};
use std::sync::Arc;
#[cfg(feature = "gpu")]
use std::time::Duration;
use std::time::Instant;

use pageframe_dom::Document;
use pageframe_paint::{paint_canvas, paint_scene};
#[cfg(not(feature = "gpu"))]
use pageframe_render::VelloCpuWindowRenderer as Renderer;
#[cfg(feature = "gpu")]
use pageframe_render::{FrameStatus, VelloWindowRenderer as Renderer};
use pageframe_render::{WindowHandle, WindowRenderer};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};

use super::{HostConfig, HostInputEvent, HostSession};
use crate::error::Error;

#[cfg(feature = "gpu")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum RetryReason {
    InFlight,
    Backoff,
}

pub struct PageframeHost<Window> {
    session: HostSession,
    window: Arc<Window>,
    renderer: Renderer,
    #[cfg(feature = "gpu")]
    retry_redraw: Option<(Instant, RetryReason)>,
}

struct ClearPrewarmOnDrop;

impl Drop for ClearPrewarmOnDrop {
    fn drop(&mut self) {
        clear_gpu_prewarm();
    }
}

pub fn prewarm_gpu() {
    #[cfg(feature = "gpu")]
    Renderer::prewarm_default();
}

fn clear_gpu_prewarm() {
    #[cfg(feature = "gpu")]
    Renderer::clear_prewarm();
}

impl<Window: HasWindowHandle + HasDisplayHandle + Send + Sync + 'static> PageframeHost<Window> {
    pub fn new(window: Arc<Window>, config: HostConfig) -> Result<Self, Error> {
        prewarm_gpu();
        let _clear_prewarm = ClearPrewarmOnDrop;
        let session = HostSession::new(config)?;
        #[cfg(feature = "gpu")]
        let mut renderer = Renderer::new();
        #[cfg(not(feature = "gpu"))]
        let renderer = Renderer::new();
        #[cfg(feature = "gpu")]
        {
            let handle = session.handle();
            renderer.set_frame_complete_callback(Arc::new(move || handle.request_redraw()));
        }
        let mut host = Self {
            session,
            window,
            renderer,
            #[cfg(feature = "gpu")]
            retry_redraw: None,
        };
        host.resume();
        Ok(host)
    }

    #[must_use]
    pub fn window(&self) -> &Arc<Window> {
        &self.window
    }

    #[must_use]
    pub fn session(&self) -> &HostSession {
        &self.session
    }

    pub fn session_mut(&mut self) -> &mut HostSession {
        &mut self.session
    }

    #[must_use]
    pub fn is_active(&self) -> bool {
        self.renderer.is_active()
    }

    pub fn request_redraw(&self) {
        self.session.request_redraw();
    }

    pub fn resume(&mut self) -> bool {
        if self.renderer.is_active() {
            return true;
        }
        let (width, height) = self.session.size();
        let window = Arc::clone(&self.window);
        let handle: Arc<dyn WindowHandle> = window;
        let renderer = &mut self.renderer;
        let started = panic::catch_unwind(AssertUnwindSafe(|| {
            renderer.resume(handle, width.max(1), height.max(1), || {});
        }));
        if started.is_err() {
            self.renderer.suspend();
            return false;
        }
        let active = self.renderer.complete_resume() && self.renderer.is_active();
        if active {
            self.session.request_redraw();
        }
        active
    }

    pub fn suspend(&mut self) {
        self.renderer.suspend();
        #[cfg(feature = "gpu")]
        {
            self.retry_redraw = None;
        }
    }

    pub fn handle_input(&mut self, event: HostInputEvent) -> bool {
        let resized = matches!(event, HostInputEvent::Resized { .. });
        let handled = self.session.handle_input(event);
        if resized {
            let (width, height) = self.session.size();
            self.renderer.set_size(width.max(1), height.max(1));
        }
        handled
    }

    #[must_use]
    pub fn drop_accepted(&self) -> bool {
        self.session.drop_accepted()
    }

    pub fn set_hidden(&mut self, hidden: bool) -> bool {
        let changed = self.session.set_hidden(hidden);
        #[cfg(feature = "gpu")]
        if !hidden && self.retry_redraw.is_some() {
            self.session.request_redraw();
        }
        changed
    }

    pub fn poll(&mut self) -> bool {
        let redraw = self.session.poll();
        #[cfg(feature = "gpu")]
        if !self.session.is_hidden()
            && let Some((at, reason)) = self.retry_redraw
            && ((reason == RetryReason::InFlight && self.renderer.poll_device())
                || at <= Instant::now())
        {
            self.retry_redraw = None;
            if self.renderer.is_active() || self.resume() {
                return true;
            }
            self.retry_redraw = Some((
                Instant::now() + Duration::from_millis(250),
                RetryReason::Backoff,
            ));
        }
        redraw
    }

    #[must_use]
    pub fn next_wake(&self) -> Option<Instant> {
        let wake = self.session.next_wake();
        #[cfg(feature = "gpu")]
        let wake = if self.session.is_hidden() {
            wake
        } else {
            wake.into_iter()
                .chain(self.retry_redraw.map(|(at, _)| at))
                .min()
        };
        wake
    }

    pub fn redraw(&mut self) {
        if !self.renderer.is_active() {
            return;
        }
        let time = self.session.animation_time();
        self.session.start_frame();
        #[cfg(feature = "gpu")]
        let status;
        let animating = {
            let mut inner = self.session.document_mut().inner_mut();
            inner.resolve(time);
            if inner.has_pending_critical_resources() {
                return;
            }
            let (width, height) = inner.viewport().window_size;
            if width == 0 || height == 0 {
                return;
            }
            let scale = inner.viewport().scale_f64();
            #[cfg(feature = "gpu")]
            {
                status = self.renderer.render_frame(|scene| {
                    paint_canvas(scene, &inner, width, height);
                    paint_scene(scene, &mut inner, scale, width, height, 0, 0);
                });
            }
            #[cfg(not(feature = "gpu"))]
            self.renderer.render(|scene| {
                paint_canvas(scene, &inner, width, height);
                paint_scene(scene, &mut inner, scale, width, height, 0, 0);
            });
            inner.is_animating()
        };
        #[cfg(feature = "gpu")]
        {
            self.retry_redraw = match status {
                FrameStatus::Presented => None,
                FrameStatus::Retry => Some((
                    Instant::now() + Duration::from_millis(4),
                    RetryReason::InFlight,
                )),
                FrameStatus::Occluded => Some((
                    Instant::now() + Duration::from_millis(100),
                    RetryReason::Backoff,
                )),
                FrameStatus::DeviceLost => {
                    self.renderer.suspend();
                    Some((
                        Instant::now() + Duration::from_millis(250),
                        RetryReason::Backoff,
                    ))
                }
            };
            if self.retry_redraw.is_some() {
                return;
            }
        }
        if animating {
            self.session.request_redraw();
        }
    }
}
