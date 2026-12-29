use std::{cell::RefCell, slice};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    System::Threading::{GetCurrentProcessId, GetCurrentThreadId},
    UI::{
        Input::{
            Ime::{IMR_DOCUMENTFEED, RECONVERTSTRING},
            KeyboardAndMouse::GetFocus,
        },
        WindowsAndMessaging::{
            GetWindowThreadProcessId, IsWindowUnicode, SendMessageW, WM_IME_REQUEST,
        },
    },
};

const HEADER: usize = size_of::<RECONVERTSTRING>();
// The editor chooses the size of the whole document fragment, including text after the caret.
const MAX_BYTES: usize = 1024 * 1024;

fn focused(hwnd: HWND) -> bool {
    let mut pid = 0;
    unsafe {
        !hwnd.0.is_null()
            && GetFocus() == hwnd
            && GetWindowThreadProcessId(hwnd, Some(&mut pid)) == GetCurrentThreadId()
            && pid == GetCurrentProcessId()
            && IsWindowUnicode(hwnd).as_bool()
            && !super::is_password_field(hwnd)
    }
}

pub(super) fn preceding(hwnd: HWND) -> Option<String> {
    // A synchronous window procedure may re-enter TSF or move the focus.
    thread_local! {
        static READING: RefCell<()> = const { RefCell::new(()) };
    }
    READING.with(|reading| {
        let _guard = reading.try_borrow_mut().ok()?;
        let request = |data| {
            if !focused(hwnd) {
                return None;
            }
            let result = unsafe {
                SendMessageW(
                    hwnd,
                    WM_IME_REQUEST,
                    Some(WPARAM(IMR_DOCUMENTFEED as usize)),
                    data,
                )
            };
            usize::try_from(result.0).ok().filter(|n| *n > 0)
        };
        let size = request(None)?;
        if !(HEADER..=MAX_BYTES).contains(&size) {
            return None;
        }
        // Keep DWORD alignment and initialize the entire buffer before calling the host.
        let mut block = Vec::new();
        let count = size.div_ceil(HEADER);
        block.try_reserve_exact(count).ok()?;
        block.resize(count, RECONVERTSTRING::default());
        block[0].dwSize = size as u32;
        let result = request(Some(LPARAM(block.as_mut_ptr() as isize)))?;
        if result > size || !focused(hwnd) {
            return None;
        }
        // RECONVERTSTRING consists exclusively of DWORDs. Only expose the requested bytes.
        let body = unsafe {
            slice::from_raw_parts(block.as_ptr().add(1).cast::<u16>(), (size - HEADER) / 2)
        };
        parse(&block[0], body)
    })
}

fn units(bytes: u32) -> Option<usize> {
    bytes.is_multiple_of(2).then_some((bytes / 2) as usize)
}

fn parse(header: &RECONVERTSTRING, body: &[u16]) -> Option<String> {
    if header.dwVersion != 0 {
        return None;
    }
    // All offsets are bytes. Both subranges are relative to the start of the string.
    let available = units(header.dwSize)?.checked_sub(HEADER / 2)?;
    let start = units(header.dwStrOffset)?.checked_sub(HEADER / 2)?;
    let text = body
        .get(start..available)?
        .get(..header.dwStrLen as usize)?;
    let comp = units(header.dwCompStrOffset)?;
    let target = units(header.dwTargetStrOffset)?;
    let boundaries = [
        0,
        comp,
        target,
        target.checked_add(header.dwTargetStrLen as usize)?,
        comp.checked_add(header.dwCompStrLen as usize)?,
        text.len(),
    ];
    // The target must be inside the composition. No boundary may split a surrogate pair.
    for pair in boundaries.windows(2) {
        let part = text.get(pair[0]..pair[1])?;
        if !char::decode_utf16(part.iter().copied()).all(|c| matches!(c, Ok(ch) if ch != '\0')) {
            return None;
        }
    }
    let mut from = comp.saturating_sub(xhim_ipc::CONTEXT_UNITS);
    if matches!(text.get(from), Some(0xdc00..=0xdfff)) {
        from += 1;
    }
    String::from_utf16(&text[from..comp]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(text: &str) -> (RECONVERTSTRING, Vec<u16>) {
        let body: Vec<_> = text.encode_utf16().collect();
        let bytes = (body.len() * 2) as u32;
        let header = RECONVERTSTRING {
            dwSize: HEADER as u32 + bytes,
            dwStrOffset: HEADER as u32,
            dwStrLen: bytes / 2,
            dwCompStrOffset: bytes,
            dwTargetStrOffset: bytes,
            ..Default::default()
        };
        (header, body)
    }

    #[test]
    fn excludes_the_whole_selection_and_following_text() {
        let (mut h, body) = feed("_好🙂选中字后");
        h.dwStrOffset += 2;
        h.dwStrLen -= 1;
        h.dwCompStrOffset = 6;
        h.dwCompStrLen = 3;
        h.dwTargetStrOffset = 8;
        h.dwTargetStrLen = 1;
        assert_eq!(parse(&h, &body).as_deref(), Some("好🙂"));
        h.dwTargetStrOffset = 4;
        assert_eq!(parse(&h, &body), None);
        h.dwTargetStrOffset = 12;
        assert_eq!(parse(&h, &body), None);
    }

    #[test]
    fn valid_empty_context_and_utf16_tail() {
        let (h, body) = feed("");
        assert_eq!(parse(&h, &body).as_deref(), Some(""));
        for n in [126, 127, 128, 129] {
            let (h, body) = feed(&format!("前🙂{}", "好".repeat(n)));
            let prefix = if n == 126 { "🙂" } else { "" };
            assert_eq!(
                parse(&h, &body).unwrap(),
                format!("{prefix}{}", "好".repeat(n.min(128)))
            );
        }
    }

    #[test]
    fn rejects_invalid_layout_or_split_unicode() {
        let (h, body) = feed("🙂码");
        for bad in [
            RECONVERTSTRING { dwVersion: 1, ..h },
            RECONVERTSTRING {
                dwSize: h.dwSize + 2,
                ..h
            },
            RECONVERTSTRING {
                dwSize: h.dwSize - 2,
                ..h
            },
            RECONVERTSTRING {
                dwStrOffset: 0,
                ..h
            },
            RECONVERTSTRING {
                dwStrOffset: h.dwStrOffset + 1,
                ..h
            },
            RECONVERTSTRING {
                dwStrLen: u32::MAX,
                ..h
            },
            RECONVERTSTRING {
                dwCompStrLen: u32::MAX,
                ..h
            },
            RECONVERTSTRING {
                dwTargetStrLen: u32::MAX,
                ..h
            },
            RECONVERTSTRING {
                dwCompStrOffset: 1,
                ..h
            },
            RECONVERTSTRING {
                dwCompStrOffset: 2,
                dwTargetStrOffset: 2,
                ..h
            },
        ] {
            assert_eq!(parse(&bad, &body), None);
        }
        assert_eq!(parse(&h, &[0xd800, 65, 66]), None);
        assert_eq!(parse(&h, &[65, 0, 66]), None);
    }
}
