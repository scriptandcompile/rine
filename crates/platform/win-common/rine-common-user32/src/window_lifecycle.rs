//! Window lifecycle — shared logic for CreateWindowEx, DestroyWindow, ShowWindow, UpdateWindow.

use rine_types::errors::BOOL;
use rine_types::windows::*;
use text::json_escape;

use crate::backend::{
    create_native_window, destroy_native_window, request_native_redraw, set_native_visibility,
    set_native_window_rect,
};
use crate::class_registration::{ensure_builtin_classes_registered, is_internal_default_wnd_proc};
use crate::queue_core::THREAD_MESSAGE_QUEUE;

fn top_level_host_hwnd(manager: &WindowManager, hwnd: HWND) -> Option<HWND> {
    let mut current = hwnd;

    loop {
        let state = manager.get_window(current)?;
        if (state.style & window_style::WS_CHILD) == 0 || state.parent.is_null() {
            return Some(current);
        }

        current = state.parent;
    }
}

fn request_top_level_redraw(manager: &WindowManager, hwnd: HWND) {
    if let Some(top_level) = top_level_host_hwnd(manager, hwnd) {
        request_native_redraw(top_level);
    }
}

/// Create a new window from pre-parsed Rust string arguments.
///
/// Returns the raw HWND on success, 0 if the class name is unregistered.
pub fn create_window(
    ex_style: u32,
    class_name: String,
    title: String,
    style: u32,
    rect: Rect,
    parent: HWND,
) -> HWND {
    ensure_builtin_classes_registered();

    let escaped_class_name = json_escape(&class_name);
    let escaped_title = json_escape(&title);

    let class = match window_class_registry().get(&class_name) {
        Some(c) => c,
        None => return HWND::NULL,
    };

    let state = WindowState {
        hwnd: HWND::NULL,
        class_name: class_name.clone(),
        title: title.clone(),
        style,
        ex_style,
        rect,
        client_rect: Rect {
            left: 0,
            top: 0,
            right: rect.right - rect.left,
            bottom: rect.bottom - rect.top,
        },
        parent,
        visible: (style & window_style::WS_VISIBLE) != 0,
        enabled: (style & window_style::WS_DISABLED) == 0,
        wnd_proc: class.wnd_proc,
        user_data: 0,
        menu: None,
        system_menu: None,
    };

    let hwnd = window_manager().create_window(state);

    if let Some(state) = window_manager().get_window(hwnd)
        && (state.style & window_style::WS_CHILD) == 0
    {
        create_native_window(hwnd, &state);
    }

    let detail = format!(
        r#"{{"hwnd":{},"title":"{}","class_name":"{}","parent":{}}}"#,
        hwnd.as_raw(),
        escaped_title,
        escaped_class_name,
        parent.as_raw(),
    );
    rine_types::dev_notify!(on_handle_created(hwnd.as_raw() as i64, "Window", &detail));

    // WM_CREATE and its WM_MOVE/WM_SIZE pair are dispatched by the
    // architecture-specific CreateWindowEx* wrappers, so they can provide a
    // correctly laid out CREATESTRUCT* in lParam.

    hwnd
}

/// Dispatch the position pair Win32 sends while a window is created: the
/// `WM_MOVE` and `WM_SIZE` pair that reaches the window procedure after
/// `WM_CREATE`, before `CreateWindowEx` returns.
///
/// The architecture-specific `CreateWindowEx*` wrappers dispatch `WM_CREATE`
/// themselves (so they can provide a correctly laid out `CREATESTRUCT*` in
/// `lParam`) and then call this to finish the creation pair.
///
/// # Safety
/// The caller must pass a valid window handle that belongs to this runtime
/// and provide a callback that can safely invoke the target window procedure.
pub unsafe fn dispatch_window_created_pair(
    hwnd: HWND,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    call_wnd_proc: &impl Fn(usize, HWND, u32, usize, isize) -> isize,
) {
    let l_param_move = ((y as i16 as u16 as usize) << 16) | (x as i16 as u16 as usize);
    let _ = crate::message_queue::send_message(
        hwnd,
        window_message::WM_MOVE,
        0,
        l_param_move as isize,
        call_wnd_proc,
    );

    let l_param_size = ((height as u16 as usize) << 16) | (width as u16 as usize);
    let _ = crate::message_queue::send_message(
        hwnd,
        window_message::WM_SIZE,
        0,
        l_param_size as isize,
        call_wnd_proc,
    );
}

