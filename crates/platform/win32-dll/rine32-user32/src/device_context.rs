use rine_common_user32 as common;
use rine_types::errors::BOOL;
use rine_types::windows::*;

/// GetDC — retrieves a device context for the client area of the specified
/// window.
///
/// The caller must release the returned HDC with `ReleaseDC` using the same
/// window handle.
///
/// # Arguments
/// * `hwnd` — Handle to the window whose client-area DC is to be retrieved.
///
/// # Safety
/// The caller must ensure that `hwnd` is either null or a valid window handle
/// that has not already been destroyed.
///
/// # Returns
/// The HDC of the device context for the client area, or `HDC::NULL` if the
/// function fails (e.g. invalid HWND).
///
/// # Notes — incomplete elements
///
/// - The returned HDC names an entry in the one DC table, so GDI object
///   selection, text metrics (`SelectObject`, `GetTextExtentPoint32`), and
///   drawing (`BitBlt`, `TextOut`) all work against it: `TextOut` inks glyph
///   coverage into the window's own surface — sized from its client
///   rectangle — which the present path composites onto the screen. The
///   surface belongs to the window: it survives `ReleaseDC` and lives until
///   the window is destroyed.
/// - No support for `CS_OWNDC` / `CS_CLASSDC` / `CS_PARENTDC` class styles
///   that control whether `GetDC` returns a cached or fresh DC.
/// - No per-monitor DPI awareness; the DC always assumes the default DPI.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetDC(hwnd: HWND) -> HDC {
    common::get_dc(hwnd)
}

/// GetWindowDC — retrieves a device context for the entire window, including
/// its non-client area.
///
/// # Arguments
/// * `hwnd` — Handle to the window whose DC is to be retrieved.
///
/// # Safety
/// The caller must ensure that `hwnd` is either null or a valid window handle
/// that has not already been destroyed.
///
/// # Returns
/// The HDC of the device context for the entire window, or `HDC::NULL` if the
/// function fails.
///
/// # Notes — incomplete elements
///
/// - Currently behaves identically to `GetDC` — the non-client area is **not**
///   distinguished from the client area. A real implementation would return a
///   DC covering the entire window rectangle (including title bar, borders,
///   scroll bars) and post `WM_NCPAINT` when appropriate.
/// - Same one-DC-table entry as `GetDC` returns (see its notes on drawing).
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetWindowDC(hwnd: HWND) -> HDC {
    common::get_window_dc(hwnd)
}

/// ReleaseDC — releases a device context previously obtained by `GetDC` or
/// `GetWindowDC`.
///
/// # Arguments
/// * `hwnd` — Handle to the window whose DC is to be released. Must be the
///   same handle passed to the acquire call.
/// * `hdc` — Handle to the DC to be released.
///
/// # Safety
/// The caller must ensure that both `hwnd` and `hdc` are either null or valid
/// handles belonging to this runtime.
///
/// # Returns
/// 1 if the DC was released, 0 if the DC was not acquired for the given
/// window, is not a window-DC handle, or was already released — with the
/// last error set to `ERROR_INVALID_HANDLE`. A window that has been
/// destroyed reports this way too: its device contexts and surface left the
/// one DC table when the window was destroyed.
///
/// # Notes
///
/// - Releases the DC's entry from the one DC table; objects still selected
///   into the DC are not deleted.
/// - A memory DC from `CreateCompatibleDC` must be deleted with `DeleteDC`;
///   `ReleaseDC` fails for it, matching Win32.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ReleaseDC(hwnd: HWND, hdc: HDC) -> i32 {
    common::release_dc(hwnd, hdc)
}

/// BeginPaint — prepares the specified window for painting and returns a paint DC.
///
/// The paint DC is a window DC: `TextOut` and the other drawing calls ink
/// into the window's own surface, which the present path composites onto the
/// screen when `EndPaint` closes the session.
///
/// # Notes — incomplete elements
///
/// - `rc_paint` and `f_erase` answer the update region the `InvalidateRect`
///   path records — a window that never painted yet reports the whole
///   client rectangle, and `EndPaint` retires the region it validated.
///   `WM_ERASEBKGND` is not sent by `BeginPaint` itself.
///
/// # Safety
/// The caller must pass a valid pointer to a writable `PaintStruct`.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn BeginPaint(hwnd: HWND, paint: *mut PaintStruct) -> HDC {
    common::begin_paint(hwnd, paint)
}

/// EndPaint — ends a paint session started by `BeginPaint` and presents the
/// window's composited surface.
///
/// # Returns
/// `BOOL::TRUE` when the session closed, `BOOL::FALSE` when `paint` names no
/// paint session the window owns — including after the window's destroy
/// released the session's device context and surface — with the last error
/// set to `ERROR_INVALID_HANDLE`.
///
/// # Safety
/// The caller must pass a valid pointer to the `PaintStruct` received from `BeginPaint`.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EndPaint(hwnd: HWND, paint: *const PaintStruct) -> BOOL {
    common::end_paint(hwnd, paint)
}
