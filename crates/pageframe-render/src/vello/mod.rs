// Copyright (c) DioxusLabs and the anyrender contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

mod backends;
mod bgra;
mod bgra_blit;
mod dynamic_textures;
#[cfg(not(target_arch = "wasm32"))]
mod image_renderer;
mod nv12_blit;
#[cfg(not(target_arch = "wasm32"))]
mod pipeline_cache;
mod scene;
mod shared;
mod window_renderer;

pub use crate::wgpu_context::DeviceHandle;
#[cfg(not(target_arch = "wasm32"))]
pub use image_renderer::VelloImageRenderer;
pub use scene::VelloScenePainter;
pub use window_renderer::{FrameStatus, VelloRendererOptions, VelloWindowRenderer};

pub use wgpu;

use std::num::NonZeroUsize;

#[cfg(target_os = "macos")]
const DEFAULT_THREADS: Option<NonZeroUsize> = NonZeroUsize::new(1);
#[cfg(not(target_os = "macos"))]
const DEFAULT_THREADS: Option<NonZeroUsize> = None;
