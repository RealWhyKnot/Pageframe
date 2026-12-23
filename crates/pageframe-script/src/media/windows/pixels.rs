use std::sync::Arc;

use pageframe_dom::node::{Nv12Color, PixelFormat};
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer2, IMFSample, IMFSourceReader, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE,
    MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_SUBTYPE, MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_YUV_MATRIX,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF2DBuffer_LockFlags_Read, MFNominalRange_0_255,
    MFVideoFormat_NV12, MFVideoFormat_RGB32, MFVideoTransferMatrix_BT601,
    MFVideoTransferMatrix_BT709,
};
use windows_core::Interface;

use super::stream_index;

#[derive(Clone, Copy)]
pub(super) struct VideoFormat {
    width: u32,
    height: u32,
    stride: i32,
    pub(super) crop: (u32, u32, u32, u32),
    pub(super) pixel_format: PixelFormat,
}

impl VideoFormat {
    pub(super) fn read(reader: &IMFSourceReader) -> windows_core::Result<Self> {
        let stream = stream_index(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0);
        // SAFETY: the reader and its media type are live; the blob buffer is local.
        unsafe {
            let media_type = reader.GetCurrentMediaType(stream)?;
            let subtype = media_type.GetGUID(&MF_MT_SUBTYPE)?;
            let is_nv12 = if subtype == MFVideoFormat_NV12 {
                true
            } else if subtype == MFVideoFormat_RGB32 {
                false
            } else {
                return Err(invalid());
            };
            let size = media_type.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let width = u32::try_from(size >> 32).unwrap_or(0);
            let height = u32::try_from(size & 0xffff_ffff).unwrap_or(0);
            let bytes_per_pixel = if is_nv12 { 1_u32 } else { 4_u32 };
            let packed = width
                .checked_mul(bytes_per_pixel)
                .and_then(|bytes| i32::try_from(bytes).ok())
                .filter(|bytes| *bytes > 0 && height > 0)
                .ok_or_else(invalid)?;
            let stride = media_type
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .map_or(packed, u32::cast_signed);
            let mut area = [0_u8; 16];
            let crop = match media_type.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area, None) {
                Ok(()) => aperture(&area, width, height),
                Err(_) => (0, 0, width, height),
            };
            let pixel_format = if is_nv12 {
                let matrix = media_type.GetUINT32(&MF_MT_YUV_MATRIX).ok();
                let range = media_type.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE).ok();
                PixelFormat::Nv12(nv12_color(matrix, range, crop.2, crop.3))
            } else {
                PixelFormat::Bgra8
            };
            Ok(Self {
                width,
                height,
                stride,
                crop,
                pixel_format,
            })
        }
    }

    pub(super) fn supports_nv12(&self) -> bool {
        matches!(self.pixel_format, PixelFormat::Nv12(_))
            && self.stride > 0
            && self.height.is_multiple_of(2)
            && self.crop.0.is_multiple_of(2)
            && self.crop.1.is_multiple_of(2)
            && self.crop.2 > 0
            && self.crop.3 > 0
            && self.crop.2.is_multiple_of(2)
            && self.crop.3.is_multiple_of(2)
    }
}

fn nv12_color(matrix: Option<u32>, range: Option<u32>, width: u32, height: u32) -> Nv12Color {
    let bt601_tag = u32::try_from(MFVideoTransferMatrix_BT601.0).unwrap_or(2);
    let bt709_tag = u32::try_from(MFVideoTransferMatrix_BT709.0).unwrap_or(1);
    let full_tag = u32::try_from(MFNominalRange_0_255.0).unwrap_or(1);
    let is_bt601 = match matrix {
        Some(value) if value == bt601_tag => true,
        Some(value) if value == bt709_tag => false,
        _ => width < 1280 && height < 720,
    };
    let is_full = range.is_some_and(|value| value == full_tag);
    match (is_bt601, is_full) {
        (false, false) => Nv12Color::Bt709Limited,
        (false, true) => Nv12Color::Bt709Full,
        (true, false) => Nv12Color::Bt601Limited,
        (true, true) => Nv12Color::Bt601Full,
    }
}

