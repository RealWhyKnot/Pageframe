use futures_util::task::ArcWake;
use pageframe_traits::navigation::NavigationOptions;
use pageframe_traits::net::NetWaker;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::{any::Any, sync::Arc};
use winit::{event_loop::EventLoopProxy, window::WindowId};

#[cfg(feature = "accessibility")]
use accesskit_xplat::WindowEvent as AccessKitEvent;

#[derive(Debug, Clone)]
pub enum PageframeShellEvent {
    SetClipboardText {
        text: String,
    },
    RequestClipboardText {
        window_id: WindowId,
    },
    Poll {
        window_id: WindowId,
    },

    /// The renderer for this window has finished its async initialization. The
    /// embedder should call `View::complete_resume` to transition the view into
    /// an active state.
    ResumeReady {
        window_id: WindowId,
    },

    RequestRedraw {
        doc_id: usize,
    },

    /// Close a window programmatically (e.g. a custom titlebar close button).
    /// Handled identically to `WindowEvent::CloseRequested`.
    CloseWindow {
        window_id: WindowId,
    },

    /// An accessibility event from `accesskit`.
    #[cfg(feature = "accessibility")]
    Accessibility {
        window_id: WindowId,
        data: Arc<AccessKitEvent>,
    },

    /// Devtools protocol messages are waiting to be processed
    #[cfg(feature = "devtools")]
    DevtoolsPoll,

    /// Open devtools inspecting the document with the given id
    #[cfg(feature = "devtools")]
    OpenDevtools {
        doc_id: usize,
    },

    /// An arbitary event from the Pageframe embedder
    Embedder(Arc<dyn Any + Send + Sync>),

    /// Navigate to another URL (triggered by e.g. clicking a link)
    Navigate(Box<NavigationOptions>),

    /// Navigate to another URL (triggered by e.g. clicking a link)
    NavigationLoad {
        url: String,
        contents: String,
        retain_scroll_position: bool,
        is_md: bool,
    },

    /// Delivered after the WASM resize-debounce window expires. Route to
    /// `View::apply_pending_resize_if_settled`, which applies the pending
    /// size iff motion has actually settled.
    #[cfg(target_arch = "wasm32")]
    ResizeSettleCheck {
        window_id: WindowId,
    },
}
impl PageframeShellEvent {
    pub fn embedder_event<T: Any + Send + Sync>(value: T) -> Self {
        let boxed: Arc<dyn Any + Send + Sync> = Arc::new(value);
        Self::Embedder(boxed)
    }
}

#[derive(Clone)]
pub struct PageframeShellProxy(Arc<PageframeShellProxyInner>);
pub(crate) struct PageframeShellProxyInner {
    winit_proxy: EventLoopProxy,
    sender: Sender<PageframeShellEvent>,
}

impl PageframeShellProxy {
    #[must_use]
    pub fn new(winit_proxy: EventLoopProxy) -> (Self, Receiver<PageframeShellEvent>) {
        let (sender, receiver) = channel();
        let proxy = Self(Arc::new(PageframeShellProxyInner {
            winit_proxy,
            sender,
        }));
        (proxy, receiver)
    }

    pub fn wake_up(&self) {
        self.0.winit_proxy.wake_up();
    }
    pub fn send_event(&self, event: impl Into<PageframeShellEvent>) {
        self.send_event_impl(event.into());
    }
    fn send_event_impl(&self, event: PageframeShellEvent) {
        let _ = self.0.sender.send(event);
        self.wake_up();
    }
}

impl NetWaker for PageframeShellProxy {
    fn wake(&self, client_id: usize) {
        self.send_event_impl(PageframeShellEvent::RequestRedraw { doc_id: client_id });
    }
}

/// Create a waker that will send a poll event to the event loop.
///
/// This lets the `VirtualDom` "come up for air" and process events while the main thread is blocked by the `WebView`.
///
/// All other IO lives in the Tokio runtime,
pub(crate) fn create_waker(proxy: &PageframeShellProxy, id: WindowId) -> std::task::Waker {
    struct DomHandle {
        proxy: PageframeShellProxy,
        id: WindowId,
    }
    impl ArcWake for DomHandle {
        fn wake_by_ref(arc_self: &Arc<Self>) {
            let event = PageframeShellEvent::Poll {
                window_id: arc_self.id,
            };
            arc_self.proxy.send_event(event);
        }
    }

    let proxy = proxy.clone();
    futures_util::task::waker(Arc::new(DomHandle { proxy, id }))
}