/// Resolve the position and size a `CreateWindowEx` was called into a rect.
///
/// Win32 treats `CW_USEDEFAULT` (0x80000000 as i32) in a top-level window's
/// position/size as "the system chooses": rine places the window at the
/// origin with a 500x250 client until the window manager's default
/// placement reaches the guest rect. The sentinel has no defined meaning
/// for a child window, so the entry answers its coordinates unchanged; a
/// child asking for `CW_USEDEFAULT` gets the sentinel as a plain value,
/// which is what the real window procedure hands it too.
pub fn resolve_window_rect(style: u32, x: i32, y: i32, width: i32, height: i32) -> Rect {
    const CW_USEDEFAULT: i32 = i32::MIN; // 0x8000_0000, the "system chooses" sentinel
    let child = (style & window_style::WS_CHILD) != 0;
    let (left, top) = if child {
        (x, y)
    } else {
        (
            if x == CW_USEDEFAULT { 0 } else { x },
            if y == CW_USEDEFAULT { 0 } else { y },
        )
    };
    let (width, height) = if child {
        (width, height)
    } else {
        // Win16 compatibility: a top-level create with CW_USEDEFAULT *or
        // zero* for nWidth/nHeight asks for the system's default size; the
        // Windows 95 notepad creates with a CW width and a zero height.
        let width = if width == CW_USEDEFAULT || width == 0 {
            500
        } else {
            width
        };
        let height = if height == CW_USEDEFAULT || height == 0 {
            250
        } else {
            height
        };
        (width, height)
    };
    Rect {
        left,
        top,
        right: left.saturating_add(width),
        bottom: top.saturating_add(height),
    }
}

/// Record a dialog/control ID for a previously created child window.
///
/// This mirrors Win32 behavior where the `hMenu` argument to `CreateWindowEx`
/// is interpreted as a child identifier when `WS_CHILD` is set.
pub fn set_window_control_id(hwnd: HWND, control_id: i32) -> BOOL {
    if window_manager().set_control_id(hwnd, control_id) {
        BOOL::TRUE
    } else {
        BOOL::FALSE
    }
}

/// Destroy a window.
///
/// Calls the window procedure with WM_DESTROY (using the provided callback
/// to respect the caller's ABI), tears down the native window, and removes
/// the window from the manager.
///
/// `call_wnd_proc` receives `(proc_fn, hwnd, msg, w_param, l_param)`.
///
/// # Safety
/// The caller must pass a valid window handle that belongs to this runtime and
/// provide a callback that can safely invoke the target window procedure.
///
/// Returns 1 on success, 0 if the HWND was not found.
pub unsafe fn destroy_window(
    hwnd: HWND,
    call_wnd_proc: impl Fn(usize, HWND, u32, usize, isize) -> isize,
) -> BOOL {
    unsafe { destroy_window_on(window_manager(), hwnd, call_wnd_proc) }
}

/// `DestroyWindow` against the window manager it was handed: the entry
/// above reads the run's manager from its session state bundle, and this
/// seam lets a moved-family test tear down its own bundle's window
/// (story 17 of the per-session spec).
///
/// # Safety
/// Same as `destroy_window`.
pub(crate) unsafe fn destroy_window_on(
    manager: &WindowManager,
    hwnd: HWND,
    call_wnd_proc: impl Fn(usize, HWND, u32, usize, isize) -> isize,
) -> BOOL {
    let Some(state) = manager.get_window(hwnd) else {
        return BOOL::FALSE;
    };

    // Deliver WM_DESTROY synchronously while the window state is still valid.
    // Apps commonly call PostQuitMessage from this handler.
    let _ = if is_internal_default_wnd_proc(state.wnd_proc) {
        crate::message_queue::def_window_proc(hwnd, window_message::WM_DESTROY, 0, 0)
    } else {
        call_wnd_proc(state.wnd_proc, hwnd, window_message::WM_DESTROY, 0, 0)
    };

    destroy_native_window(hwnd);

    if manager.destroy_window(hwnd) {
        // The window's device contexts and surface belong to the window: they
        // go with it, so a recycled HWND never inherits their records.
        rine_common_gdi32::release_window_device_contexts(hwnd.as_raw());
        crate::device_context::discard_paint_sessions(hwnd);
        crate::device_context::discard_update_regions(hwnd);
        rine_types::dev_notify!(on_handle_closed(hwnd.as_raw() as i64));
        BOOL::TRUE
    } else {
        BOOL::FALSE
    }
}