fn aperture(area: &[u8; 16], width: u32, height: u32) -> (u32, u32, u32, u32) {
    let left = i16::from_le_bytes([area[2], area[3]]);
    let top = i16::from_le_bytes([area[6], area[7]]);
    let crop_width = i32::from_le_bytes([area[8], area[9], area[10], area[11]]);
    let crop_height = i32::from_le_bytes([area[12], area[13], area[14], area[15]]);
    let left = u32::try_from(left).unwrap_or(0).min(width);
    let top = u32::try_from(top).unwrap_or(0).min(height);
    let crop_width = u32::try_from(crop_width).unwrap_or(0).min(width - left);
    let crop_height = u32::try_from(crop_height).unwrap_or(0).min(height - top);
    if crop_width == 0 || crop_height == 0 {
        (0, 0, width, height)
    } else {
        (left, top, crop_width, crop_height)
    }
}

fn invalid() -> windows_core::Error {
    windows::Win32::Foundation::E_UNEXPECTED.into()
}

fn copy_opaque_bgra(src: &[u8], dst: &mut [u8]) {
    let (src_wide, src_rem) = src.as_chunks::<8>();
    let (dst_wide, dst_rem) = dst.as_chunks_mut::<8>();
    for (src_pair, dst_pair) in src_wide.iter().zip(dst_wide.iter_mut()) {
        *dst_pair = (u64::from_le_bytes(*src_pair) | 0xFF00_0000_FF00_0000).to_le_bytes();
    }
    for (src_px, dst_px) in src_rem
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst_rem.as_chunks_mut::<4>().0.iter_mut())
    {
        *dst_px = (u32::from_le_bytes(*src_px) | 0xFF00_0000).to_le_bytes();
    }
}

fn convert_nv12_rows(
    bytes: &[u8],
    first_row: usize,
    pitch: isize,
    uv_plane_rows: u32,
    format: &VideoFormat,
    out: &mut Vec<u8>,
) -> Option<()> {
    if pitch <= 0 {
        return None;
    }
    let (crop_x, crop_y, width, height) = format.crop;
    if width == 0
        || height == 0
        || !width.is_multiple_of(2)
        || !height.is_multiple_of(2)
        || !crop_x.is_multiple_of(2)
        || !crop_y.is_multiple_of(2)
        || !uv_plane_rows.is_multiple_of(2)
        || crop_y.checked_add(height)? > uv_plane_rows
    {
        return None;
    }
    let stride = pitch.unsigned_abs();
    let row_bytes = usize::try_from(width).ok()?;
    let left = usize::try_from(crop_x).ok()?;
    if stride < usize::try_from(format.width).ok()? || left.checked_add(row_bytes)? > stride {
        return None;
    }
    let y_rows = usize::try_from(height).ok()?;
    let uv_rows = y_rows / 2;
    let crop_top = usize::try_from(crop_y).ok()?;
    let uv_crop_top = crop_top / 2;
    let plane_rows = usize::try_from(uv_plane_rows).ok()?;

    let y_start = first_row
        .checked_add(crop_top.checked_mul(stride)?)?
        .checked_add(left)?;
    let y_last_end = y_start
        .checked_add((y_rows - 1).checked_mul(stride)?)?
        .checked_add(row_bytes)?;
    let uv_plane_start = first_row.checked_add(plane_rows.checked_mul(stride)?)?;
    let uv_start = uv_plane_start
        .checked_add(uv_crop_top.checked_mul(stride)?)?
        .checked_add(left)?;
    let uv_last_end = uv_start
        .checked_add((uv_rows - 1).checked_mul(stride)?)?
        .checked_add(row_bytes)?;
    if y_last_end > bytes.len() || uv_last_end > bytes.len() {
        return None;
    }

    let y_bytes = row_bytes.checked_mul(y_rows)?;
    let uv_bytes = row_bytes.checked_mul(uv_rows)?;
    let total_size = y_bytes.checked_add(uv_bytes)?;
    out.truncate(total_size);
    if out.len() < total_size {
        out.try_reserve(total_size - out.len()).ok()?;
        out.resize(total_size, 0);
    }

    if stride == row_bytes && left == 0 {
        out[..y_bytes].copy_from_slice(&bytes[y_start..y_start + y_bytes]);
        out[y_bytes..total_size].copy_from_slice(&bytes[uv_start..uv_start + uv_bytes]);
    } else {
        let mut dst_offset = 0;
        for row in 0..y_rows {
            let src_start = y_start + row * stride;
            out[dst_offset..dst_offset + row_bytes]
                .copy_from_slice(&bytes[src_start..src_start + row_bytes]);
            dst_offset += row_bytes;
        }
        for row in 0..uv_rows {
            let src_start = uv_start + row * stride;
            out[dst_offset..dst_offset + row_bytes]
                .copy_from_slice(&bytes[src_start..src_start + row_bytes]);
            dst_offset += row_bytes;
        }
    }
    Some(())
}

