//! Window long operations — shared logic for SetWindowLongA/SetWindowLongPtrA.

use rine_types::windows::{HWND, WindowManager, window_long_index, window_manager};

/// SetWindowLongA — change an attribute of the specified window.
///
/// This function sets a 32-bit value at the specified offset into the
/// per-window extra memory or into one of the predefined window-long
/// positions (style, ex_style, wnd_proc, user_data, parent, etc.).
///
/// # Arguments
/// * `hwnd` - Handle to the window.
/// * `n_index` - One of the `GWL_*` / `GWLP_*` / `DWLP_*` constants
///   defined in `window_long_index`.
/// * `dw_new_long` - The replacement value (32-bit).
///
/// # Returns
/// The previous value of the specified window long, or 0 if the HWND is
/// not found. Note that 0 can also be a valid previous value; callers
/// should check `GetLastError()` to distinguish success from failure.
/// Currently we do not set `GetLastError`.
///
/// # Notes
/// Unimplemented index values (accepted but return 0):
/// - `DWLP_MSGRESULT` (0) — not tracked per-window in `WindowState`.
/// - `DWLP_DLGPROC` (4) — not tracked per-window in `WindowState`.
/// - `DWLP_USER` (8) — not tracked per-window in `WindowState`.
/// - `GWLP_HINSTANCE` (-6) — not tracked per-window in `WindowState`.
///
/// Missing implementation features:
/// - No `SetLastError` is called on failure.
/// - No `WM_STYLECHANGING` / `WM_STYLECHANGED` messages are sent when
///   `GWL_STYLE` or `GWL_EXSTYLE` is changed.
/// - No subclassing bookkeeping is performed for `GWLP_WNDPROC`.
pub fn set_window_long_a(hwnd: HWND, n_index: i32, dw_new_long: i32) -> i32 {
    set_window_long_on(window_manager(), hwnd, n_index, dw_new_long)
}

