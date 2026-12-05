// Copyright (c) DioxusLabs and the anyrender contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use std::sync::{Arc, Mutex};

use ::vello::AaConfig;
use peniko::Color;
use wgpu::{Backends, Features, Limits};

use super::VelloWindowRenderer;
use super::options::{GpuContext, VelloRendererOptions, or_fallback, pool_key, renderer_key};
use crate::CompositeAlphaMode;
use crate::vello::backends::{BackendChoice, create_instance};
use crate::vello::shared::{DevicePool, PoolKey, Registry, WeakList, lock};

fn assert_send<Value: Send>() {}

#[test]
fn a_window_renderer_can_move_to_another_thread() {
    assert_send::<VelloWindowRenderer>();
}

const DEFAULT_CHOICE: BackendChoice = BackendChoice {
    primary: Backends::PRIMARY,
    fallback: Some(Backends::GL),
};

#[test]
fn windows_with_the_same_device_settings_ask_for_the_same_pool() {
    let default = VelloRendererOptions::default();
    let key = pool_key(&default, DEFAULT_CHOICE);
    assert_eq!(
        key.features,
        Features::CLEAR_TEXTURE | Features::PIPELINE_CACHE
    );
    let per_window = default
        .base_color(Color::BLACK)
        .desired_maximum_frame_latency(3)
        .composite_alpha_mode(CompositeAlphaMode::Opaque)
        .antialiasing_method(AaConfig::Area);
    assert_eq!(pool_key(&per_window, DEFAULT_CHOICE), key);
    assert_eq!(
        VelloRendererOptions::default().desired_maximum_frame_latency,
        2
    );
}

#[test]
fn windows_with_other_features_limits_or_backends_ask_for_another_pool() {
    let default = VelloRendererOptions::default();
    let key = pool_key(&default, DEFAULT_CHOICE);
    let features = default.clone().features(Features::TIMESTAMP_QUERY);
    assert_ne!(pool_key(&features, DEFAULT_CHOICE), key);
    let limits = default.clone().limits(Limits::default());
    assert_ne!(pool_key(&limits, DEFAULT_CHOICE), key);
    let backends = BackendChoice {
        primary: Backends::DX12,
        fallback: None,
    };
    assert_ne!(pool_key(&default, backends), key);
}

#[test]
fn windows_only_share_a_renderer_built_for_their_antialiasing() {
    let default = VelloRendererOptions::default();
    let key = renderer_key(&default);
    assert_eq!(key.antialiasing, AaConfig::Msaa16);
    assert_eq!(renderer_key(&default.clone().base_color(Color::BLACK)), key);
    assert_ne!(
        renderer_key(&default.antialiasing_method(AaConfig::Area)),
        key
    );
}

#[test]
fn adopting_a_pool_on_another_instance_switches_to_it_without_sharing_it() {
    static REGISTRY: Registry = Mutex::new(WeakList::new());
    let choice = BackendChoice {
        primary: Backends::PRIMARY,
        fallback: Some(Backends::PRIMARY),
    };
    let options = VelloRendererOptions::default();
    let shared_pool = |key: &PoolKey| DevicePool::shared_in(&REGISTRY, key);
    let mut context = GpuContext::with_pool(&options, choice, shared_pool);
    let shared = Arc::clone(&context.pool);
    let same = shared.for_instance(shared.instance().clone());
    assert!(Arc::ptr_eq(&same, &shared));
    context.adopt(same);
    assert!(Arc::ptr_eq(&context.pool, &shared));
    assert_eq!(context.fallback_backends, Some(Backends::PRIMARY));

    let fallback = shared.for_instance(create_instance(Backends::PRIMARY));
    assert!(!Arc::ptr_eq(&fallback, &shared));
    assert_ne!(fallback.instance(), shared.instance());
    context.adopt(Arc::clone(&fallback));
    context.adopt(Arc::clone(&fallback));
    assert!(Arc::ptr_eq(&context.pool, &fallback));
    assert_eq!(context.fallback_backends, None);

    let other = GpuContext::with_pool(&options, choice, shared_pool);
    assert!(Arc::ptr_eq(&other.pool, &shared));
    drop((other, context, fallback));
    assert_eq!(lock(&REGISTRY).live(), 1);
    drop(shared);
    assert_eq!(lock(&REGISTRY).live(), 0);
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::cell::Cell;
    use std::future::ready;

    use super::*;

    fn connect(
        primary: Result<u32, &'static str>,
        fallback: Option<Result<u32, &'static str>>,
    ) -> Result<u32, (&'static str, Option<&'static str>)> {
        pollster::block_on(or_fallback(primary, fallback.map(ready)))
    }

    #[test]
    fn a_working_primary_connection_skips_the_fallback() {
        let fallback_ran = Cell::new(false);
        let fallback = async {
            fallback_ran.set(true);
            Ok(2)
        };
        assert_eq!(
            pollster::block_on(or_fallback::<u32, &str>(Ok(1), Some(fallback))),
            Ok(1)
        );
        assert!(!fallback_ran.get());
    }

    #[test]
    fn a_failed_primary_connection_without_a_fallback_reports_the_primary_error() {
        assert_eq!(connect(Err("primary"), None), Err(("primary", None)));
    }

    #[test]
    fn a_failed_primary_connection_uses_the_fallback() {
        assert_eq!(connect(Err("primary"), Some(Ok(2))), Ok(2));
    }

    #[test]
    fn a_failed_fallback_reports_both_errors() {
        assert_eq!(
            connect(Err("primary"), Some(Err("fallback"))),
            Err(("primary", Some("fallback")))
        );
    }
}
