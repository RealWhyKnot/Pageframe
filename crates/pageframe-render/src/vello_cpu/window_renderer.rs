// Copyright (c) DioxusLabs and the anyrender contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

pub use crate::softbuffer::{SoftbufferRendererOptions, SoftbufferWindowRenderer};

pub type VelloCpuWindowRenderer = SoftbufferWindowRenderer<super::VelloCpuImageRenderer>;
pub type VelloCpuRendererOptions = SoftbufferRendererOptions;