/// `SetWindowLong` against the window manager it was handed: the entry
/// above reads the run's manager from its session state bundle, and this
/// seam lets a moved-family test drive two managers side by side
/// (story 17 of the per-session spec).
pub(crate) fn set_window_long_on(
    manager: &WindowManager,
    hwnd: HWND,
    n_index: i32,
    dw_new_long: i32,
) -> i32 {
    let state = manager.get_window(hwnd);
    let Some(state) = state else {
        return 0;
    };

    match n_index {
        window_long_index::GWL_STYLE => {
            let old = state.style as i32;
            manager.update_window(hwnd, |s| s.style = dw_new_long as u32);

            old
        }
        window_long_index::GWL_EXSTYLE => {
            let old = state.ex_style as i32;
            manager.update_window(hwnd, |s| s.ex_style = dw_new_long as u32);

            old
        }
        window_long_index::GWLP_WNDPROC => {
            let old = state.wnd_proc as i32;
            manager.update_window(hwnd, |s| s.wnd_proc = dw_new_long as usize);

            old
        }
        window_long_index::GWLP_HWNDPARENT => {
            let old = state.parent.as_raw() as i32;
            manager.update_window(hwnd, |s| s.parent = HWND::from_raw(dw_new_long as usize));

            old
        }
        window_long_index::GWLP_USERDATA => {
            let old = state.user_data as i32;
            manager.update_window(hwnd, |s| s.user_data = dw_new_long as usize);

            old
        }
        window_long_index::GWL_ID => {
            let old = manager.get_control_id(hwnd).unwrap_or(0);
            let _ = manager.set_control_id(hwnd, dw_new_long);
            old
        }
        // Unimplemented indices — stub returns 0 without modifying state.
        window_long_index::GWLP_HINSTANCE
        | window_long_index::DWLP_MSGRESULT
        | window_long_index::DWLP_DLGPROC
        | window_long_index::DWLP_USER => 0,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rine_types::windows::WindowState;
    use rine_types::windows::window_long_index::*;
    use rine_types::windows::window_style;

    // The moved-family lane (story 17 of the per-session spec): each test
    // drives its own window manager directly, so the lane needs no
    // shared-static guard for the window rows it answers.

    fn test_window_state() -> WindowState {
        WindowState {
            hwnd: HWND::NULL,
            class_name: "test-window-long".to_owned(),
            title: String::new(),
            style: window_style::WS_OVERLAPPEDWINDOW,
            ex_style: 0,
            rect: Default::default(),
            client_rect: Default::default(),
            parent: HWND::NULL,
            visible: true,
            enabled: true,
            wnd_proc: 0x1234_5678,
            user_data: 0xDEAD_BEEF,
            menu: None,
            system_menu: None,
        }
    }

    #[test]
    fn set_gwl_style() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state());
        let prev = set_window_long_on(&run, hwnd, GWL_STYLE, window_style::WS_POPUP as i32);
        assert_eq!(prev, window_style::WS_OVERLAPPEDWINDOW as i32);
        let state = run.get_window(hwnd).unwrap();
        assert_eq!(state.style, window_style::WS_POPUP);
    }

    #[test]
    fn set_gwl_ex_style() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state());
        let prev = set_window_long_on(&run, hwnd, GWL_EXSTYLE, 0x123);
        assert_eq!(prev, 0);
        let state = run.get_window(hwnd).unwrap();
        assert_eq!(state.ex_style, 0x123);
    }

    #[test]
    fn set_gwlp_wndproc() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state());
        let prev = set_window_long_on(&run, hwnd, GWLP_WNDPROC, 0x42);
        assert_eq!(prev, 0x1234_5678i32);
        let state = run.get_window(hwnd).unwrap();
        assert_eq!(state.wnd_proc, 0x42);
    }

    #[test]
    fn set_gwlp_userdata() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state());
        let prev = set_window_long_on(&run, hwnd, GWLP_USERDATA, 0x42);
        assert_eq!(prev, 0xDEAD_BEEFu32 as i32);
        let state = run.get_window(hwnd).unwrap();
        assert_eq!(state.user_data, 0x42);
    }

    #[test]
    fn set_gwlp_hwndparent() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state());
        let parent = HWND::from_raw(0xCAFE);
        let prev = set_window_long_on(&run, hwnd, GWLP_HWNDPARENT, parent.as_raw() as i32);
        assert_eq!(prev, 0);
        let state = run.get_window(hwnd).unwrap();
        assert_eq!(state.parent, parent);
    }

    #[test]
    fn set_gwl_id_tracks_control_id() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state());
        let prev = set_window_long_on(&run, hwnd, GWL_ID, 999);
        assert_eq!(prev, 0);
        let prev = set_window_long_on(&run, hwnd, GWL_ID, 1000);
        assert_eq!(prev, 999);
    }

    #[test]
    fn set_unimplemented_index_returns_zero() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state());
        let prev = set_window_long_on(&run, hwnd, DWLP_USER, 999);
        assert_eq!(prev, 0);
        let prev = set_window_long_on(&run, hwnd, DWLP_MSGRESULT, 999);
        assert_eq!(prev, 0);
    }

    #[test]
    fn two_bundles_answer_their_own_window_rows() {
        // The story 17 pattern: two managers built directly, no
        // shared-static guard; a window one bundle hands out answers the
        // other bundle as no window at all.
        let first = WindowManager::new();
        let second = WindowManager::new();
        let hwnd = first.create_window(test_window_state());
        assert_eq!(
            set_window_long_on(&second, hwnd, GWL_STYLE, 0x1),
            0,
            "the next bundle never saw the first bundle's window row"
        );
        assert_eq!(
            set_window_long_on(&first, hwnd, GWL_STYLE, 0x1),
            window_style::WS_OVERLAPPEDWINDOW as i32,
        );
    }

    #[test]
    fn set_window_long_invalid_hwnd_returns_zero() {
        let prev = set_window_long_a(HWND::NULL, GWL_STYLE, 0);
        assert_eq!(prev, 0);
    }
}
