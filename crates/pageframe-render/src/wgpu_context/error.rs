// Copyright 2022 the Vello Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use std::error::Error;
use std::fmt::Display;
use wgpu::{PollError, RequestAdapterError, RequestDeviceError};

#[derive(Debug)]
pub enum WgpuContextError {
    NoCompatibleDevice,
    WgpuCreateSurfaceError(wgpu::CreateSurfaceError),
    UnsupportedSurfaceFormat,
    RequestAdapterError(RequestAdapterError),
    RequestDeviceError(RequestDeviceError),
    PollError(PollError),
}

impl Display for WgpuContextError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoCompatibleDevice => writeln!(formatter, "Couldn't find suitable device"),
            Self::WgpuCreateSurfaceError(inner) => {
                writeln!(formatter, "Couldn't create wgpu surface")?;
                inner.fmt(formatter)
            }
            Self::UnsupportedSurfaceFormat => {
                writeln!(
                    formatter,
                    "Couldn't find `Rgba8Unorm` or `Bgra8Unorm` texture formats for surface"
                )
            }
            Self::RequestAdapterError(inner) => {
                writeln!(formatter, "Couldn't request an adapter: {inner:#}")
            }
            Self::RequestDeviceError(inner) => {
                writeln!(formatter, "Couldn't request a device: {inner:#}")
            }
            Self::PollError(inner) => {
                writeln!(formatter, "Couldn't poll a device: {inner:#}")
            }
        }
    }
}

impl Error for WgpuContextError {}

impl From<wgpu::CreateSurfaceError> for WgpuContextError {
    fn from(value: wgpu::CreateSurfaceError) -> Self {
        Self::WgpuCreateSurfaceError(value)
    }
}

impl From<RequestAdapterError> for WgpuContextError {
    fn from(value: RequestAdapterError) -> Self {
        Self::RequestAdapterError(value)
    }
}

impl From<RequestDeviceError> for WgpuContextError {
    fn from(value: RequestDeviceError) -> Self {
        Self::RequestDeviceError(value)
    }
}

impl From<PollError> for WgpuContextError {
    fn from(value: PollError) -> Self {
        Self::PollError(value)
    }
}
