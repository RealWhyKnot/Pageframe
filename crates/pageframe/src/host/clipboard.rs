#[cfg(windows)]
mod system {
    use std::thread;
    use std::time::Duration;

    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
    use windows::Win32::System::Ole::CF_UNICODETEXT;

    const TRIES: u32 = 5;
    const RETRY: Duration = Duration::from_millis(10);
    const MAX_UNITS: usize = 1 << 22;

    struct Opened;

    impl Opened {
        fn new() -> Option<Self> {
            for _ in 0..TRIES {
                // SAFETY: OpenClipboard takes no pointers and Opened closes it again on drop.
                if unsafe { OpenClipboard(None) }.is_ok() {
                    return Some(Self);
                }
                thread::sleep(RETRY);
            }
            None
        }
    }

    impl Drop for Opened {
        fn drop(&mut self) {
            // SAFETY: an Opened only exists while this thread holds the clipboard open.
            let _ = unsafe { CloseClipboard() };
        }
    }

    fn text_format() -> u32 {
        u32::from(CF_UNICODETEXT.0)
    }

    pub(super) fn from_wide(wide: &[u16]) -> String {
        let end = wide
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(wide.len())
            .min(MAX_UNITS);
        String::from_utf16_lossy(&wide[..end]).replace("\r\n", "\n")
    }

    pub(super) fn to_wide(text: &str) -> Vec<u16> {
        text.replace("\r\n", "\n")
            .replace('\n', "\r\n")
            .encode_utf16()
            .take(MAX_UNITS)
            .chain(std::iter::once(0))
            .collect()
    }

    pub(super) fn read_text() -> Option<String> {
        let _opened = Opened::new()?;
        // SAFETY: the clipboard is open on this thread until _opened drops.
        let memory = HGLOBAL(unsafe { GetClipboardData(text_format()) }.ok()?.0);
        // SAFETY: memory is the clipboard's text block, valid while the clipboard stays open.
        let units = unsafe { GlobalSize(memory) } / size_of::<u16>();
        // SAFETY: as above, locking only pins the block for reading.
        let data = unsafe { GlobalLock(memory) }.cast::<u16>();
        if data.is_null() {
            return None;
        }
        // SAFETY: GlobalLock returned the start of a block holding at least `units` UTF-16 units.
        let text = from_wide(unsafe { std::slice::from_raw_parts(data, units) });
        // SAFETY: this matches the GlobalLock above.
        let _ = unsafe { GlobalUnlock(memory) };
        Some(text)
    }

    pub(super) fn write_text(text: &str) -> bool {
        let wide = to_wide(text);
        let Some(_opened) = Opened::new() else {
            return false;
        };
        // SAFETY: the clipboard is open on this thread until _opened drops.
        if unsafe { EmptyClipboard() }.is_err() {
            return false;
        }
        // SAFETY: GlobalAlloc takes no pointers.
        let Ok(memory) = (unsafe { GlobalAlloc(GMEM_MOVEABLE, size_of_val(wide.as_slice())) })
        else {
            return false;
        };
        // SAFETY: memory is a fresh block that only this function knows about.
        let data = unsafe { GlobalLock(memory) }.cast::<u16>();
        if !data.is_null() {
            // SAFETY: the locked block was sized for exactly wide.len() units.
            unsafe { std::ptr::copy_nonoverlapping(wide.as_ptr(), data, wide.len()) };
            // SAFETY: this matches the GlobalLock above.
            let _ = unsafe { GlobalUnlock(memory) };
            // SAFETY: on success the clipboard takes ownership of the block.
            if unsafe { SetClipboardData(text_format(), Some(HANDLE(memory.0))) }.is_ok() {
                return true;
            }
        }
        // SAFETY: the clipboard never took the block, so it is still ours to free.
        let _ = unsafe { GlobalFree(Some(memory)) };
        false
    }

    #[cfg(test)]
    mod tests {
        use super::{from_wide, to_wide};

        #[test]
        fn clipboard_text_round_trips_through_utf16() {
            let wide: Vec<u16> = "clip\r\nnext 🎮\0junk".encode_utf16().collect();
            assert_eq!(from_wide(&wide), "clip\nnext 🎮");
            assert_eq!(from_wide(&[]), "");
            let back = to_wide("a\nb\r\nc");
            assert_eq!(back, "a\r\nb\r\nc\0".encode_utf16().collect::<Vec<_>>());
            assert_eq!(from_wide(&back), "a\nb\nc");
        }
    }
}

#[cfg(not(windows))]
mod system {
    pub(super) fn read_text() -> Option<String> {
        None
    }

    pub(super) fn write_text(_text: &str) -> bool {
        false
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum ClipboardMode {
    #[default]
    System,
    Events,
}

impl ClipboardMode {
    pub(super) fn read(self) -> Option<String> {
        match self {
            Self::System => system::read_text(),
            Self::Events => None,
        }
    }

    pub(super) fn write(self, text: &str) -> bool {
        match self {
            Self::System => system::write_text(text),
            Self::Events => false,
        }
    }
}
