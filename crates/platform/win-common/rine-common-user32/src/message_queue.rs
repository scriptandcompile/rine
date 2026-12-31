//! Message queue — shared logic for Get/PeekMessage, Dispatch/Post/SendMessage, etc.

use std::sync::OnceLock;
use std::time::Duration;

use rine_types::errors::BOOL;
use rine_types::windows::*;

use crate::backend::pump_backend_messages;
use crate::class_registration::is_internal_default_wnd_proc;
use crate::queue_core::THREAD_MESSAGE_QUEUE;

pub fn user32_debug_enabled() -> bool {
    // Owner: the user32 debug-log switch, read once from the host's env.
    // Stays process-wide: a log toggle chosen outside the run, not run
    // state, addressing no handle space.
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("RINE_USER32_DEBUG")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes"))
            .unwrap_or(false)
    })
}

fn debug_log(msg: impl AsRef<str>) {
    if user32_debug_enabled() {
        eprintln!("[user32/msg] {}", msg.as_ref());
    }
}

// Backend events are still surfaced via explicit pump calls, so GetMessage
// uses a bounded sleep to keep idle CPU low while maintaining responsive
// close/input delivery.
const BACKEND_POLL_INTERVAL: Duration = Duration::from_millis(16);

/// Block until a non-WM_QUIT message is available then get it from the calling thread's message queue.
///
/// # Arguments
/// * `msg` - Pointer to a `Msg` structure that receives message information from the thread's message queue.
/// * `hwnd` - Handle to the window whose messages are to be retrieved.
///   If this parameter is `0`, `GetMessage` retrieves messages for any window that belongs to the calling thread,
///   and any messages on the current thread's message queue whose hwnd value is `0`.
///
/// # Safety
/// * The caller must ensure that `msg` is a valid pointer to a `Msg` structure.
/// * The caller must ensure that the thread has a message queue (for example, by calling `GetMessage` or
///   `PeekMessage` at least once before).
/// * The caller must ensure that the message loop is properly implemented to handle messages and avoid
///   deadlocks or unresponsive behavior.
///
/// # Returns
/// * `1` if a message other than `WM_QUIT` is retrieved and placed in the `Msg` structure pointed to by `msg`.
/// * `0` if the message is `WM_QUIT` and is placed in the `Msg` structure pointed to by `msg`.
/// * `-1` if there is an error (for example, if `msg` is an invalid pointer).
///
/// # Notes
/// Missing implementation features:
/// - This is a blocking call, but it does not fully mirror Win32 wake/scheduling behavior.
/// - `hwnd`, `msg_filter_min`, and `msg_filter_max` filtering is not implemented.
/// - No Win32-accurate error reporting (`GetLastError`) is provided for invalid
///   pointer and queue-state failures.
pub unsafe fn get_message(
    msg: *mut Msg,
    _hwnd: HWND,
    _msg_filter_min: u32,
    _msg_filter_max: u32,
) -> i32 {
    if msg.is_null() {
        return -1;
    }

    loop {
        // Keep pumping host window events while waiting so close-box clicks
        // are converted into WM_CLOSE/WM_DESTROY messages.
        pump_backend_messages();

        let has_message = THREAD_MESSAGE_QUEUE.with(|queue| queue.peek_message(&mut *msg, true));
        if has_message {
            if (*msg).message == window_message::WM_QUIT {
                debug_log("GetMessage -> WM_QUIT");
                return 0;
            }

            debug_log(format!(
                "GetMessage -> hwnd={:#x} msg={:#06x}",
                (*msg).hwnd.as_raw(),
                (*msg).message
            ));
            return 1;
        }

        THREAD_MESSAGE_QUEUE.with(|queue| queue.wait_for_wake(BACKEND_POLL_INTERVAL));
    }
}