fn nv12_plane_rows(bytes_len: usize, first_row: usize, stride: usize, format_height: u32) -> u32 {
    let Some(avail) = bytes_len.checked_sub(first_row) else {
        return format_height;
    };
    let Some(denom) = stride.checked_mul(3) else {
        return format_height;
    };
    if denom == 0 {
        return format_height;
    }
    let Some(doubled) = avail.checked_mul(2) else {
        return format_height;
    };
    if doubled % denom == 0
        && let Ok(derived) = u32::try_from(doubled / denom)
        && derived >= format_height
        && derived.is_multiple_of(2)
    {
        return derived;
    }
    format_height
}

fn extract_frame(
    bytes: &[u8],
    first_row: usize,
    pitch: isize,
    format: &VideoFormat,
    out: &mut Vec<u8>,
) -> Option<()> {
    match format.pixel_format {
        PixelFormat::Nv12(_) => {
            if pitch <= 0 {
                return None;
            }
            let uv_plane_rows =
                nv12_plane_rows(bytes.len(), first_row, pitch.unsigned_abs(), format.height);
            convert_nv12_rows(bytes, first_row, pitch, uv_plane_rows, format, out)
        }
        PixelFormat::Bgra8 | PixelFormat::Rgba8 => {
            convert_rows(bytes, first_row, pitch, format, out)
        }
    }
}

fn convert_rows(
    bytes: &[u8],
    first_row: usize,
    pitch: isize,
    format: &VideoFormat,
    bgra: &mut Vec<u8>,
) -> Option<()> {
    let (crop_x, crop_y, width, height) = format.crop;
    let row_bytes = usize::try_from(width).ok()?.checked_mul(4)?;
    let left = usize::try_from(crop_x).ok()?.checked_mul(4)?;
    let stride = pitch.unsigned_abs();
    if stride < usize::try_from(format.width).ok()?.checked_mul(4)? {
        return None;
    }
    let row_at = |row| {
        let offset = isize::try_from(row).ok()?.checked_mul(pitch)?;
        first_row.checked_add_signed(offset)?.checked_add(left)
    };
    let first = row_at(crop_y)?;
    let last = row_at(crop_y.checked_add(height.checked_sub(1)?)?)?;
    bytes.get(first.min(last)..first.max(last).checked_add(row_bytes)?)?;
    let size = row_bytes.checked_mul(usize::try_from(height).ok()?)?;
    bgra.truncate(size);
    if bgra.len() < size {
        bgra.try_reserve(size - bgra.len()).ok()?;
        bgra.resize(size, 0);
    }
    if pitch > 0 && stride == row_bytes {
        copy_opaque_bgra(bytes.get(first..first.checked_add(size)?)?, bgra);
    } else {
        let mut dst_offset = 0;
        for row in crop_y..crop_y.checked_add(height)? {
            let start = row_at(row)?;
            let src = bytes.get(start..start + row_bytes)?;
            copy_opaque_bgra(src, &mut bgra[dst_offset..dst_offset + row_bytes]);
            dst_offset += row_bytes;
        }
    }
    Some(())
}

#[derive(Default)]
pub(super) struct FrameBuffers(Vec<Arc<Vec<u8>>>);

