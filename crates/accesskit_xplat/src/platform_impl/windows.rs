// Copyright 2022 The AccessKit Authors. All rights reserved.
// Licensed under the Apache License, Version 2.0 (found in
// the LICENSE-APACHE file).

use accesskit::{ActionHandler, ActivationHandler, DeactivationHandler, Rect, TreeUpdate};
use accesskit_windows::{HWND, SubclassingAdapter};
use raw_window_handle::RawWindowHandle;

pub(crate) struct Adapter {
    adapter: SubclassingAdapter,
}

impl Adapter {
    pub(crate) fn new(
        window_handle: RawWindowHandle,
        activation_handler: impl 'static + ActivationHandler,
        action_handler: impl 'static + ActionHandler + Send,
        _deactivation_handler: impl 'static + DeactivationHandler,
    ) -> Self {
        let hwnd = match window_handle {
            RawWindowHandle::Win32(handle) => {
                std::ptr::without_provenance_mut(handle.hwnd.get().cast_unsigned())
            }
            RawWindowHandle::WinRt(_) => panic!("WinRt window handles are not supported"),
            _ => unreachable!(),
        };

        let adapter = SubclassingAdapter::new(HWND(hwnd), activation_handler, action_handler);
        Self { adapter }
    }

    pub(crate) fn update_if_active(&mut self, updater: impl FnOnce() -> TreeUpdate) {
        if let Some(events) = self.adapter.update_if_active(updater) {
            events.raise();
        }
    }

    #[expect(
        clippy::unused_self,
        reason = "no-op on Windows; matches cross-platform Adapter API"
    )]
    pub(crate) fn set_focus(&mut self, _is_focused: bool) {}

    #[expect(
        clippy::unused_self,
        reason = "no-op on Windows; matches cross-platform Adapter API"
    )]
    pub(crate) fn set_window_bounds(&mut self, _outer_bounds: Rect, _inner_bounds: Rect) {}
}