/// PeekMessage — non-blocking check for pending messages.
///
/// `remove` controls whether the message is consumed (PM_REMOVE = 0x0001).
///
/// # Safety
/// `msg` must be a valid pointer to a `Msg`.
pub unsafe fn peek_message(
    msg: *mut Msg,
    _hwnd: HWND,
    _msg_filter_min: u32,
    _msg_filter_max: u32,
    remove: u32,
) -> i32 {
    if msg.is_null() {
        return 0;
    }

    pump_backend_messages();
    let remove = (remove & 0x0001) != 0;

    THREAD_MESSAGE_QUEUE.with(|queue| {
        if queue.peek_message(&mut *msg, remove) {
            debug_log(format!(
                "PeekMessage(remove={}) -> hwnd={:#x} msg={:#06x}",
                remove,
                (*msg).hwnd.as_raw(),
                (*msg).message
            ));
            1
        } else {
            0
        }
    })
}

/// Translates virtual-key messages into character messages.
///
/// # Arguments
/// * `msg` - Pointer to a `Msg` structure that contains message information retrieved from the thread's
///   message queue by `GetMessage` or `PeekMessage`.
///
/// # Safety
/// The caller must ensure that `msg` is a valid pointer to a `Msg` structure that contains message
/// information retrieved from the thread's message queue by `GetMessage` or `PeekMessage`.
/// The caller must ensure that the message loop is properly implemented to handle messages and avoid
/// deadlocks or unresponsive behavior.
///
/// # Returns
/// `1` if the message is translated and placed in the thread's message queue.
/// `0` if the message is not translated (for example, if it is not a virtual- key message or if the translation fails).
///
/// # Notes
/// This function is typically called in the message loop after retrieving a message with `GetMessage` or
/// `PeekMessage` and before dispatching the message with `DispatchMessage`.
/// Missing implementation features:
/// - No virtual-key to character translation is performed.
/// - No dead-key/keyboard-layout aware translation is implemented.
/// - No `WM_CHAR`/`WM_SYSCHAR` synthesis is performed.
pub unsafe fn translate_message(_msg: *const Msg) -> i32 {
    1
}

/// DispatchMessage — call the window procedure for the message's target HWND.
///
/// `call_wnd_proc` receives `(proc_fn, hwnd, msg, w_param, l_param)` and
/// must invoke the function pointer using the correct calling convention.
///
/// # Safety
/// `msg` must be a valid pointer to a `Msg`.
pub unsafe fn dispatch_message(
    msg: *const Msg,
    call_wnd_proc: impl Fn(usize, HWND, u32, usize, isize) -> isize,
) -> isize {
    if msg.is_null() {
        return 0;
    }

    let msg = &*msg;
    debug_log(format!(
        "DispatchMessage hwnd={:#x} msg={:#06x}",
        msg.hwnd.as_raw(),
        msg.message
    ));

    if let Some(state) = window_manager().get_window(msg.hwnd) {
        let result = if is_internal_default_wnd_proc(state.wnd_proc) {
            def_window_proc(msg.hwnd, msg.message, msg.w_param, msg.l_param)
        } else {
            call_wnd_proc(
                state.wnd_proc,
                msg.hwnd,
                msg.message,
                msg.w_param,
                msg.l_param,
            )
        };
        debug_log(format!(
            "DispatchMessage result msg={:#06x} -> {}",
            msg.message, result
        ));
        result
    } else {
        debug_log("DispatchMessage skipped: hwnd not found");
        0
    }
}

/// PostQuitMessage — post WM_QUIT to the thread message queue.
pub fn post_quit_message(exit_code: i32) {
    THREAD_MESSAGE_QUEUE.with(|queue| {
        queue.post_quit(exit_code);
    });
}

/// PostMessage — post a message to the thread message queue without waiting.
///
/// Returns 1 always.
pub fn post_message(hwnd: HWND, msg: u32, w_param: usize, l_param: isize) -> i32 {
    let message = Msg {
        hwnd,
        message: msg,
        w_param,
        l_param,
        time: 0,
        pt: Point { x: 0, y: 0 },
    };

    THREAD_MESSAGE_QUEUE.with(|queue| {
        queue.post_message(message);
    });

    1
}