impl FrameBuffers {
    pub(super) fn convert(
        &mut self,
        sample: &IMFSample,
        format: &VideoFormat,
    ) -> windows_core::Result<Arc<Vec<u8>>> {
        let mut reusable = Vec::new();
        if let Some(index) = self
            .0
            .iter()
            .position(|pixels| Arc::strong_count(pixels) == 1)
        {
            match Arc::try_unwrap(self.0.swap_remove(index)) {
                Ok(pixels) => reusable = pixels,
                Err(pixels) => self.0.push(pixels),
            }
        }
        frame_pixels(sample, format, &mut reusable)?;
        let pixels = Arc::new(reusable);
        if self.0.len() < 3 {
            self.0.push(Arc::clone(&pixels));
        }
        Ok(pixels)
    }
}

fn frame_pixels(
    sample: &IMFSample,
    format: &VideoFormat,
    bgra: &mut Vec<u8>,
) -> windows_core::Result<()> {
    // SAFETY: the buffer stays locked while a checked slice of `length` bytes is read.
    unsafe {
        let buffer = if sample.GetBufferCount()? == 1 {
            sample.GetBufferByIndex(0)?
        } else {
            sample.ConvertToContiguousBuffer()?
        };
        if let Ok(planar) = buffer.cast::<IMF2DBuffer2>() {
            let mut scanline = std::ptr::null_mut();
            let mut pitch = 0_i32;
            let mut start = std::ptr::null_mut();
            let mut length = 0;
            planar.Lock2DSize(
                MF2DBuffer_LockFlags_Read,
                &raw mut scanline,
                &raw mut pitch,
                &raw mut start,
                &raw mut length,
            )?;
            let length = usize::try_from(length).unwrap_or(0);
            let pixels = if start.is_null() || length > isize::MAX.unsigned_abs() {
                None
            } else {
                scanline.addr().checked_sub(start.addr()).and_then(|first| {
                    extract_frame(
                        std::slice::from_raw_parts(start, length),
                        first,
                        isize::try_from(pitch).ok()?,
                        format,
                        bgra,
                    )
                })
            };
            planar.Unlock2D()?;
            return pixels.ok_or_else(invalid);
        }
        let mut data = std::ptr::null_mut();
        let mut length = 0_u32;
        buffer.Lock(&raw mut data, None, Some(&raw mut length))?;
        let pitch = isize::try_from(format.stride).ok();
        let length = usize::try_from(length).unwrap_or(0);
        let pixels = if data.is_null() || length > isize::MAX.unsigned_abs() {
            None
        } else {
            pitch.and_then(|pitch| {
                let first = if pitch < 0 {
                    pitch
                        .unsigned_abs()
                        .checked_mul(usize::try_from(format.height - 1).unwrap_or(0))?
                } else {
                    0
                };
                extract_frame(
                    std::slice::from_raw_parts(data, length),
                    first,
                    pitch,
                    format,
                    bgra,
                )
            })
        };
        buffer.Unlock()?;
        pixels.ok_or_else(invalid)
    }
}

