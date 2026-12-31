//! Window text operations — shared logic for SetWindowText, GetWindowText(Length).

use rine_types::errors::BOOL;
use rine_types::windows::*;
use text::{write_ansi_truncating_nul, write_wide_truncating_nul};

use crate::backend::set_native_title;
use crate::window_lifecycle::invalidate_rect_on;

/// Decodes the single-byte buffer the `A` entry points hand over as a
/// message argument — the string `WM_SETTEXT` carries in `l_param`. A null
/// pointer means the caller clears the row, as Windows does. The `W`
/// entry points' UTF-16 buffers are not decoded yet.
///
/// # Safety
/// The caller must pass a pointer the message route carried as a message
/// argument, read in the run's own address space: the exception to "the
/// bitness crates read guest pointers" that message arguments force, the
/// way `dialogs.rs`'s control trio already reads its `WM_SETTEXT`
/// argument.
pub(crate) unsafe fn ansi_message_argument(l_param: isize) -> String {
    let src = {
        use std::os::raw::c_char;
        l_param as *const c_char
    };
    if src.is_null() {
        String::new()
    } else {
        unsafe { std::ffi::CStr::from_ptr(src) }
            .to_string_lossy()
            .into_owned()
    }
}

/// SetWindowText — set the title bar text for a window.
///
/// Returns `BOOL::TRUE` on success, `BOOL::FALSE` if the HWND is not found.
pub fn set_window_text(hwnd: HWND, text: String) -> BOOL {
    set_window_text_on(window_manager(), hwnd, text)
}

/// `SetWindowText` against the window manager it was handed: the entry
/// above reads the run's manager from its session state bundle, and this
/// seam lets a moved-family test title its own bundle's window (story 17
/// of the per-session spec).
pub(crate) fn set_window_text_on(manager: &WindowManager, hwnd: HWND, text: String) -> BOOL {
    if manager.get_window(hwnd).is_none() {
        return BOOL::FALSE;
    }

    let backend_title = text.clone();

    manager.update_window(hwnd, |state| {
        state.title = text;
    });

    set_native_title(hwnd, &backend_title);
    let _ = invalidate_rect_on(manager, hwnd, None, BOOL::FALSE);

    BOOL::TRUE
}

/// GetWindowTextA — copy the window title into an ANSI buffer.
///
/// Returns the number of characters copied, excluding the null terminator.
///
/// # Safety
/// `buffer` must point to at least `max_count` bytes of writable memory.
pub unsafe fn get_window_text_a(hwnd: HWND, buffer: *mut u8, max_count: i32) -> i32 {
    unsafe { get_window_text_a_on(window_manager(), hwnd, buffer, max_count) }
}

/// `GetWindowTextA` against the window manager it was handed: the entry
/// above reads the run's manager from its session state bundle, and this
/// seam lets a moved-family test read its own bundle's window titles
/// (story 17 of the per-session spec).
///
/// # Safety
/// Same as `get_window_text_a`.
pub(crate) unsafe fn get_window_text_a_on(
    manager: &WindowManager,
    hwnd: HWND,
    buffer: *mut u8,
    max_count: i32,
) -> i32 {
    let title = match manager.get_window(hwnd) {
        Some(state) => state.title,
        None => return 0,
    };

    unsafe { write_ansi_truncating_nul(buffer, max_count as isize, title.as_bytes()) as i32 }
}

/// GetWindowTextW — copy the window title into a UTF-16 buffer.
///
/// Returns the number of code units copied, excluding the null terminator.
///
/// # Safety
/// `buffer` must point to at least `max_count` u16s of writable memory.
pub unsafe fn get_window_text_w(hwnd: HWND, buffer: *mut u16, max_count: i32) -> i32 {
    unsafe { get_window_text_w_on(window_manager(), hwnd, buffer, max_count) }
}