/// SendMessage — call the window procedure synchronously and return its result.
///
/// `call_wnd_proc` receives `(proc_fn, hwnd, msg, w_param, l_param)` and
/// must invoke the function pointer using the correct calling convention.
///
/// # Safety
/// None — all parameters are by value.
pub unsafe fn send_message(
    hwnd: HWND,
    msg: u32,
    w_param: usize,
    l_param: isize,
    call_wnd_proc: impl Fn(usize, HWND, u32, usize, isize) -> isize,
) -> isize {
    if let Some(state) = window_manager().get_window(hwnd) {
        if is_internal_default_wnd_proc(state.wnd_proc) {
            def_window_proc(hwnd, msg, w_param, l_param)
        } else {
            call_wnd_proc(state.wnd_proc, hwnd, msg, w_param, l_param)
        }
    } else {
        0
    }
}

/// DefWindowProc — default window procedure.
///
/// # Notes
/// Missing implementation features:
/// - Only a minimal subset of default behavior is implemented.
/// - No non-client, keyboard, mouse, or system-command default handling yet.
/// - The window text trio decodes the single-byte buffer the `A` entry
///   points hand over; the UTF-16 buffers the `W` entry points hand over
///   are not decoded yet.
pub fn def_window_proc(hwnd: HWND, msg: u32, w_param: usize, l_param: isize) -> isize {
    if let Some(result) =
        crate::controls::dispatch_default_control_proc(hwnd, msg, w_param, l_param)
    {
        return result;
    }

    match msg {
        // Default proc reports background erased when app does not handle it.
        window_message::WM_ERASEBKGND => 1,
        // The default proc consumes the paint message. The update region
        // the window carries is tracked in the device-context module: the
        // `BeginPaint`/`EndPaint` pair reads and retires what the
        // invalidate path records.
        window_message::WM_PAINT => 0,
        // The window text row the default proc stores: `WM_SETTEXT` hands
        // over a single-byte string behind the window, and the row answers
        // `WM_GETTEXT` and `WM_GETTEXTLENGTH`. The row is the window's
        // title, so `GetWindowText` and the frame's caption answer it too.
        window_message::WM_SETTEXT => {
            // SAFETY: the message route handed this guest pointer over as a
            // message argument, so it is read in the run's own address
            // space — the exception to "the bitness crates read guest
            // pointers" that message arguments force.
            let text = unsafe { crate::window_text::ansi_message_argument(l_param) };
            if crate::window_text::set_window_text_on(window_manager(), hwnd, text).is_true() {
                1
            } else {
                0
            }
        }
        window_message::WM_GETTEXT => {
            // The read side of the row: the caller's buffer and its size
            // answer through the `GetWindowTextA` seam, null terminator
            // included, exactly as `GetWindowText` does.
            unsafe {
                crate::window_text::get_window_text_a_on(
                    window_manager(),
                    hwnd,
                    l_param as *mut u8,
                    w_param as i32,
                ) as isize
            }
        }
        window_message::WM_GETTEXTLENGTH => {
            crate::window_text::get_window_text_length_on(window_manager(), hwnd) as isize
        }
        _ => 0,
    }
}

/// Determines whether the specified message is intended for the dialog box and, if it is, processes the message.
///
/// # Arguments
/// * `hdlg` - Handle to the dialog box that is the target of the message.
/// * `msg` - Pointer to a `Msg` structure that contains message information retrieved from the thread's message
///   queue by `GetMessage` or `PeekMessage`.
///
/// # Safety
/// The caller must ensure that `hdlg` is a valid handle to a dialog box and that `msg` is a valid pointer to a
/// `Msg` structure that contains message information retrieved from the thread's message queue by `GetMessage` or `PeekMessage`.
///
/// # Returns
/// `BOOL::TRUE` if the message is intended for the dialog box and has been processed by this function.
/// `BOOL::FALSE` if the message is not intended for the dialog box and has not been processed by this function.
///
/// # Notes
/// Currently this function does not perform any actual dialog message processing and simply returns `BOOL::FALSE` for all messages.
pub unsafe fn is_dialog_message(hdlg: HWND, msg: *const Msg) -> BOOL {
    debug_log(format!(
        "IsDialogMessage hdlg={:#x} msg={:#06x}",
        hdlg.as_raw(),
        if msg.is_null() { 0 } else { (*msg).message }
    ));
    BOOL::FALSE
}

