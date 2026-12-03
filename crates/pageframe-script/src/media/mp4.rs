use std::io::ErrorKind;
use std::time::{Duration, Instant};

use super::source::ByteSource;

const MAX_METADATA: u64 = 256 * 1024;
const METADATA_BUDGET: Duration = Duration::from_millis(200);

fn integer(bytes: &[u8], offset: usize, width: usize) -> Option<u64> {
    let mut value = [0; 8];
    let end = offset.checked_add(width)?;
    value
        .get_mut(8_usize.checked_sub(width)?..)?
        .copy_from_slice(bytes.get(offset..end)?);
    Some(u64::from_be_bytes(value))
}

fn box_size(header: &[u8], large: &[u8]) -> Option<(u64, usize)> {
    match integer(header, 0, 4)? {
        0 => None,
        1 => Some((integer(large, 0, 8)?, 16)),
        size => Some((size, 8)),
    }
}

fn boxes(mut bytes: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    std::iter::from_fn(move || {
        let kind = bytes.get(4..8)?;
        let (size, header) = box_size(bytes.get(..8)?, bytes.get(8..).unwrap_or_default())?;
        let size = usize::try_from(size).ok()?;
        let body = bytes.get(header..size)?;
        bytes = bytes.get(size..)?;
        Some((kind, body))
    })
}

fn child(bytes: &[u8], name: [u8; 4]) -> Option<&[u8]> {
    boxes(bytes).find_map(|(kind, body)| (kind == name.as_slice()).then_some(body))
}

fn video_offset(movie: &[u8]) -> Option<f64> {
    for (kind, track) in boxes(movie) {
        if kind != b"trak" {
            continue;
        }
        let Some(media) = child(track, *b"mdia") else {
            continue;
        };
        if child(media, *b"hdlr").and_then(|handler| handler.get(8..12)) != Some(b"vide") {
            continue;
        }
        let header = child(media, *b"mdhd")?;
        let time_scale = match header.first()? {
            0 => integer(header, 12, 4)?,
            1 => integer(header, 20, 4)?,
            _ => return None,
        };
        let edits = child(child(track, *b"edts")?, *b"elst")?;
        if time_scale == 0 || integer(edits, 4, 4)? != 1 {
            return None;
        }
        let (time, rate) = match edits.first()? {
            0 => (
                i64::from(i32::from_be_bytes(edits.get(12..16)?.try_into().ok()?)),
                16,
            ),
            1 => (i64::from_be_bytes(edits.get(16..24)?.try_into().ok()?), 24),
            _ => return None,
        };
        if time <= 0 || integer(edits, rate, 4)? != 65_536 {
            return None;
        }
        return Some(
            num_traits::ToPrimitive::to_f64(&time)? / num_traits::ToPrimitive::to_f64(&time_scale)?,
        );
    }
    None
}

fn read_metadata(source: &mut dyn ByteSource, mut buf: &mut [u8], deadline: Instant) -> Option<()> {
    while !buf.is_empty() {
        match source.read_until(buf, deadline) {
            Ok(0) => return None,
            Ok(count) => buf = buf.get_mut(count..)?,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    Some(())
}

fn read_movie(source: &mut dyn ByteSource, deadline: Instant) -> Option<Vec<u8>> {
    let end = source.len().min(MAX_METADATA);
    while source.position().checked_add(8)? <= end {
        let start = source.position();
        let mut header = [0; 8];
        let mut large = [0; 8];
        read_metadata(source, &mut header, deadline)?;
        let kind = header.get(4..8)?;
        if kind == b"mdat" {
            return None;
        }
        if integer(&header, 0, 4)? == 1 {
            if start.checked_add(16)? > end {
                return None;
            }
            read_metadata(source, &mut large, deadline)?;
        }
        let (size, header) = box_size(&header, &large)?;
        let payload = size.checked_sub(u64::try_from(header).ok()?)?;
        let next = start.checked_add(size)?;
        if next > end {
            return None;
        }
        if kind == b"moov" {
            let mut movie = vec![0; usize::try_from(payload).ok()?];
            read_metadata(source, &mut movie, deadline)?;
            return Some(movie);
        }
        source.set_position(next);
    }
    None
}

pub(super) fn initial_video_offset(source: &mut dyn ByteSource) -> Option<f64> {
    let position = source.position();
    let offset =
        read_movie(source, Instant::now() + METADATA_BUDGET).and_then(|movie| video_offset(&movie));
    source.set_position(position);
    offset
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read};

    use super::*;

    struct MemorySource<'a>(Cursor<&'a [u8]>);

    impl Read for MemorySource<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.0.read(buf)
        }
    }

    impl ByteSource for MemorySource<'_> {
        fn len(&self) -> u64 {
            self.0.get_ref().len().try_into().unwrap()
        }

        fn position(&self) -> u64 {
            self.0.position()
        }

        fn set_position(&mut self, position: u64) {
            self.0.set_position(position);
        }

        fn content_type(&self) -> Option<&str> {
            None
        }
    }

    #[test]
    fn malformed_movie_boxes_leave_the_source_at_its_original_position() {
        for bytes in [
            &b"\x00\x00\x00\x01moov\xff\xff\xff\xff\xff\xff\xff\xff"[..],
            b"\x00\x00\x00\x01moov\x00\x00\x00",
            b"\x00\x00\x00\x07moov",
            b"\x00\x00\x00\x10moov\x00\x00\x00\x01trak",
        ] {
            let mut source = MemorySource(Cursor::new(bytes));
            assert_eq!(initial_video_offset(&mut source), None);
            assert_eq!(source.position(), 0);
        }
    }

    #[test]
    fn edit_probe_respects_the_read_deadline() {
        let mut source = MemorySource(Cursor::new(&b"\x00\x00\x00\x08moov"[..]));
        assert_eq!(read_movie(&mut source, Instant::now()), None);
        assert_eq!(source.position(), 0);
    }
}
