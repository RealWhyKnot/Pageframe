// Copyright 2022 the Vello Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

#[cfg(not(target_arch = "wasm32"))]
use super::WgpuContextError;
use wgpu::{Device, TextureFormat, TextureUsages, TextureView};

#[cfg(not(target_arch = "wasm32"))]
pub fn block_on_wgpu<Fut: Future>(
    device: &Device,
    fut: Fut,
) -> Result<Fut::Output, WgpuContextError> {
    const {
        assert!(
            !cfg!(target_arch = "wasm32"),
            "WGPU is inherently async on WASM, so blocking doesn't work."
        );
    }

    let waker = std::task::Waker::noop();
    let mut context = std::task::Context::from_waker(waker);

    let mut fut = std::pin::pin!(fut);
    loop {
        match fut.as_mut().poll(&mut context) {
            std::task::Poll::Pending => {
                device.poll(wgpu::PollType::wait_indefinitely())?;
            }
            std::task::Poll::Ready(item) => break Ok(item),
        }
    }
}

pub(super) fn create_texture(
    width: u32,
    height: u32,
    format: TextureFormat,
    usage: TextureUsages,
    device: &Device,
) -> TextureView {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        usage,
        format,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });

    texture.create_view(&wgpu::TextureViewDescriptor::default())
}
