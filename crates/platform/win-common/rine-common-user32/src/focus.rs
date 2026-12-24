//! Focus management — GetFocus / SetFocus shared logic.

use rine_types::errors::BOOL;
use rine_types::windows::*;

use crate::queue_core::THREAD_MESSAGE_QUEUE;

/// GetFocus — retrieves the handle of the window with keyboard focus.
///
/// Returns the HWND of the focused window, or HWND::NULL if no window
/// in the calling thread's message queue has focus.
pub fn get_focus() -> HWND {
    window_manager().get_focus()
}

/// SetFocus — sets keyboard focus to the specified window.
///
/// Posts WM_KILLFOCUS to the previously focused window and WM_SETFOCUS
/// to the newly focused window.
///
/// Returns the handle of the window that previously had focus, or
/// HWND::NULL if there was no previously focused window.
pub fn set_focus(hwnd: HWND) -> HWND {
    set_focus_on(window_manager(), hwnd)
}

/// `SetFocus` against the window manager it was handed: the entry above
/// reads the run's manager from its session state bundle, and this seam
/// lets a moved-family test move focus inside its own bundle (story 17
/// of the per-session spec).
pub(crate) fn set_focus_on(manager: &WindowManager, hwnd: HWND) -> HWND {
    let prev = manager.set_focus(hwnd);

    THREAD_MESSAGE_QUEUE.with(|queue| {
        if !prev.is_null() {
            queue.post_message(Msg {
                hwnd: prev,
                message: window_message::WM_KILLFOCUS,
                w_param: hwnd.as_raw(),
                l_param: 0,
                time: 0,
                pt: Point::default(),
            });
        }
        if !hwnd.is_null() {
            queue.post_message(Msg {
                hwnd,
                message: window_message::WM_SETFOCUS,
                w_param: prev.as_raw(),
                l_param: 0,
                time: 0,
                pt: Point::default(),
            });
        }
    });

    prev
}

/// SetForegroundWindow — brings the thread that created the specified window
/// into the foreground and activates the window.
///
/// Posts WM_ACTIVATE (WA_ACTIVE) and WM_SETFOCUS to the newly-foreground
/// window, and WM_ACTIVATE (WA_INACTIVE) and WM_KILLFOCUS to the previously
/// foreground window.
///
/// # Arguments
/// * `hwnd` - A handle to the window that should be brought to the foreground.
///
/// # Safety
/// The caller must ensure that the provided HWND is valid (was returned by a
/// previous `CreateWindow` or `CreateWindowEx` call). Passing an invalid HWND
/// that corresponds to no known window will cause the function to return
/// `BOOL::FALSE`.
///
/// # Returns
/// `BOOL::TRUE` if the window was brought to the foreground, `BOOL::FALSE`
/// if the HWND is NULL or does not refer to a valid window.
pub fn set_foreground_window(hwnd: HWND) -> BOOL {
    set_foreground_window_on(window_manager(), hwnd)
}

/// `SetForegroundWindow` against the window manager it was handed: the
/// entry above reads the run's manager from its session state bundle,
/// and this seam lets a moved-family test foreground its own bundle
/// (story 17 of the per-session spec).
pub(crate) fn set_foreground_window_on(manager: &WindowManager, hwnd: HWND) -> BOOL {
    if hwnd.is_null() || manager.get_window(hwnd).is_none() {
        return BOOL::FALSE;
    }

    let prev = manager.set_foreground(hwnd);

    THREAD_MESSAGE_QUEUE.with(|queue| {
        if !prev.is_null() {
            queue.post_message(Msg {
                hwnd: prev,
                message: window_message::WM_ACTIVATE,
                w_param: window_message::WA_INACTIVE as usize,
                l_param: hwnd.as_raw() as isize,
                time: 0,
                pt: Point::default(),
            });
            queue.post_message(Msg {
                hwnd: prev,
                message: window_message::WM_KILLFOCUS,
                w_param: hwnd.as_raw(),
                l_param: 0,
                time: 0,
                pt: Point::default(),
            });
        }
        if !hwnd.is_null() {
            queue.post_message(Msg {
                hwnd,
                message: window_message::WM_ACTIVATE,
                w_param: window_message::WA_ACTIVE as usize,
                l_param: prev.as_raw() as isize,
                time: 0,
                pt: Point::default(),
            });
            queue.post_message(Msg {
                hwnd,
                message: window_message::WM_SETFOCUS,
                w_param: prev.as_raw(),
                l_param: 0,
                time: 0,
                pt: Point::default(),
            });
        }
    });

    BOOL::TRUE
}