/// Show or hide a window according to `cmd_show` (SW_* constants).
///
/// Returns `BOOL::TRUE` if the window was previously visible, `BOOL::FALSE` otherwise.
pub fn show_window(hwnd: HWND, cmd_show: i32) -> BOOL {
    show_window_on(window_manager(), hwnd, cmd_show)
}

/// `ShowWindow` against the window manager it was handed: the entry above
/// reads the run's manager from its session state bundle, and this seam
/// lets a moved-family test show its own bundle's window (story 17 of
/// the per-session spec).
pub(crate) fn show_window_on(manager: &WindowManager, hwnd: HWND, cmd_show: i32) -> BOOL {
    if crate::message_queue::user32_debug_enabled() {
        eprintln!(
            "[user32/win] ShowWindow hwnd={:#x} cmd_show={} ",
            hwnd.as_raw(),
            cmd_show
        );
    }

    let was_visible = manager
        .get_window(hwnd)
        .map(|state| state.visible)
        .unwrap_or(false);

    manager.update_window(hwnd, |state| match cmd_show {
        show_window::SW_HIDE => state.visible = false,
        show_window::SW_SHOWNORMAL | show_window::SW_SHOW | show_window::SW_SHOWDEFAULT => {
            state.visible = true;
            state.style &= !(window_style::WS_MINIMIZE | window_style::WS_MAXIMIZE);
        }
        show_window::SW_SHOWMINIMIZED => {
            state.visible = true;
            state.style |= window_style::WS_MINIMIZE;
            state.style &= !window_style::WS_MAXIMIZE;
        }
        show_window::SW_SHOWMAXIMIZED => {
            state.visible = true;
            state.style |= window_style::WS_MAXIMIZE;
            state.style &= !window_style::WS_MINIMIZE;
        }
        show_window::SW_RESTORE => {
            state.visible = true;
            state.style &= !(window_style::WS_MINIMIZE | window_style::WS_MAXIMIZE);
        }
        _ => {}
    });

    if let Some(state) = manager.get_window(hwnd) {
        if (state.style & window_style::WS_CHILD) == 0 {
            set_native_visibility(hwnd, state.visible);
        }
        request_top_level_redraw(manager, hwnd);
    }

    THREAD_MESSAGE_QUEUE.with(|queue| {
        queue.post_message(Msg {
            hwnd,
            message: window_message::WM_SHOWWINDOW,
            w_param: usize::from(!was_visible),
            l_param: cmd_show as isize,
            time: 0,
            pt: Point::default(),
        });
    });

    if was_visible { BOOL::TRUE } else { BOOL::FALSE }
}

/// Determine whether a window is minimized (iconic).
///
/// Returns `BOOL::TRUE` if the window has the `WS_MINIMIZE` style, `BOOL::FALSE` otherwise.
pub fn is_iconic(hwnd: HWND) -> BOOL {
    is_iconic_on(window_manager(), hwnd)
}

/// `IsIconic` against the window manager it was handed: the entry above
/// reads the run's manager from its session state bundle, and this seam
/// lets a moved-family test query its own bundle's window (story 17 of
/// the per-session spec).
pub(crate) fn is_iconic_on(manager: &WindowManager, hwnd: HWND) -> BOOL {
    match manager.get_window(hwnd) {
        Some(state) if state.style & window_style::WS_MINIMIZE != 0 => BOOL::TRUE,
        _ => BOOL::FALSE,
    }
}

/// Request a WM_PAINT for the given window.
///
/// # Arguments
/// * `hwnd`: Handle of the window to update.
///
/// # Safety
/// The caller must pass a valid window handle that belongs to this runtime.
/// The caller is responsible for ensuring that the window is not used after it has been destroyed,
/// as this would lead to undefined behavior.
/// The caller must also ensure that any necessary synchronization is performed if the window is
/// accessed from multiple threads.
///
/// # Returns
/// `BOOL::TRUE` always (UpdateWindow is a notification, not a query).
pub fn update_window(hwnd: HWND) -> BOOL {
    if crate::message_queue::user32_debug_enabled() {
        eprintln!("[user32/win] UpdateWindow hwnd={:#x}", hwnd.as_raw());
    }

    request_top_level_redraw(window_manager(), hwnd);

    THREAD_MESSAGE_QUEUE.with(|queue| {
        queue.post_message(Msg {
            hwnd,
            message: window_message::WM_ERASEBKGND,
            w_param: 0,
            l_param: 0,
            time: 0,
            pt: Point::default(),
        });

        queue.post_message(Msg {
            hwnd,
            message: window_message::WM_PAINT,
            w_param: 0,
            l_param: 0,
            time: 0,
            pt: Point::default(),
        });
    });

    BOOL::TRUE
}