#[cfg(test)]
mod tests {
    use super::*;

    // The moved-family lane (story 17 of the per-session spec): the
    // thread message queue is already thread-local, so each test thread
    // answers its own queue and the lane needs no shared-static guard.

    fn empty_msg() -> Msg {
        Msg {
            hwnd: HWND::NULL,
            message: 0,
            w_param: 0,
            l_param: 0,
            time: 0,
            pt: Point::default(),
        }
    }

    #[test]
    fn post_message_returns_one() {
        let rc = post_message(HWND::from_raw(0x1000), 0x1234, 11, 22);
        assert_eq!(rc, 1);
    }

    #[test]
    fn peek_message_pm_noremove_then_remove() {
        let hwnd = HWND::from_raw(0x2000);
        let message = 0x4321;
        let w_param = 0xAA;
        let l_param = 0xBB;
        post_message(hwnd, message, w_param, l_param);

        let mut msg = empty_msg();
        let found = unsafe { peek_message(&mut msg, HWND::NULL, 0, 0, 0) };
        assert_eq!(found, 1);
        assert_eq!(msg.hwnd, hwnd);
        assert_eq!(msg.message, message);
        assert_eq!(msg.w_param, w_param);
        assert_eq!(msg.l_param, l_param);

        let mut removed = empty_msg();
        let found_removed = unsafe { peek_message(&mut removed, HWND::NULL, 0, 0, 1) };
        assert_eq!(found_removed, 1);
        assert_eq!(removed.hwnd, hwnd);
        assert_eq!(removed.message, message);
        assert_eq!(removed.w_param, w_param);
        assert_eq!(removed.l_param, l_param);

        let mut empty = empty_msg();
        let empty_found = unsafe { peek_message(&mut empty, HWND::NULL, 0, 0, 0) };
        assert_eq!(empty_found, 0);
    }

    #[test]
    fn get_message_returns_one_for_non_quit_message() {
        let hwnd = HWND::from_raw(0x3000);
        let message = 0x9876;
        let w_param = 3;
        let l_param = 9;
        post_message(hwnd, message, w_param, l_param);

        let mut msg = empty_msg();
        let rc = unsafe { get_message(&mut msg, HWND::NULL, 0, 0) };
        assert_eq!(rc, 1);
        assert_eq!(msg.hwnd, hwnd);
        assert_eq!(msg.message, message);
        assert_eq!(msg.w_param, w_param);
        assert_eq!(msg.l_param, l_param);

        let mut empty = empty_msg();
        let found = unsafe { peek_message(&mut empty, HWND::NULL, 0, 0, 0) };
        assert_eq!(found, 0);
    }

    #[test]
    fn get_message_null_ptr_returns_minus_one() {
        let rc = unsafe { get_message(std::ptr::null_mut(), HWND::NULL, 0, 0) };
        assert_eq!(rc, -1);
    }

    #[test]
    fn peek_message_null_ptr_returns_zero() {
        let rc = unsafe { peek_message(std::ptr::null_mut(), HWND::NULL, 0, 0, 0) };
        assert_eq!(rc, 0);
    }

    #[test]
    fn post_quit_message_causes_get_message_to_return_zero_and_wm_quit() {
        std::thread::spawn(|| {
            post_quit_message(42);

            let mut msg = empty_msg();
            let rc = unsafe { get_message(&mut msg, HWND::NULL, 0, 0) };
            assert_eq!(rc, 0);
            assert_eq!(msg.message, window_message::WM_QUIT);
            assert_eq!(msg.w_param, 42);
        })
        .join()
        .unwrap();
    }
}