/// `GetWindowTextW` against the window manager it was handed: the entry
/// above reads the run's manager from its session state bundle, and this
/// seam lets a moved-family test read its own bundle's window titles
/// (story 17 of the per-session spec).
///
/// # Safety
/// Same as `get_window_text_w`.
pub(crate) unsafe fn get_window_text_w_on(
    manager: &WindowManager,
    hwnd: HWND,
    buffer: *mut u16,
    max_count: i32,
) -> i32 {
    let title = match manager.get_window(hwnd) {
        Some(state) => state.title,
        None => return 0,
    };

    let wide: Vec<u16> = title.encode_utf16().collect();
    unsafe { write_wide_truncating_nul(buffer, max_count as isize, &wide) as i32 }
}

/// GetWindowTextLength(A/W) — return the number of characters in the window title.
///
/// Returns the character count, not counting the null terminator.
pub fn get_window_text_length(hwnd: HWND) -> i32 {
    get_window_text_length_on(window_manager(), hwnd)
}

/// `GetWindowTextLength` against the window manager it was handed: the
/// entry above reads the run's manager from its session state bundle, and
/// this seam lets a moved-family test measure its own bundle's window
/// titles (story 17 of the per-session spec).
pub(crate) fn get_window_text_length_on(manager: &WindowManager, hwnd: HWND) -> i32 {
    match manager.get_window(hwnd) {
        Some(state) => state.title.len() as i32,
        None => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The moved-family lane (story 17 of the per-session spec): each test
    // drives its own window manager directly, so the lane needs no
    // shared-static guard for the window rows it answers.

    fn test_window_state(title: &str) -> WindowState {
        WindowState {
            hwnd: HWND::NULL,
            class_name: "test-window-text".to_owned(),
            title: title.to_owned(),
            style: 0,
            ex_style: 0,
            rect: Rect::default(),
            client_rect: Rect::default(),
            parent: HWND::NULL,
            visible: true,
            enabled: true,
            wnd_proc: 0,
            user_data: 0,
            menu: None,
            system_menu: None,
        }
    }

    #[test]
    fn set_window_text_updates_title() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state(""));
        assert_eq!(
            set_window_text_on(&run, hwnd, "new title".to_owned()),
            BOOL::TRUE
        );
        let state = run.get_window(hwnd).unwrap();
        assert_eq!(state.title, "new title");
    }

    #[test]
    fn set_window_text_replaces_existing() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state("old"));
        assert_eq!(
            set_window_text_on(&run, hwnd, "updated".to_owned()),
            BOOL::TRUE
        );
        let state = run.get_window(hwnd).unwrap();
        assert_eq!(state.title, "updated");
    }

    #[test]
    fn get_window_text_a_copies_ansi_title() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state("Hello"));
        let mut buf = [0u8; 16];
        let len = unsafe { get_window_text_a_on(&run, hwnd, buf.as_mut_ptr(), 16) };
        assert_eq!(len, 5);
        assert_eq!(&buf[..6], b"Hello\0");
    }

    #[test]
    fn get_window_text_a_truncates_to_buffer() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state("Hello World"));
        let mut buf = [0u8; 6];
        let len = unsafe { get_window_text_a_on(&run, hwnd, buf.as_mut_ptr(), 6) };
        assert_eq!(len, 5);
        assert_eq!(&buf[..6], b"Hello\0");
    }

    #[test]
    fn get_window_text_a_null_buffer_returns_zero() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state("test"));
        let len = unsafe { get_window_text_a_on(&run, hwnd, std::ptr::null_mut(), 16) };
        assert_eq!(len, 0);
    }

    #[test]
    fn get_window_text_a_zero_max_count_returns_zero() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state("test"));
        let mut buf = [0u8; 16];
        let len = unsafe { get_window_text_a_on(&run, hwnd, buf.as_mut_ptr(), 0) };
        assert_eq!(len, 0);
    }

    #[test]
    fn get_window_text_a_negative_max_count_returns_zero() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state("test"));
        let mut buf = [0u8; 16];
        let len = unsafe { get_window_text_a_on(&run, hwnd, buf.as_mut_ptr(), -1) };
        assert_eq!(len, 0);
    }

    #[test]
    fn get_window_text_a_invalid_hwnd_returns_zero() {
        let run = WindowManager::new();
        let mut buf = [0u8; 16];
        let len = unsafe { get_window_text_a_on(&run, HWND::NULL, buf.as_mut_ptr(), 16) };
        assert_eq!(len, 0);
    }

    #[test]
    fn get_window_text_w_copies_wide_title() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state("Hi"));
        let mut buf = [0u16; 16];
        let len = unsafe { get_window_text_w_on(&run, hwnd, buf.as_mut_ptr(), 16) };
        assert_eq!(len, 2);
        assert_eq!(buf[0], b'H' as u16);
        assert_eq!(buf[1], b'i' as u16);
        assert_eq!(buf[2], 0);
    }

    #[test]
    fn get_window_text_w_truncates_to_buffer() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state("ABCDEFGHIJ"));
        let mut buf = [0u16; 4];
        let len = unsafe { get_window_text_w_on(&run, hwnd, buf.as_mut_ptr(), 4) };
        assert_eq!(len, 3);
        assert_eq!(buf[0], b'A' as u16);
        assert_eq!(buf[1], b'B' as u16);
        assert_eq!(buf[2], b'C' as u16);
        assert_eq!(buf[3], 0);
    }

    #[test]
    fn get_window_text_w_null_buffer_returns_zero() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state("test"));
        let len = unsafe { get_window_text_w_on(&run, hwnd, std::ptr::null_mut(), 16) };
        assert_eq!(len, 0);
    }

    #[test]
    fn get_window_text_w_zero_max_count_returns_zero() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state("test"));
        let mut buf = [0u16; 16];
        let len = unsafe { get_window_text_w_on(&run, hwnd, buf.as_mut_ptr(), 0) };
        assert_eq!(len, 0);
    }

    #[test]
    fn get_window_text_w_invalid_hwnd_returns_zero() {
        let run = WindowManager::new();
        let mut buf = [0u16; 16];
        let len = unsafe { get_window_text_w_on(&run, HWND::NULL, buf.as_mut_ptr(), 16) };
        assert_eq!(len, 0);
    }

    #[test]
    fn get_window_text_length_valid_window() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state("Hello"));
        assert_eq!(get_window_text_length_on(&run, hwnd), 5);
    }

    #[test]
    fn get_window_text_length_empty_title() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state(""));
        assert_eq!(get_window_text_length_on(&run, hwnd), 0);
    }

    #[test]
    fn get_window_text_length_invalid_hwnd_returns_zero() {
        let run = WindowManager::new();
        assert_eq!(get_window_text_length_on(&run, HWND::NULL), 0);
    }

    #[test]
    fn set_window_text_updates_length() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state(""));
        assert_eq!(get_window_text_length_on(&run, hwnd), 0);
        set_window_text_on(&run, hwnd, "updated".to_owned());
        assert_eq!(get_window_text_length_on(&run, hwnd), 7);
    }

    #[test]
    fn get_window_text_a_and_w_match() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state("Hello"));
        let mut a_buf = [0u8; 16];
        let mut w_buf = [0u16; 16];
        let a_len = unsafe { get_window_text_a_on(&run, hwnd, a_buf.as_mut_ptr(), 16) };
        let w_len = unsafe { get_window_text_w_on(&run, hwnd, w_buf.as_mut_ptr(), 16) };
        assert_eq!(a_len as u32, w_len as u32);
        assert_eq!(a_len, 5);
        for i in 0..a_len as usize {
            assert_eq!(a_buf[i] as u16, w_buf[i]);
        }
    }

    #[test]
    fn two_bundles_answer_their_own_window_titles() {
        // The story 17 pattern: two managers built directly, no
        // shared-static guard; a title one bundle gives its window
        // answers the other bundle as no window at all.
        let first = WindowManager::new();
        let second = WindowManager::new();
        let hwnd = first.create_window(test_window_state("first"));
        assert_eq!(get_window_text_length_on(&second, hwnd), 0);
        assert_eq!(get_window_text_length_on(&first, hwnd), 5);
    }
}