/// Mark the window's client area as needing a redraw.
///
/// `rect` and `erase` are accepted for API compatibility; the current
/// implementation always invalidates the entire window and posts `WM_PAINT`.
/// Returns `BOOL::TRUE` on success, `BOOL::FALSE` if the HWND is not found.
pub fn invalidate_rect(hwnd: HWND, _rect: Option<&Rect>, erase: BOOL) -> BOOL {
    invalidate_rect_on(window_manager(), hwnd, _rect, erase)
}

/// `InvalidateRect` against the window manager it was handed: the entry
/// above reads the run's manager from its session state bundle, and this
/// seam lets a moved-family test repaint its own bundle's window
/// (story 17 of the per-session spec).
pub(crate) fn invalidate_rect_on(
    manager: &WindowManager,
    hwnd: HWND,
    _rect: Option<&Rect>,
    erase: BOOL,
) -> BOOL {
    let Some(state) = manager.get_window(hwnd) else {
        return BOOL::FALSE;
    };
    // The invalidation path answers whole-window today, and the recorded
    // region is what the next `BeginPaint` of the window reports as
    // `rc_paint`, with the erase flag riding the request.
    crate::device_context::record_update_region(hwnd, state.client_rect, erase == BOOL::TRUE);

    request_top_level_redraw(manager, hwnd);

    THREAD_MESSAGE_QUEUE.with(|queue| {
        if erase == BOOL::TRUE {
            queue.post_message(Msg {
                hwnd,
                message: window_message::WM_ERASEBKGND,
                w_param: 0,
                l_param: 0,
                time: 0,
                pt: Point::default(),
            });
        }

        queue.post_message(Msg {
            hwnd,
            message: window_message::WM_PAINT,
            w_param: 0,
            l_param: 0,
            time: 0,
            pt: Point::default(),
        });
    });

    BOOL::TRUE
}

/// Enable or disable mouse and keyboard input to the specified window.
///
/// Returns `BOOL::TRUE` if the window was previously enabled, `BOOL::FALSE` otherwise.
/// Posts a `WM_ENABLE` message to the window.
pub fn enable_window(hwnd: HWND, enable: BOOL) -> BOOL {
    let was_enabled = window_manager()
        .get_window(hwnd)
        .map(|state| state.enabled)
        .unwrap_or(false);

    window_manager().update_window(hwnd, |state| {
        state.enabled = enable.is_true();
    });

    THREAD_MESSAGE_QUEUE.with(|queue| {
        queue.post_message(Msg {
            hwnd,
            message: window_message::WM_ENABLE,
            w_param: usize::from(enable.is_true()),
            l_param: 0,
            time: 0,
            pt: Point::default(),
        });
    });

    if was_enabled { BOOL::TRUE } else { BOOL::FALSE }
}

/// Retrieve the client-area coordinates of a window.
///
/// Fills `rect` with the client rectangle. The `left` and `top` members are
/// always 0; `right` and `bottom` contain the width and height of the client
/// area.
///
/// Returns `BOOL::TRUE` on success, `BOOL::FALSE` if the HWND is not found.
///
/// # Notes
/// This function returns the `client_rect` stored in the window manager. The
/// client rect is updated by `move_window` and `create_window`, but it does
/// **not** account for:
/// - Non-client areas (menus, scroll bars, title bar) — that would require a
///   `AdjustWindowRect[Ex]` helper which is not implemented yet.
/// - DPI scaling / per-monitor DPI awareness.
/// - Actual native compositor / window-manager decorations on the underlying
///   winit window, because the backend does not expose decoration sizes.
/// - `WM_NCCALCSIZE` handling — applications that customise their non-client
///   area will see stale values.
pub fn get_client_rect(hwnd: HWND, rect: &mut Rect) -> BOOL {
    get_client_rect_on(window_manager(), hwnd, rect)
}

/// `GetClientRect` against the window manager it was handed: the entry
/// above reads the run's manager from its session state bundle, and this
/// seam lets a moved-family test query its own bundle's window
/// (story 17 of the per-session spec).
pub(crate) fn get_client_rect_on(manager: &WindowManager, hwnd: HWND, rect: &mut Rect) -> BOOL {
    match manager.get_window(hwnd) {
        Some(state) => {
            *rect = state.client_rect;
            BOOL::TRUE
        }
        None => BOOL::FALSE,
    }
}