pub(super) fn audio_frames(
    sample: &IMFSample,
    channels: usize,
    frames: &mut Vec<[f32; 2]>,
) -> windows_core::Result<()> {
    frames.clear();
    // SAFETY: the buffer stays locked while its checked `length` bytes are read.
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let mut data = std::ptr::null_mut();
        let mut length = 0_u32;
        buffer.Lock(&raw mut data, None, Some(&raw mut length))?;
        let length = usize::try_from(length).unwrap_or(0);
        let Some(frame_bytes) = channels.checked_mul(4).filter(|bytes| *bytes > 0) else {
            buffer.Unlock()?;
            return Err(invalid());
        };
        if length == 0 {
            buffer.Unlock()?;
            return Ok(());
        }
        if data.is_null() || length > isize::MAX.unsigned_abs() || length % frame_bytes != 0 {
            buffer.Unlock()?;
            return Err(invalid());
        }
        let bytes = std::slice::from_raw_parts(data.cast_const(), length);
        frames.extend(bytes.chunks_exact(frame_bytes).map(|frame| {
            let left = f32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]);
            let right = if channels >= 2 {
                f32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]])
            } else {
                left
            };
            [left, right]
        }));
        buffer.Unlock()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use pageframe_dom::node::{Nv12Color, PixelFormat};

    use super::{VideoFormat, convert_nv12_rows, convert_rows};

    #[test]
    fn conversion_copies_contiguous_bgra_rows_with_opaque_alpha() {
        let bytes = [1, 2, 3, 0, 4, 5, 6, 0x12, 7, 8, 9, 0, 10, 11, 12, 0x34];
        let expected = [1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255];
        let mut pixels = Vec::new();
        let format = VideoFormat {
            width: 2,
            height: 2,
            stride: 8,
            crop: (0, 0, 2, 2),
            pixel_format: PixelFormat::Bgra8,
        };
        assert_eq!(convert_rows(&bytes, 0, 8, &format, &mut pixels), Some(()));
        assert_eq!(pixels, expected);
        let storage = pixels.as_ptr();
        assert_eq!(convert_rows(&bytes, 0, 8, &format, &mut pixels), Some(()));
        assert_eq!(pixels.as_ptr(), storage);
        assert_eq!(pixels, expected);
    }

    #[test]
    fn conversion_crops_padded_rows_in_either_direction() {
        let bytes = [
            1, 2, 3, 0, 4, 5, 6, 0x12, 0, 0, 0, 0, 7, 8, 9, 0, 10, 11, 12, 0x34, 0, 0, 0, 0,
        ];
        let mut pixels = Vec::new();
        let format = VideoFormat {
            width: 2,
            height: 2,
            stride: 12,
            crop: (1, 0, 1, 2),
            pixel_format: PixelFormat::Bgra8,
        };
        assert_eq!(convert_rows(&bytes, 0, 12, &format, &mut pixels), Some(()));
        assert_eq!(pixels, [4, 5, 6, 255, 10, 11, 12, 255]);
        let storage = pixels.as_ptr();
        assert_eq!(
            convert_rows(&bytes, 12, -12, &format, &mut pixels),
            Some(())
        );
        assert_eq!(pixels, [10, 11, 12, 255, 4, 5, 6, 255]);
        assert_eq!(pixels.as_ptr(), storage);
        assert_eq!(
            convert_rows(&bytes[..15], 0, 12, &format, &mut pixels),
            None
        );
    }

    #[test]
    fn nv12_copies_contiguous_planes_and_reuses_buffer() {
        let bytes = [10, 20, 30, 40, 50, 60, 70, 80, 100, 110, 120, 130];
        let mut out = Vec::new();
        let format = VideoFormat {
            width: 4,
            height: 2,
            stride: 4,
            crop: (0, 0, 4, 2),
            pixel_format: PixelFormat::Nv12(Nv12Color::Bt709Limited),
        };
        assert_eq!(
            convert_nv12_rows(&bytes, 0, 4, 2, &format, &mut out),
            Some(())
        );
        assert_eq!(out, bytes);
        let storage = out.as_ptr();
        assert_eq!(
            convert_nv12_rows(&bytes, 0, 4, 2, &format, &mut out),
            Some(())
        );
        assert_eq!(out.as_ptr(), storage);
    }

    #[test]
    fn nv12_crops_padded_dxva_surface_with_aligned_uv_offset() {
        let bytes = [
            0, 0, 11, 12, 99, 99, 0, 0, 21, 22, 99, 99, 0, 0, 31, 32, 99, 99, 0, 0, 41, 42, 99, 99,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 101, 102, 99, 99, 0, 0, 201, 202, 99, 99, 0,
            0, 0, 0, 0, 0,
        ];
        let mut out = Vec::new();
        let format = VideoFormat {
            width: 4,
            height: 4,
            stride: 6,
            crop: (2, 2, 2, 2),
            pixel_format: PixelFormat::Nv12(Nv12Color::Bt709Limited),
        };
        assert_eq!(
            convert_nv12_rows(&bytes, 0, 6, 6, &format, &mut out),
            Some(())
        );
        assert_eq!(out, [31, 32, 41, 42, 201, 202]);

        let odd = VideoFormat {
            crop: (1, 0, 2, 2),
            ..format
        };
        assert_eq!(convert_nv12_rows(&bytes, 0, 6, 6, &odd, &mut out), None);
        assert_eq!(
            convert_nv12_rows(&bytes[..40], 0, 6, 6, &format, &mut out),
            None
        );
    }
}
