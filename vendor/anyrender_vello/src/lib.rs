//! A [`vello`] backend for the [`anyrender`] 2D drawing abstraction

mod backends;
mod dynamic_textures;
#[cfg(not(target_arch = "wasm32"))]
mod image_renderer;
#[cfg(not(target_arch = "wasm32"))]
mod pipeline_cache;
mod scene;
mod shared;
mod window_renderer;

#[cfg(not(target_arch = "wasm32"))]
pub use image_renderer::VelloImageRenderer;
pub use scene::VelloScenePainter;
pub use wgpu_context::DeviceHandle;
pub use window_renderer::{FrameStatus, VelloRendererOptions, VelloWindowRenderer};

pub use wgpu;

use std::num::NonZeroUsize;

#[cfg(target_os = "macos")]
const DEFAULT_THREADS: Option<NonZeroUsize> = NonZeroUsize::new(1);
#[cfg(not(target_os = "macos"))]
const DEFAULT_THREADS: Option<NonZeroUsize> = None;
