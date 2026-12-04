// Copyright 2025 The AccessKit Authors. All rights reserved.
// Licensed under the Apache License, Version 2.0 (found in
// the LICENSE-APACHE file).

use accesskit::{ActionHandler, ActivationHandler, DeactivationHandler, Rect, TreeUpdate};
use accesskit_android::{
    InjectingAdapter,
    jni::{JavaVM, objects::JObject},
};
use android_activity::AndroidApp;

pub(crate) struct Adapter {
    adapter: InjectingAdapter,
}

impl Adapter {
    pub(crate) fn new(
        android_app: &AndroidApp,
        activation_handler: impl 'static + ActivationHandler + Send,
        action_handler: impl 'static + ActionHandler + Send,
        _deactivation_handler: impl 'static + DeactivationHandler,
    ) -> Self {
        // SAFETY: `AndroidApp::vm_as_ptr` returns a valid `JavaVM` pointer owned by the Android runtime.
        let vm = unsafe { JavaVM::from_raw(android_app.vm_as_ptr().cast()) }
            .expect("AndroidApp must provide a valid JavaVM");
        let mut env = vm
            .get_env()
            .expect("current thread must be attached to the Android JavaVM");
        // SAFETY: `AndroidApp::activity_as_ptr` returns a valid `jobject` reference to the current Activity.
        let activity = unsafe { JObject::from_raw(android_app.activity_as_ptr().cast()) };
        let view = env
            .get_field(
                &activity,
                "mSurfaceView",
                "Lcom/google/androidgamesdk/GameActivity$InputEnabledSurfaceView;",
            )
            .expect("Android GameActivity must expose mSurfaceView")
            .l()
            .expect("mSurfaceView field must be a Java object");
        let adapter = InjectingAdapter::new(&mut env, &view, activation_handler, action_handler);
        Self { adapter }
    }

    pub(crate) fn update_if_active(&mut self, updater: impl FnOnce() -> TreeUpdate) {
        self.adapter.update_if_active(updater);
    }

    #[expect(
        clippy::unused_self,
        reason = "no-op on Android; matches cross-platform Adapter API"
    )]
    pub(crate) fn set_focus(&mut self, _is_focused: bool) {}

    #[expect(
        clippy::unused_self,
        reason = "no-op on Android; matches cross-platform Adapter API"
    )]
    pub(crate) fn set_window_bounds(&mut self, _outer_bounds: Rect, _inner_bounds: Rect) {}
}