/// GetLastActivePopup — retrieves the handle to the most recent active popup
/// window owned by the specified window.
///
/// # Arguments
/// * `hwnd` - A handle to the owner window.
///
/// # Returns
/// The handle to the most recent active popup window. The return value is the
/// same as `hwnd` if any of the following are true:
/// - The window identified by `hwnd` was not recently active.
/// - The window identified by `hwnd` does not own any popup windows.
/// - The window identified by `hwnd` is itself a popup window.
///
/// # Safety
/// The caller must ensure that the provided HWND is valid (was returned by a
/// previous `CreateWindow` or `CreateWindowEx` call). Passing an invalid HWND
/// will cause the function to return the input `hwnd` unchanged.
///
/// # Notes
/// Partial implementation. Popup activation tracking via `set_focus` /
/// `set_foreground_window` is not yet wired in; therefore this function
/// currently returns `hwnd` (the fallback per spec) whenever the window
/// is a popup or no popup has been explicitly recorded. Full support
/// requires hooking `record_popup_activation` into the focus/foreground
/// paths.
pub fn get_last_active_popup(hwnd: HWND) -> HWND {
    get_last_active_popup_on(window_manager(), hwnd)
}

/// `GetLastActivePopup` against the window manager it was handed: the
/// entry above reads the run's manager from its session state bundle,
/// and this seam lets a moved-family test ask about its own bundle's
/// popups (story 17 of the per-session spec).
pub(crate) fn get_last_active_popup_on(manager: &WindowManager, hwnd: HWND) -> HWND {
    if hwnd.is_null() {
        return HWND::NULL;
    }

    if let Some(state) = manager.get_window(hwnd) {
        if state.style & window_style::WS_POPUP != 0 {
            return hwnd;
        }
    } else {
        return hwnd;
    }

    let popup = manager.get_last_active_popup(hwnd);
    if popup.is_null() {
        return hwnd;
    }

    popup
}

#[cfg(test)]
mod tests {
    use super::*;

    // The moved-family lane (story 17 of the per-session spec): each test
    // drives its own window manager directly, so the lane needs no
    // shared-static guard, and no #[serial] pinning, for the focus rows
    // it answers.

    fn test_window_state() -> WindowState {
        WindowState {
            hwnd: HWND::NULL,
            class_name: "test-focus".to_owned(),
            title: "".to_owned(),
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

    fn drain_message_queue() {
        THREAD_MESSAGE_QUEUE.with(|queue| {
            let mut msg = Msg {
                hwnd: HWND::NULL,
                message: 0,
                w_param: 0,
                l_param: 0,
                time: 0,
                pt: Point::default(),
            };
            while queue.peek_message(&mut msg, true) {}
        });
    }

    fn collect_message_queue() -> Vec<Msg> {
        let mut msgs = Vec::new();
        THREAD_MESSAGE_QUEUE.with(|queue| {
            let mut msg = Msg {
                hwnd: HWND::NULL,
                message: 0,
                w_param: 0,
                l_param: 0,
                time: 0,
                pt: Point::default(),
            };
            while queue.peek_message(&mut msg, true) {
                msgs.push(msg);
                msg = Msg {
                    hwnd: HWND::NULL,
                    message: 0,
                    w_param: 0,
                    l_param: 0,
                    time: 0,
                    pt: Point::default(),
                };
            }
        });
        msgs
    }

    #[test]
    fn get_focus_returns_null_initially() {
        let run = WindowManager::new();
        assert_eq!(run.get_focus(), HWND::NULL);
    }

    #[test]
    fn set_focus_returns_null_when_no_previous_focus() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state());
        assert_eq!(set_focus_on(&run, hwnd), HWND::NULL);
    }

