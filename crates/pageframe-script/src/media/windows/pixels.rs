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
                .map(u32::cast_signed)
                .unwrap_or(packed);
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
    let x = i16::from_le_bytes([area[2], area[3]]);
    let y = i16::from_le_bytes([area[6], area[7]]);
    let w = i32::from_le_bytes([area[8], area[9], area[10], area[11]]);
    let h = i32::from_le_bytes([area[12], area[13], area[14], area[15]]);
    let x = u32::try_from(x).unwrap_or(0).min(width);
    let y = u32::try_from(y).unwrap_or(0).min(height);
    let w = u32::try_from(w).unwrap_or(0).min(width - x);
    let h = u32::try_from(h).unwrap_or(0).min(height - y);
    if w == 0 || h == 0 {
        (0, 0, width, height)
    } else {
        (x, y, w, h)
    }
}

fn invalid() -> windows_core::Error {
    windows::Win32::Foundation::E_UNEXPECTED.into()
}

fn convert_rows(
    bytes: &[u8],
    first_row: usize,
    pitch: isize,
    format: &VideoFormat,
    rgba: &mut Vec<u8>,
) -> Option<()> {
    let (x, y, width, height) = format.crop;
    let row_bytes = usize::try_from(width).ok()?.checked_mul(4)?;
    let left = usize::try_from(x).ok()?.checked_mul(4)?;
    let stride = pitch.unsigned_abs();
    if stride < usize::try_from(format.width).ok()?.checked_mul(4)? {
        return None;
    }
    let row_at = |row| {
        let offset = isize::try_from(row).ok()?.checked_mul(pitch)?;
        first_row.checked_add_signed(offset)?.checked_add(left)
    };
    let first = row_at(y)?;
    let last = row_at(y.checked_add(height.checked_sub(1)?)?)?;
    bytes.get(first.min(last)..first.max(last).checked_add(row_bytes)?)?;
    let size = row_bytes.checked_mul(usize::try_from(height).ok()?)?;
    rgba.clear();
    rgba.try_reserve(size).ok()?;
    for (row, output) in (y..y.checked_add(height)?)
        .zip(rgba.spare_capacity_mut()[..size].chunks_exact_mut(row_bytes))
    {
        let start = row_at(row)?;
        swizzle(bytes.get(start..start + row_bytes)?, output);
    }
    // SAFETY: the row loop above wrote every one of the `size` bytes via `swizzle`.
    unsafe { rgba.set_len(size) };
    Some(())
}

#[inline]
fn swizzle_u32(bgra: u32) -> [u8; 4] {
    let rgba = 0xff00_0000
        | (bgra & 0x0000_ff00)
        | ((bgra & 0x00ff_0000) >> 16)
        | ((bgra & 0x0000_00ff) << 16);
    rgba.to_le_bytes()
}

fn swizzle(input: &[u8], output: &mut [std::mem::MaybeUninit<u8>]) {
    let (in_blocks, in_rest) = input.as_chunks::<16>();
    let (out_blocks, out_rest) = output.as_chunks_mut::<16>();
    for (source, target) in in_blocks.iter().zip(out_blocks) {
        let mut bytes = [0u8; 16];
        for px in 0..4 {
            let offset = px * 4;
            let bgra = u32::from_le_bytes([
                source[offset],
                source[offset + 1],
                source[offset + 2],
                source[offset + 3],
            ]);
            let rgba = swizzle_u32(bgra);
            bytes[offset] = rgba[0];
            bytes[offset + 1] = rgba[1];
            bytes[offset + 2] = rgba[2];
            bytes[offset + 3] = rgba[3];
        }
        *target = bytes.map(std::mem::MaybeUninit::new);
    }
    for (source, target) in in_rest
        .as_chunks::<4>()
        .0
        .iter()
        .zip(out_rest.as_chunks_mut::<4>().0)
    {
        *target = swizzle_u32(u32::from_le_bytes(*source)).map(std::mem::MaybeUninit::new);
    }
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
    rgba: &mut Vec<u8>,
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
                        rgba,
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
                    rgba,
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
    use super::{VideoFormat, convert_rows, swizzle};

    #[test]
    fn swizzle_handles_simd_blocks_and_tail_pixels() {
        for pixel_count in [0usize, 1, 3, 4, 5, 17] {
            let mut input = Vec::with_capacity(pixel_count * 4);
            let mut expected = Vec::with_capacity(pixel_count * 4);
            for i in 0..u8::try_from(pixel_count).unwrap_or(0) {
                let b = i.wrapping_mul(17);
                let g = i.wrapping_mul(31).wrapping_add(1);
                let r = i.wrapping_mul(53).wrapping_add(2);
                input.extend_from_slice(&[b, g, r, 0x12]);
                expected.extend_from_slice(&[r, g, b, 255]);
            }
            let mut out = vec![std::mem::MaybeUninit::uninit(); pixel_count * 4];
            swizzle(&input, &mut out);
            let actual: Vec<u8> = out
                .into_iter()
                // SAFETY: `swizzle` initializes every output byte for `input.len()` multiples of 4.
                .map(|b| unsafe { b.assume_init() })
                .collect();
            assert_eq!(actual, expected, "pixel_count={pixel_count}");
        }
    }

    #[test]
    fn conversion_crops_padded_rows_in_either_direction() {
        let bytes = [
            1, 2, 3, 0, 4, 5, 6, 0, 0, 0, 0, 0, 7, 8, 9, 0, 10, 11, 12, 0, 0, 0, 0, 0,
        ];
        let mut pixels = Vec::new();
        let format = VideoFormat {
            width: 2,
            height: 2,
            stride: 12,
            crop: (1, 0, 1, 2),
        };
        assert_eq!(convert_rows(&bytes, 0, 12, &format, &mut pixels), Some(()));
        assert_eq!(pixels, [6, 5, 4, 255, 12, 11, 10, 255]);
        let storage = pixels.as_ptr();
        assert_eq!(
            convert_rows(&bytes, 12, -12, &format, &mut pixels),
            Some(())
        );
        assert_eq!(pixels, [12, 11, 10, 255, 6, 5, 4, 255]);
        assert_eq!(pixels.as_ptr(), storage);
        assert_eq!(
            convert_rows(&bytes[..15], 0, 12, &format, &mut pixels),
            None
        );
    }
}
