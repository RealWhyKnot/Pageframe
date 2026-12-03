use std::sync::Arc;

use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer2, IMFSample, IMFSourceReader, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE,
    MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_SUBTYPE, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF2DBuffer_LockFlags_Read, MFVideoFormat_RGB32,
};
use windows_core::Interface;

use super::stream_index;

#[derive(Clone, Copy)]
pub(super) struct VideoFormat {
    width: u32,
    height: u32,
    stride: i32,
    pub(super) crop: (u32, u32, u32, u32),
}

impl VideoFormat {
    pub(super) fn read(reader: &IMFSourceReader) -> windows_core::Result<Self> {
        let stream = stream_index(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0);
        // SAFETY: the reader and its media type are live; the blob buffer is local.
        unsafe {
            let media_type = reader.GetCurrentMediaType(stream)?;
            if media_type.GetGUID(&MF_MT_SUBTYPE)? != MFVideoFormat_RGB32 {
                return Err(invalid());
            }
            let size = media_type.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let width = u32::try_from(size >> 32).unwrap_or(0);
            let height = u32::try_from(size & 0xffff_ffff).unwrap_or(0);
            let packed = width
                .checked_mul(4)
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
            Ok(Self {
                width,
                height,
                stride,
                crop,
            })
        }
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
    for (src_px, dst_px) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<4>().0.iter_mut())
    {
        *dst_px = (u32::from_le_bytes(*src_px) | 0xFF00_0000).to_le_bytes();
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
                    convert_rows(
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
                convert_rows(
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
    use super::{VideoFormat, convert_rows};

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
}