    #[test]
    fn set_focus_and_get_focus_roundtrip() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state());
        set_focus_on(&run, hwnd);
        assert_eq!(run.get_focus(), hwnd);
    }

    #[test]
    fn set_focus_returns_previous_focus() {
        let run = WindowManager::new();
        let a = run.create_window(test_window_state());
        let b = run.create_window(test_window_state());
        set_focus_on(&run, a);
        let prev = set_focus_on(&run, b);
        assert_eq!(prev, a);
    }

    #[test]
    fn set_focus_null_clears_focus() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state());
        set_focus_on(&run, hwnd);
        assert_eq!(run.get_focus(), hwnd);
        let prev = set_focus_on(&run, HWND::NULL);
        assert_eq!(prev, hwnd);
        assert_eq!(run.get_focus(), HWND::NULL);
    }

    #[test]
    fn set_focus_null_when_already_null_returns_null() {
        let run = WindowManager::new();
        assert_eq!(set_focus_on(&run, HWND::NULL), HWND::NULL);
        assert_eq!(run.get_focus(), HWND::NULL);
    }

    #[test]
    fn set_focus_posts_wm_setfocus_to_new_window() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state());
        set_focus_on(&run, hwnd);
        let mut msg = Msg {
            hwnd: HWND::NULL,
            message: 0,
            w_param: 0,
            l_param: 0,
            time: 0,
            pt: Point::default(),
        };
        let found = THREAD_MESSAGE_QUEUE.with(|queue| queue.peek_message(&mut msg, false));
        assert!(found);
        assert_eq!(msg.hwnd, hwnd);
        assert_eq!(msg.message, window_message::WM_SETFOCUS);
    }

    #[test]
    fn set_focus_posts_wm_killfocus_to_previous_window() {
        let run = WindowManager::new();
        let a = run.create_window(test_window_state());
        let b = run.create_window(test_window_state());
        set_focus_on(&run, a);
        set_focus_on(&run, b);
        let msgs = collect_message_queue();
        let killfocus = msgs
            .iter()
            .find(|m| m.message == window_message::WM_KILLFOCUS);
        assert!(killfocus.is_some());
        assert_eq!(killfocus.unwrap().hwnd, a);
    }

    // -----------------------------------------------------------------------
    // set_foreground_window tests
    // -----------------------------------------------------------------------

    #[test]
    fn set_foreground_window_invalid_hwnd_returns_false() {
        let run = WindowManager::new();
        let invalid = HWND::from_raw(0xDEAD);
        assert_eq!(set_foreground_window_on(&run, invalid), BOOL::FALSE);
    }

    #[test]
    fn set_foreground_window_null_returns_false() {
        let run = WindowManager::new();
        assert_eq!(set_foreground_window_on(&run, HWND::NULL), BOOL::FALSE);
    }

    #[test]
    fn set_foreground_window_valid_hwnd_returns_true() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state());
        assert_eq!(set_foreground_window_on(&run, hwnd), BOOL::TRUE);
    }

    #[test]
    fn set_foreground_window_updates_foreground_state() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state());
        assert_eq!(run.get_foreground(), HWND::NULL);
        set_foreground_window_on(&run, hwnd);
        assert_eq!(run.get_foreground(), hwnd);
    }

    #[test]
    fn set_foreground_window_posts_messages_for_new_and_prev() {
        let run = WindowManager::new();
        let a = run.create_window(test_window_state());
        let b = run.create_window(test_window_state());

        // Set a as foreground, drain its activation messages
        set_foreground_window_on(&run, a);
        drain_message_queue();

        // Set b as foreground
        set_foreground_window_on(&run, b);

        // Drain and collect messages
        let msgs = collect_message_queue();

        // Should have posted WA_INACTIVE + WM_KILLFOCUS to previous (a)
        // and WA_ACTIVE + WM_SETFOCUS to new (b) — order is implementation-defined
        let inactive = msgs
            .iter()
            .find(|m| m.hwnd == a && m.message == window_message::WM_ACTIVATE);
        assert!(inactive.is_some());
        assert_eq!(
            inactive.unwrap().w_param,
            window_message::WA_INACTIVE as usize
        );

        let killfocus = msgs
            .iter()
            .find(|m| m.hwnd == a && m.message == window_message::WM_KILLFOCUS);
        assert!(killfocus.is_some());

        let activate = msgs
            .iter()
            .find(|m| m.hwnd == b && m.message == window_message::WM_ACTIVATE);
        assert!(activate.is_some());
        assert_eq!(
            activate.unwrap().w_param,
            window_message::WA_ACTIVE as usize
        );

        let setfocus = msgs
            .iter()
            .find(|m| m.hwnd == b && m.message == window_message::WM_SETFOCUS);
        assert!(setfocus.is_some());
    }

    // -----------------------------------------------------------------------
    // get_last_active_popup tests
    // -----------------------------------------------------------------------

    #[test]
    fn get_last_active_popup_null_returns_null() {
        let run = WindowManager::new();
        assert_eq!(get_last_active_popup_on(&run, HWND::NULL), HWND::NULL);
    }

    #[test]
    fn get_last_active_popup_invalid_returns_self() {
        let run = WindowManager::new();
        let invalid = HWND::from_raw(0xDEAD);
        assert_eq!(get_last_active_popup_on(&run, invalid), invalid);
    }

    #[test]
    fn get_last_active_popup_popup_window_returns_self() {
        let run = WindowManager::new();
        let mut state = test_window_state();
        state.style = window_style::WS_POPUP;
        let hwnd = run.create_window(state);
        assert_eq!(get_last_active_popup_on(&run, hwnd), hwnd);
    }

    #[test]
    fn get_last_active_popup_no_popup_returns_self() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state());
        assert_eq!(get_last_active_popup_on(&run, hwnd), hwnd);
    }

    #[test]
    fn get_last_active_popup_returns_recorded_popup() {
        let run = WindowManager::new();
        let owner = run.create_window(test_window_state());
        let mut popup_state = test_window_state();
        popup_state.parent = owner;
        let popup = run.create_window(popup_state);
        run.record_popup_activation(popup);
        assert_eq!(get_last_active_popup_on(&run, owner), popup);
    }

    #[test]
    fn get_last_active_popup_returns_most_recent_popup() {
        let run = WindowManager::new();
        let owner = run.create_window(test_window_state());
        let mut state_a = test_window_state();
        state_a.parent = owner;
        let popup_a = run.create_window(state_a);
        let mut state_b = test_window_state();
        state_b.parent = owner;
        let popup_b = run.create_window(state_b);
        run.record_popup_activation(popup_a);
        run.record_popup_activation(popup_b);
        assert_eq!(get_last_active_popup_on(&run, owner), popup_b);
    }

    #[test]
    fn get_last_active_popup_owner_without_popup_records_not_affected() {
        let run = WindowManager::new();
        let owner = run.create_window(test_window_state());
        let popup_state = test_window_state();
        // Not setting parent — this popup is not owned by `owner`
        let _popup = run.create_window(popup_state);
        assert_eq!(get_last_active_popup_on(&run, owner), owner);
    }

    #[test]
    fn set_foreground_window_sets_foreground_and_posts_to_one_window() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state());
        assert_eq!(set_foreground_window_on(&run, hwnd), BOOL::TRUE);
        assert_eq!(run.get_foreground(), hwnd);

        // Drain and collect messages — should include activation for hwnd
        let msgs = collect_message_queue();
        let has_activate = msgs
            .iter()
            .any(|m| m.hwnd == hwnd && m.message == window_message::WM_ACTIVATE);
        let has_setfocus = msgs
            .iter()
            .any(|m| m.hwnd == hwnd && m.message == window_message::WM_SETFOCUS);

        assert!(
            has_activate,
            "expected WM_ACTIVATE for the new foreground window"
        );
        assert!(
            has_setfocus,
            "expected WM_SETFOCUS for the new foreground window"
        );
    }
}
