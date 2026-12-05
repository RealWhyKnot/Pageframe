// Copyright (c) DioxusLabs and the anyrender contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use raw_window_handle::{HasDisplayHandle, HasWindowHandle};

pub trait WindowHandle: HasWindowHandle + HasDisplayHandle + WasmNotSendSync {}
impl<Handle: HasWindowHandle + HasDisplayHandle + WasmNotSendSync> WindowHandle for Handle {}

pub trait WasmNotSendSync: WasmNotSend + WasmNotSync {}
impl<Value: WasmNotSend + WasmNotSync> WasmNotSendSync for Value {}

#[cfg(not(target_arch = "wasm32"))]
pub trait WasmNotSend: Send {}
#[cfg(not(target_arch = "wasm32"))]
impl<Value: Send> WasmNotSend for Value {}
#[cfg(target_arch = "wasm32")]
pub trait WasmNotSend {}
#[cfg(target_arch = "wasm32")]
impl<Value> WasmNotSend for Value {}

#[cfg(not(target_arch = "wasm32"))]
pub trait WasmNotSync: Sync {}
#[cfg(not(target_arch = "wasm32"))]
impl<Value: Sync> WasmNotSync for Value {}
#[cfg(target_arch = "wasm32")]
pub trait WasmNotSync {}
#[cfg(target_arch = "wasm32")]
impl<Value> WasmNotSync for Value {}
