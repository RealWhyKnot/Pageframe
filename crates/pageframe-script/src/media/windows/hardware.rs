use std::sync::{Mutex, PoisonError};

use windows::Win32::Foundation::{E_FAIL, HMODULE};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
    D3D11CreateDevice, ID3D11Device, ID3D11Multithread, ID3D11VideoDevice,
};
use windows::Win32::Media::MediaFoundation::{IMFDXGIDeviceManager, MFCreateDXGIDeviceManager};
use windows_core::Interface;

struct VideoDevice(ID3D11Device);

// SAFETY: ID3D11Device is free-threaded and this one is multithread protected.
unsafe impl Send for VideoDevice {}

pub(super) fn device_manager() -> windows_core::Result<IMFDXGIDeviceManager> {
    static DEVICE: Mutex<Option<windows_core::Result<VideoDevice>>> = Mutex::new(None);
    let device = {
        let mut cached = DEVICE.lock().unwrap_or_else(PoisonError::into_inner);
        cached
            .get_or_insert_with(create_device)
            .as_ref()
            .map_err(Clone::clone)?
            .0
            .clone()
    };
    // SAFETY: `device` is a live D3D11 device and both out pointers outlive the calls.
    unsafe {
        device.GetDeviceRemovedReason()?;
        let mut token = 0;
        let mut manager = None;
        MFCreateDXGIDeviceManager(&raw mut token, &raw mut manager)?;
        let manager = manager.ok_or_else(|| windows_core::Error::from(E_FAIL))?;
        manager.ResetDevice(&device, token)?;
        Ok(manager)
    }
}

fn create_device() -> windows_core::Result<VideoDevice> {
    // SAFETY: the out pointer outlives the call and every cast is on a live device.
    unsafe {
        let mut device = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&raw mut device),
            None,
            None,
        )?;
        let device = device.ok_or_else(|| windows_core::Error::from(E_FAIL))?;
        if device
            .cast::<ID3D11VideoDevice>()?
            .GetVideoDecoderProfileCount()
            == 0
        {
            return Err(E_FAIL.into());
        }
        let multithread = device.cast::<ID3D11Multithread>()?;
        let _ = multithread.SetMultithreadProtected(true);
        Ok(VideoDevice(device))
    }
}