/// Convert screen coordinates to client-area coordinates.
///
/// Converts the screen coordinates of `point` to client coordinates relative
/// to the specified window. On success the point is modified in place.
///
/// # Arguments
/// * `hwnd`: Handle of the window whose client area defines the coordinate
///   space to convert into.
/// * `point`: A `Point` containing screen coordinates to convert. On success
///   the fields are overwritten with the corresponding client-area coordinates.
///
/// # Returns
/// `BOOL::TRUE` on success, `BOOL::FALSE` if the HWND is not found (the point
/// is not modified on failure).
///
/// # Notes
/// The current implementation uses the window's `rect` origin as the client-area
/// origin on screen. It does **not** account for:
/// - Non-client areas (title bar, borders, scroll bars) — the offset between
///   the window origin and the client-area origin is not tracked. A full
///   implementation would need `AdjustWindowRect[Ex]` or native decoration
///   queries.
/// - DPI scaling / per-monitor DPI awareness.
/// - Child-window coordinate chains: if `hwnd` is a child window, the
///   coordinates should logically be relative to its parent's client area, but
///   this conversion is not yet implemented.
/// - `GetLastError` is not set on failure.
pub fn screen_to_client(hwnd: HWND, point: &mut Point) -> BOOL {
    screen_to_client_on(window_manager(), hwnd, point)
}

/// `ScreenToClient` against the window manager it was handed: the entry
/// above reads the run's manager from its session state bundle, and this
/// seam lets a moved-family test convert against its own bundle's window
/// (story 17 of the per-session spec).
pub(crate) fn screen_to_client_on(manager: &WindowManager, hwnd: HWND, point: &mut Point) -> BOOL {
    match manager.get_window(hwnd) {
        Some(state) => {
            point.x -= state.rect.left;
            point.y -= state.rect.top;
            BOOL::TRUE
        }
        None => BOOL::FALSE,
    }
}

/// Move and optionally resize a window.
///
/// Changes the position and dimensions of the window. Posts `WM_MOVE` and `WM_SIZE`
/// messages. If `repaint` is `BOOL::TRUE`, also posts `WM_PAINT`.
///
/// Returns `BOOL::TRUE` on success, `BOOL::FALSE` if the HWND is not found.
pub fn move_window(hwnd: HWND, x: i32, y: i32, width: i32, height: i32, repaint: BOOL) -> BOOL {
    move_window_on(window_manager(), hwnd, x, y, width, height, repaint)
}

/// `MoveWindow` against the window manager it was handed: the entry above
/// reads the run's manager from its session state bundle, and this seam
/// lets a moved-family test move its own bundle's window (story 17 of
/// the per-session spec).
pub(crate) fn move_window_on(
    manager: &WindowManager,
    hwnd: HWND,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    repaint: BOOL,
) -> BOOL {
    let found = manager.update_window(hwnd, |state| {
        state.rect = Rect {
            left: x,
            top: y,
            right: x + width,
            bottom: y + height,
        };
        state.client_rect = Rect {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
    });

    if !found {
        return BOOL::FALSE;
    }

    if let Some(state) = manager.get_window(hwnd)
        && (state.style & window_style::WS_CHILD) == 0
    {
        set_native_window_rect(hwnd, x, y, width, height);
    }

    THREAD_MESSAGE_QUEUE.with(|queue| {
        let lparam_move = ((y as i16 as u16 as usize) << 16) | (x as i16 as u16 as usize);
        queue.post_message(Msg {
            hwnd,
            message: window_message::WM_MOVE,
            w_param: 0,
            l_param: lparam_move as isize,
            time: 0,
            pt: Point { x, y },
        });

        let lparam_size = ((height as u16 as usize) << 16) | (width as u16 as usize);
        queue.post_message(Msg {
            hwnd,
            message: window_message::WM_SIZE,
            w_param: 0,
            l_param: lparam_size as isize,
            time: 0,
            pt: Point::default(),
        });

        if repaint == BOOL::TRUE {
            queue.post_message(Msg {
                hwnd,
                message: window_message::WM_PAINT,
                w_param: 0,
                l_param: 0,
                time: 0,
                pt: Point::default(),
            });
        }
    });

    BOOL::TRUE
}

/// ChildWindowFromPoint — determines which child window (if any) contains
/// the specified point.
///
/// # Arguments
/// * `parent`: Handle of the parent window to search for children.
/// * `pt`: A `Point` structure containing the point to search for, in the
///   parent's client coordinates.
///
/// # Returns
/// The handle of the child window that contains the point, or the handle of
/// the parent window if no child contains the point. Returns `HWND::NULL` if
/// the parent handle does not correspond to a valid window.
///
/// # Notes
/// Only visible, enabled, immediate children of the parent are considered.
/// Grandchildren are not searched. If multiple children contain the point,
/// the topmost child (highest in Z-order) is returned. The current
/// implementation does **not** account for:
/// - Transparent / layered child windows that should be skipped
///   (use `ChildWindowFromPointEx` with `CWP_SKIPTRANSPARENT` for that).
/// - Clipped children — children that are partially or fully outside the
///   parent's client area are still candidates.
/// - `GetLastError` is not set on failure.
pub fn child_window_from_point(parent: HWND, pt: Point) -> HWND {
    child_window_from_point_on(window_manager(), parent, pt)
}

/// `ChildWindowFromPoint` against the window manager it was handed: the
/// entry above reads the run's manager from its session state bundle,
/// and this seam lets a moved-family test search its own bundle's child
/// windows (story 17 of the per-session spec).
pub(crate) fn child_window_from_point_on(manager: &WindowManager, parent: HWND, pt: Point) -> HWND {
    manager.child_window_from_point(parent, pt)
}

#[cfg(test)]
mod tests {
    use super::*;

    // The moved-family lane (story 17 of the per-session spec): each test
    // drives its own window manager directly, so the lane needs no
    // shared-static guard for the rows it answers.

    fn test_window_state() -> WindowState {
        WindowState {
            hwnd: HWND::NULL,
            class_name: "test-window-lifecycle".to_owned(),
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

    #[test]
    fn resolve_window_rect_maps_system_default_place_and_size() {
        let cw = i32::MIN;
        let rect = resolve_window_rect(0, cw, cw, cw, cw);
        assert_eq!(rect.left, 0);
        assert_eq!(rect.top, 0);
        assert_eq!(rect.right, 500);
        assert_eq!(rect.bottom, 250);
    }

    #[test]
    fn resolve_window_rect_maps_win16_zero_size_to_the_default_size() {
        // The shape the Windows 95 notepad creates its main window with:
        // CW_USEDEFAULT width, zero height.
        let cw = i32::MIN;
        let rect = resolve_window_rect(0, cw, 0, cw, 0);
        assert_eq!(rect.left, 0);
        assert_eq!(rect.top, 0);
        assert_eq!(rect.right, 500);
        assert_eq!(rect.bottom, 250);
    }

    #[test]
    fn resolve_window_rect_hands_a_child_the_sentinel_as_a_plain_value() {
        let cw = i32::MIN;
        let style = window_style::WS_CHILD;
        let rect = resolve_window_rect(style, cw, 5, 30, 40);
        // The child branch answers the coordinates unchanged; the sentinel
        // saturates in the rect arithmetic the same way the real window
        // procedure would hand it through.
        assert_eq!(rect.left, cw);
        assert_eq!(rect.top, 5);
        assert_eq!(rect.right, cw.saturating_add(30));
        assert_eq!(rect.bottom, 45);
    }

    #[test]
    fn is_iconic_returns_false_for_normal_window() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state());
        assert_eq!(is_iconic_on(&run, hwnd), BOOL::FALSE);
    }

    #[test]
    fn is_iconic_returns_true_for_minimized_window() {
        let run = WindowManager::new();
        let state = WindowState {
            style: window_style::WS_MINIMIZE,
            ..test_window_state()
        };
        let hwnd = run.create_window(state);
        assert_eq!(is_iconic_on(&run, hwnd), BOOL::TRUE);
    }

    #[test]
    fn is_iconic_returns_false_for_maximized_window() {
        let run = WindowManager::new();
        let state = WindowState {
            style: window_style::WS_MAXIMIZE,
            ..test_window_state()
        };
        let hwnd = run.create_window(state);
        assert_eq!(is_iconic_on(&run, hwnd), BOOL::FALSE);
    }

    #[test]
    fn is_iconic_returns_false_for_invalid_hwnd() {
        assert_eq!(is_iconic(HWND::NULL), BOOL::FALSE);
    }

    #[test]
    fn is_iconic_returns_true_after_show_window_minimized() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state());
        show_window_on(&run, hwnd, show_window::SW_SHOWMINIMIZED);
        assert_eq!(is_iconic_on(&run, hwnd), BOOL::TRUE);
    }

    #[test]
    fn is_iconic_returns_false_after_restore_from_minimized() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state());
        show_window_on(&run, hwnd, show_window::SW_SHOWMINIMIZED);
        assert_eq!(is_iconic_on(&run, hwnd), BOOL::TRUE);
        show_window_on(&run, hwnd, show_window::SW_RESTORE);
        assert_eq!(is_iconic_on(&run, hwnd), BOOL::FALSE);
    }

    #[test]
    fn get_client_rect_returns_correct_size() {
        let run = WindowManager::new();
        let state = WindowState {
            rect: Rect {
                left: 10,
                top: 20,
                right: 110,
                bottom: 70,
            },
            client_rect: Rect {
                left: 0,
                top: 0,
                right: 100,
                bottom: 50,
            },
            ..test_window_state()
        };
        let hwnd = run.create_window(state);
        let mut rect = Rect::default();
        assert_eq!(get_client_rect_on(&run, hwnd, &mut rect), BOOL::TRUE);
        assert_eq!(rect.left, 0);
        assert_eq!(rect.top, 0);
        assert_eq!(rect.right, 100);
        assert_eq!(rect.bottom, 50);
    }

    #[test]
    fn get_client_rect_returns_false_for_invalid_hwnd() {
        let mut rect = Rect::default();
        assert_eq!(get_client_rect(HWND::NULL, &mut rect), BOOL::FALSE);
    }

    #[test]
    fn get_client_rect_reflects_move_window() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state());
        move_window_on(&run, hwnd, 5, 10, 200, 150, BOOL::FALSE);
        let mut rect = Rect::default();
        assert_eq!(get_client_rect_on(&run, hwnd, &mut rect), BOOL::TRUE);
        assert_eq!(rect.left, 0);
        assert_eq!(rect.top, 0);
        assert_eq!(rect.right, 200);
        assert_eq!(rect.bottom, 150);
    }

    #[test]
    fn get_client_rect_does_not_modify_rect_on_failure() {
        let mut rect = Rect {
            left: -1,
            top: -2,
            right: -3,
            bottom: -4,
        };
        let original = rect;
        assert_eq!(get_client_rect(HWND::NULL, &mut rect), BOOL::FALSE);
        assert_eq!(rect, original);
    }

    #[test]
    fn screen_to_client_converts_screen_point_to_client() {
        let run = WindowManager::new();
        let state = WindowState {
            rect: Rect {
                left: 100,
                top: 200,
                right: 400,
                bottom: 500,
            },
            client_rect: Rect {
                left: 0,
                top: 0,
                right: 300,
                bottom: 300,
            },
            ..test_window_state()
        };
        let hwnd = run.create_window(state);
        let mut pt = Point { x: 150, y: 250 };
        assert_eq!(screen_to_client_on(&run, hwnd, &mut pt), BOOL::TRUE);
        assert_eq!(pt.x, 50);
        assert_eq!(pt.y, 50);
    }

    #[test]
    fn screen_to_client_point_above_window_produces_negative_coords() {
        let run = WindowManager::new();
        let state = WindowState {
            rect: Rect {
                left: 100,
                top: 200,
                right: 400,
                bottom: 500,
            },
            ..test_window_state()
        };
        let hwnd = run.create_window(state);
        let mut pt = Point { x: 50, y: 50 };
        assert_eq!(screen_to_client_on(&run, hwnd, &mut pt), BOOL::TRUE);
        assert_eq!(pt.x, -50);
        assert_eq!(pt.y, -150);
    }

    #[test]
    fn screen_to_client_returns_false_for_invalid_hwnd() {
        let mut pt = Point { x: 100, y: 100 };
        assert_eq!(screen_to_client(HWND::NULL, &mut pt), BOOL::FALSE);
    }

    #[test]
    fn screen_to_client_does_not_modify_point_on_failure() {
        let mut pt = Point { x: 42, y: 99 };
        let original = pt;
        assert_eq!(screen_to_client(HWND::NULL, &mut pt), BOOL::FALSE);
        assert_eq!(pt.x, original.x);
        assert_eq!(pt.y, original.y);
    }

    #[test]
    fn screen_to_client_reflects_move_window() {
        let run = WindowManager::new();
        let hwnd = run.create_window(test_window_state());
        move_window_on(&run, hwnd, 50, 60, 200, 150, BOOL::FALSE);
        let mut pt = Point { x: 100, y: 110 };
        assert_eq!(screen_to_client_on(&run, hwnd, &mut pt), BOOL::TRUE);
        assert_eq!(pt.x, 50);
        assert_eq!(pt.y, 50);
    }

    // -----------------------------------------------------------------------
    // child_window_from_point tests
    // -----------------------------------------------------------------------

    #[test]
    fn child_window_from_point_invalid_parent_returns_null() {
        let result = child_window_from_point(HWND::NULL, Point::default());
        assert_eq!(result, HWND::NULL);

        let result = child_window_from_point(HWND::from_raw(0xDEAD), Point::default());
        assert_eq!(result, HWND::NULL);
    }

    #[test]
    fn child_window_from_point_no_children_returns_parent() {
        let run = WindowManager::new();
        let parent = run.create_window(test_window_state());
        let result = child_window_from_point_on(&run, parent, Point { x: 0, y: 0 });
        assert_eq!(result, parent);
    }

    #[test]
    fn child_window_from_point_finds_child_containing_point() {
        let run = WindowManager::new();
        let parent = run.create_window(test_window_state());
        let child = run.create_window(WindowState {
            rect: Rect {
                left: 10,
                top: 10,
                right: 110,
                bottom: 110,
            },
            parent,
            visible: true,
            enabled: true,
            ..test_window_state()
        });
        // Point (50, 50) is inside the child rect (10,10)-(110,110)
        let result = child_window_from_point_on(&run, parent, Point { x: 50, y: 50 });
        assert_eq!(result, child);
    }

    #[test]
    fn child_window_from_point_skips_invisible_child() {
        let run = WindowManager::new();
        let parent = run.create_window(test_window_state());
        let _invisible = run.create_window(WindowState {
            rect: Rect {
                left: 0,
                top: 0,
                right: 200,
                bottom: 200,
            },
            parent,
            visible: false,
            enabled: true,
            ..test_window_state()
        });
        // Point is inside the invisible child, but it should be skipped
        let result = child_window_from_point_on(&run, parent, Point { x: 50, y: 50 });
        assert_eq!(result, parent);
    }

    #[test]
    fn child_window_from_point_skips_disabled_child() {
        let run = WindowManager::new();
        let parent = run.create_window(test_window_state());
        let _disabled = run.create_window(WindowState {
            rect: Rect {
                left: 0,
                top: 0,
                right: 200,
                bottom: 200,
            },
            parent,
            visible: true,
            enabled: false,
            ..test_window_state()
        });
        let result = child_window_from_point_on(&run, parent, Point { x: 50, y: 50 });
        assert_eq!(result, parent);
    }

    #[test]
    fn child_window_from_point_returns_topmost_when_overlapping() {
        let run = WindowManager::new();
        let parent = run.create_window(test_window_state());
        let _bottom = run.create_window(WindowState {
            rect: Rect {
                left: 0,
                top: 0,
                right: 200,
                bottom: 200,
            },
            parent,
            visible: true,
            enabled: true,
            ..test_window_state()
        });
        let top = run.create_window(WindowState {
            rect: Rect {
                left: 0,
                top: 0,
                right: 200,
                bottom: 200,
            },
            parent,
            visible: true,
            enabled: true,
            ..test_window_state()
        });
        // Both contain (50, 50); topmost (highest HWND) should win
        let result = child_window_from_point_on(&run, parent, Point { x: 50, y: 50 });
        assert_eq!(result, top);
    }

    #[test]
    fn child_window_from_point_point_outside_child_but_inside_parent() {
        let run = WindowManager::new();
        let parent = run.create_window(test_window_state());
        let _child = run.create_window(WindowState {
            rect: Rect {
                left: 100,
                top: 100,
                right: 200,
                bottom: 200,
            },
            parent,
            visible: true,
            enabled: true,
            ..test_window_state()
        });
        // Point (50, 50) is inside parent but outside child
        let result = child_window_from_point_on(&run, parent, Point { x: 50, y: 50 });
        assert_eq!(result, parent);
    }

    #[test]
    fn child_window_from_point_skips_non_immediate_children() {
        let run = WindowManager::new();
        let parent = run.create_window(test_window_state());
        let child = run.create_window(WindowState {
            rect: Rect {
                left: 0,
                top: 0,
                right: 100,
                bottom: 100,
            },
            parent,
            visible: true,
            enabled: true,
            ..test_window_state()
        });
        // Grandchild of parent, child of `child`
        let _grandchild = run.create_window(WindowState {
            rect: Rect {
                left: 10,
                top: 10,
                right: 50,
                bottom: 50,
            },
            parent: child,
            visible: true,
            enabled: true,
            ..test_window_state()
        });
        // (25, 25) is inside grandchild, but grandchild is not a direct child of parent
        let result = child_window_from_point_on(&run, parent, Point { x: 25, y: 25 });
        assert_eq!(result, child);
    }
}
