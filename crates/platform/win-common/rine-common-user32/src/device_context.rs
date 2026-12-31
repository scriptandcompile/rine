//! Device-context management — GetDC / GetWindowDC / ReleaseDC / BeginPaint /
//! EndPaint shared logic.
//!
//! Window and paint DCs are members of the gdi32 module's one DC table:
//! acquiring one goes through `rine_common_gdi32::acquire_window_dc`, and
//! releasing one through `rine_common_gdi32::release_window_dc`, so the
//! handles those calls return are accepted by the GDI object operations
//! (`SelectObject`, `GetTextExtentPoint32`, …). This module keeps only the
//! bookkeeping that is genuinely a user32 concern: `BeginPaint` sessions.

use std::collections::HashMap;
use std::sync::Mutex;

use rine_types::errors::{BOOL, ERROR_INVALID_HANDLE};
use rine_types::last_error::set_last_error;
use rine_types::windows::*;

use crate::backend::present_native_window;

// ---------------------------------------------------------------------------
// Paint-session state (the only DC bookkeeping user32 owns)
// ---------------------------------------------------------------------------

// Owner: the device-context module, the `BeginPaint`/`EndPaint` pair. Each
// row names a live session in the device-context handle space: the `HDC`
// begun for a window. The run's session state bundle owns the rows
// (issue #91, roadmap R10d); the fallback where no host accessor resolves
// is spelled out in [`rine_types::session_state::state_cell`]
// (docs/singleton-inventory.md).
#[derive(Default)]
struct PaintSessions {
    sessions: Mutex<HashMap<HDC, HWND>>,
}

fn paint_sessions() -> &'static PaintSessions {
    rine_types::session_state::state_cell(PaintSessions::default)
}

// Owner: the device-context module, the `BeginPaint`/`EndPaint` pair. Each
// row records the update region the window carries — the answer
// `BeginPaint` reports as `rc_paint` — with the erase flag
// `InvalidateRect`'s request asked the window to answer. A window with no
// row is freshly created: its whole client area is invalid, the way a new
// Windows window starts, and carries the erase request. A row of `None`
// says the last `EndPaint` validated the region: the window is clean until
// the next invalidation.
#[derive(Default)]
struct UpdateRegions {
    regions: Mutex<HashMap<HWND, Option<UpdateRegion>>>,
}

/// One invalidated update region: the client rectangle the invalidation
/// covered and whether the background should be erased before the paint.
#[derive(Clone, Copy)]
struct UpdateRegion {
    rect: Rect,
    erase: bool,
}

fn update_regions() -> &'static UpdateRegions {
    rine_types::session_state::state_cell(UpdateRegions::default)
}

/// Records the client rectangle an `InvalidateRect` request invalidated,
/// unioning into the region the window already carries. The invalidate path
/// answers whole-window today, so the union rarely grows past the client.
pub(crate) fn record_update_region(hwnd: HWND, rect: Rect, erase: bool) {
    let mut regions = update_regions().regions.lock().unwrap();
    let entry = regions.entry(hwnd).or_insert(None);
    match entry {
        Some(existing) => {
            existing.rect = Rect {
                left: existing.rect.left.min(rect.left),
                top: existing.rect.top.min(rect.top),
                right: existing.rect.right.max(rect.right),
                bottom: existing.rect.bottom.max(rect.bottom),
            };
            existing.erase |= erase;
        }
        // A clean (validated) window turns invalid again with the new rect.
        slot @ None => {
            *slot = Some(UpdateRegion { rect, erase });
        }
    }
}

/// Discards the update region recorded for a window being destroyed.
pub(crate) fn discard_update_regions(hwnd: HWND) {
    update_regions().regions.lock().unwrap().remove(&hwnd);
}

/// Discards the paint sessions begun for a window being destroyed.
///
/// The window's `PaintStruct` goes with it: the destroyed window's
/// `EndPaint` reports no session, and the paint DC records themselves are
/// released by the gdi32 device-context cleanup at window destroy.
pub fn discard_paint_sessions(hwnd: HWND) {
    paint_sessions()
        .sessions
        .lock()
        .unwrap()
        .retain(|_, owner| *owner != hwnd);
}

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

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// GetDC — retrieves a device context (DC) for the client area of the
/// specified window.
///
/// The returned DC can be used with GDI functions. The caller **must** call
/// `release_dc` with the same `hwnd` when drawing is complete.
///
/// # Arguments
/// * `hwnd` — Handle to the window whose client-area DC is to be retrieved.
///
/// # Safety
/// This function is safe to call, but the caller must ensure that `hwnd` is
/// either null or a valid window handle that has not already been destroyed.
///
/// # Returns
/// The `HDC` for the client area of the specified window, or `HDC::NULL` if
/// `hwnd` is null or the window is not recognised.
///
/// # Notes
///
/// - The returned `HDC` names a real entry in the one DC table, so GDI
///   object selection, text metrics (`SelectObject`,
///   `GetTextExtentPoint32`, …) and drawing (`BitBlt`, `TextOut`) work
///   against it. `TextOut` inks glyph coverage into the window's own
///   surface — sized from its client rectangle — and the present path
///   composites that surface onto the screen, so the drawing is visible.
///   The surface belongs to the *window*: it survives the release of
///   individual DCs and lives until the window is destroyed.
/// - No support for `CS_OWNDC` / `CS_CLASSDC` / `CS_PARENTDC` class styles.
///   On Windows these control whether `GetDC` returns a cached or fresh DC.
/// - No per-monitor DPI awareness; the DC always assumes the default DPI.
pub fn get_dc(hwnd: HWND) -> HDC {
    get_dc_on(window_manager(), hwnd)
}

/// `GetDC` against the window manager it was handed: the entry above
/// reads the run's manager from its session state bundle, and this seam
/// lets a moved-family test acquire DCs for its own bundle's windows
/// (story 17 of the per-session spec).
pub(crate) fn get_dc_on(manager: &WindowManager, hwnd: HWND) -> HDC {
    let Some(state) = manager.get_window(hwnd) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return HDC::NULL;
    };
    let client_width = state.client_rect.right - state.client_rect.left;
    let client_height = state.client_rect.bottom - state.client_rect.top;

    // SAFETY: the window was just validated; the gdi32 table entry is keyed
    // by the raw handle only.
    HDC::from_raw(rine_common_gdi32::acquire_window_dc(
        hwnd.as_raw(),
        client_width,
        client_height,
    ))
}

/// GetWindowDC — retrieves a DC for the **entire** window, including its
/// non-client area (title bar, borders, menu bar, scroll bars).
///
/// # Arguments
/// * `hwnd` — Handle to the window whose DC is to be retrieved.
///
/// # Safety
/// This function is safe to call, but the caller must ensure that `hwnd` is
/// either null or a valid window handle that has not already been destroyed.
///
/// # Returns
/// The `HDC` for the entire window, or `HDC::NULL` if `hwnd` is null or
/// unrecognised.
///
/// # Notes — incomplete elements
///
/// - Currently behaves identically to `get_dc` — the non-client area is **not**
///   distinguished from the client area. A real implementation would return a
///   DC that covers the entire window rectangle (including title bar, borders,
///   scroll bars) and post `WM_NCPAINT` when appropriate.
pub fn get_window_dc(hwnd: HWND) -> HDC {
    get_dc(hwnd)
}

/// ReleaseDC — releases a DC previously acquired by `get_dc` or
/// `get_window_dc`.
///
/// # Arguments
/// * `hwnd` — Handle to the window whose DC is to be released. Must be the
///   same handle passed to the acquire call.
/// * `hdc` — Handle to the DC to be released.
///
/// # Safety
/// This function is safe to call, but the caller must ensure that both
/// `hwnd` and `hdc` are either null or valid handles belonging to this
/// runtime.
///
/// # Returns
/// 1 on success, 0 if the DC was not acquired for the given window, is not
/// a window-DC handle (a memory DC must be deleted with `DeleteDC`), or was
/// already released.
pub fn release_dc(hwnd: HWND, hdc: HDC) -> i32 {
    if hwnd.is_null() || hdc.is_null() {
        return 0;
    }

    // SAFETY: handle validation is the DC table's job; unknown handles and
    // mismatched owners simply report failure.
    if rine_common_gdi32::release_window_dc(hdc.as_raw(), hwnd.as_raw()) {
        1
    } else {
        0
    }
}

/// BeginPaint — prepares a window for painting and returns a paint HDC.
///
/// The paint DC is a window DC of the second: `TextOut` and friends ink
/// into the window's own surface, and the present path composites that
/// surface — the paint session ends visibly.
///
/// # Safety
/// * `paint` must be a valid mutable pointer to a `PaintStruct`.
///
/// # Return
/// Returns a non-null paint `HDC` on success, `HDC::NULL` on failure.
pub unsafe fn begin_paint(hwnd: HWND, paint: *mut PaintStruct) -> HDC {
    unsafe { begin_paint_on(window_manager(), hwnd, paint) }
}

/// `BeginPaint` against the window manager it was handed: the entry
/// above reads the run's manager from its session state bundle, and this
/// seam lets a moved-family test paint its own bundle's window (story 17
/// of the per-session spec).
///
/// # Safety
/// Same as `begin_paint`.
pub(crate) unsafe fn begin_paint_on(
    manager: &WindowManager,
    hwnd: HWND,
    paint: *mut PaintStruct,
) -> HDC {
    if hwnd.is_null() || paint.is_null() {
        return HDC::NULL;
    }

    let Some(window) = manager.get_window(hwnd) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return HDC::NULL;
    };
    // `rc_paint` answers the update region the invalidation path recorded:
    // whole client for a window that never painted yet, the empty rectangle
    // once `EndPaint` validated the region, and the erase flag riding the
    // invalidate request that asked for the background erased first.
    let (paint_rect, erase) = match update_regions().regions.lock().unwrap().get(&hwnd) {
        Some(Some(region)) => (region.rect, region.erase),
        Some(None) => (Rect::default(), false),
        None => (window.client_rect, true),
    };
    let client_width = window.client_rect.right - window.client_rect.left;
    let client_height = window.client_rect.bottom - window.client_rect.top;

    // SAFETY: the window was just validated; the gdi32 table entry is keyed
    // by the raw handle only.
    let hdc = HDC::from_raw(rine_common_gdi32::acquire_window_dc(
        hwnd.as_raw(),
        client_width,
        client_height,
    ));
    paint_sessions().sessions.lock().unwrap().insert(hdc, hwnd);

    *paint = PaintStruct {
        hdc,
        f_erase: if erase { BOOL::TRUE } else { BOOL::FALSE },
        rc_paint: paint_rect,
        f_restore: BOOL::FALSE,
        f_inc_update: BOOL::FALSE,
        rgb_reserved: [0; 32],
    };

    hdc
}

/// EndPaint — completes a paint session and presents the target top-level.
///
/// # Safety
/// * `paint` must be a valid pointer to a `PaintStruct` produced by `BeginPaint`.
///
/// # Return
/// Returns `BOOL::TRUE` on success, `BOOL::FALSE` on failure.
pub unsafe fn end_paint(hwnd: HWND, paint: *const PaintStruct) -> BOOL {
    unsafe { end_paint_on(window_manager(), hwnd, paint) }
}

/// `EndPaint` against the window manager it was handed: the entry above
/// reads the run's manager from its session state bundle, and this seam
/// lets a moved-family test end its own bundle's paint session (story 17
/// of the per-session spec).
///
/// # Safety
/// Same as `end_paint`.
pub(crate) unsafe fn end_paint_on(
    manager: &WindowManager,
    hwnd: HWND,
    paint: *const PaintStruct,
) -> BOOL {
    if hwnd.is_null() || paint.is_null() {
        return BOOL::FALSE;
    }

    let hdc = (*paint).hdc;
    if hdc.is_null() {
        return BOOL::FALSE;
    }

    let session_matches = {
        let mut sessions = paint_sessions().sessions.lock().unwrap();
        match sessions.get(&hdc) {
            Some(&owner) if owner == hwnd => {
                sessions.remove(&hdc);
                true
            }
            _ => false,
        }
    };
    if !session_matches {
        // No paint session this window owns: the documented EndPaint
        // failure, with the last-error value behind it.
        set_last_error(ERROR_INVALID_HANDLE);
        return BOOL::FALSE;
    }

    // SAFETY: the session recorded this hwnd as the DC's owner at acquire time.
    let released = rine_common_gdi32::release_window_dc(hdc.as_raw(), hwnd.as_raw());
    if !released {
        return BOOL::FALSE;
    }

    // The documented `EndPaint` side effect: the update region is validated
    // with the session closed, so the next `BeginPaint` reports it empty
    // until the next invalidation turns the window invalid again.
    update_regions().regions.lock().unwrap().insert(hwnd, None);

    if let Some(top_level) = top_level_host_hwnd(manager, hwnd) {
        present_native_window(top_level);
    }

    BOOL::TRUE
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // The moved-family lane (story 17 of the per-session spec): each test
    // drives its own window manager directly, so the lane needs no
    // shared-static guard for the rows it answers. The base for window
    // handles comes from a bump counter, because the gdi32 DC table is
    // keyed by the raw window handle process-wide — two bundles must not
    // hand out the same handle, or their DC records collide.

    fn test_bundle() -> WindowManager {
        static NEXT_BASE: AtomicUsize = AtomicUsize::new(0x4000_0000);
        WindowManager::new_at(NEXT_BASE.fetch_add(0x1_0000, Ordering::Relaxed))
    }

    fn test_window_state() -> WindowState {
        WindowState {
            hwnd: HWND::NULL,
            class_name: "test-dc".to_owned(),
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
    fn get_dc_returns_null_for_null_hwnd() {
        assert_eq!(get_dc(HWND::NULL), HDC::NULL);
    }

    #[test]
    fn get_dc_returns_null_for_invalid_hwnd() {
        let bogus = HWND::from_raw(0xDEAD);
        assert_eq!(get_dc(bogus), HDC::NULL);
    }

    #[test]
    fn get_dc_and_release_dc_roundtrip() {
        let run = test_bundle();
        let hwnd = run.create_window(test_window_state());
        assert!(!hwnd.is_null());

        let hdc = get_dc_on(&run, hwnd);
        assert!(!hdc.is_null());

        assert_eq!(release_dc(hwnd, hdc), 1);
    }

    #[test]
    fn release_dc_fails_with_wrong_hwnd() {
        let run = test_bundle();
        let a = run.create_window(test_window_state());
        let b = run.create_window(test_window_state());

        let hdc = get_dc_on(&run, a);
        assert!(!hdc.is_null());

        assert_eq!(release_dc(b, hdc), 0);
        assert_eq!(release_dc(a, hdc), 1);
    }

    #[test]
    fn release_dc_fails_with_null_params() {
        let run = test_bundle();
        let hwnd = run.create_window(test_window_state());
        assert_eq!(release_dc(hwnd, HDC::NULL), 0);
        assert_eq!(release_dc(HWND::NULL, HDC::NULL), 0);
    }

    #[test]
    fn multiple_dcs_per_window() {
        let run = test_bundle();
        let hwnd = run.create_window(test_window_state());

        let a = get_dc_on(&run, hwnd);
        let b = get_dc_on(&run, hwnd);
        assert!(!a.is_null());
        assert!(!b.is_null());
        assert_ne!(a, b);

        assert_eq!(release_dc(hwnd, a), 1);
        assert_eq!(release_dc(hwnd, b), 1);
    }

    #[test]
    fn get_window_dc_behaves_like_get_dc() {
        let run = test_bundle();
        let hwnd = run.create_window(test_window_state());

        // GetWindowDC is an alias of GetDC in this runtime, so the seam
        // answer stands in for the alias.
        let hdc = get_dc_on(&run, hwnd);
        assert!(!hdc.is_null());
        assert_eq!(release_dc(hwnd, hdc), 1);
    }

    #[test]
    fn release_dc_fails_for_double_release() {
        let run = test_bundle();
        let hwnd = run.create_window(test_window_state());

        let hdc = get_dc_on(&run, hwnd);
        assert_eq!(release_dc(hwnd, hdc), 1);
        assert_eq!(release_dc(hwnd, hdc), 0);
    }

    #[test]
    fn get_window_dc_returns_null_for_null_hwnd() {
        assert_eq!(get_window_dc(HWND::NULL), HDC::NULL);
    }

    #[test]
    fn get_window_dc_returns_null_for_invalid_hwnd() {
        assert_eq!(get_window_dc(HWND::from_raw(0xDEAD)), HDC::NULL);
    }

    #[test]
    fn begin_paint_and_end_paint_roundtrip() {
        let run = test_bundle();
        let hwnd = run.create_window(test_window_state());

        let mut ps = PaintStruct {
            hdc: HDC::NULL,
            f_erase: BOOL::FALSE,
            rc_paint: Rect::default(),
            f_restore: BOOL::FALSE,
            f_inc_update: BOOL::FALSE,
            rgb_reserved: [0; 32],
        };

        let hdc = unsafe { begin_paint_on(&run, hwnd, &mut ps) };
        assert!(!hdc.is_null());
        assert_eq!(ps.hdc, hdc);

        let ended = unsafe { end_paint_on(&run, hwnd, &ps) };
        assert_eq!(ended, BOOL::TRUE);
    }

    fn sized_test_state() -> WindowState {
        WindowState {
            client_rect: Rect {
                left: 0,
                top: 0,
                right: 40,
                bottom: 20,
            },
            ..test_window_state()
        }
    }

    fn zeroed_paint_struct() -> PaintStruct {
        PaintStruct {
            hdc: HDC::NULL,
            f_erase: BOOL::FALSE,
            rc_paint: Rect::default(),
            f_restore: BOOL::FALSE,
            f_inc_update: BOOL::FALSE,
            rgb_reserved: [0; 32],
        }
    }

    #[test]
    fn begin_paint_reports_the_whole_client_and_end_paint_retires_the_region() {
        // The issue #128 seam: a fresh window starts fully invalidated,
        // `BeginPaint` reports that as `rc_paint`, and `EndPaint` retires
        // the update region — the next session the guest does not invalidate
        // again reports the empty rectangle Windows answers then.
        let run = test_bundle();
        let hwnd = run.create_window(sized_test_state());
        let client = run.get_window(hwnd).unwrap().client_rect;
        assert_eq!(
            client,
            Rect {
                left: 0,
                top: 0,
                right: 40,
                bottom: 20
            }
        );

        let mut ps = zeroed_paint_struct();
        let hdc = unsafe { begin_paint_on(&run, hwnd, &mut ps) };
        assert!(!hdc.is_null());
        assert_eq!(ps.rc_paint, client, "a fresh window starts fully invalid");
        assert_eq!(ps.f_erase, BOOL::TRUE, "the first paint erases");
        assert_eq!(unsafe { end_paint_on(&run, hwnd, &ps) }, BOOL::TRUE);

        let mut ps = zeroed_paint_struct();
        let hdc = unsafe { begin_paint_on(&run, hwnd, &mut ps) };
        assert!(!hdc.is_null());
        assert_eq!(
            ps.rc_paint,
            Rect::default(),
            "EndPaint retired the update region"
        );
        assert_eq!(ps.f_erase, BOOL::FALSE, "no erase after a validated region");
        unsafe {
            end_paint_on(&run, hwnd, &ps);
        }
    }

    #[test]
    fn invalidate_rect_records_the_region_begin_paint_reports() {
        // The invalidate path answers whole-window today, so the recorded
        // region is the whole client — and the erase flag the guest asked
        // for rides into `PaintStruct`.
        let run = test_bundle();
        let hwnd = run.create_window(sized_test_state());
        let client = run.get_window(hwnd).unwrap().client_rect;

        // Retire the fresh-window region first.
        let mut ps = zeroed_paint_struct();
        unsafe {
            begin_paint_on(&run, hwnd, &mut ps);
            end_paint_on(&run, hwnd, &ps);
        }

        assert_eq!(
            crate::window_lifecycle::invalidate_rect_on(&run, hwnd, None, BOOL::TRUE),
            BOOL::TRUE
        );
        let mut ps = zeroed_paint_struct();
        let hdc = unsafe { begin_paint_on(&run, hwnd, &mut ps) };
        assert!(!hdc.is_null());
        assert_eq!(ps.rc_paint, client, "the invalidated region answers");
        assert_eq!(ps.f_erase, BOOL::TRUE, "the erase request rides the region");
        unsafe {
            end_paint_on(&run, hwnd, &ps);
        }
    }

    #[test]
    fn end_paint_rejects_wrong_hwnd() {
        let run = test_bundle();
        let hwnd_a = run.create_window(test_window_state());
        let hwnd_b = run.create_window(test_window_state());

        let mut ps = PaintStruct {
            hdc: HDC::NULL,
            f_erase: BOOL::FALSE,
            rc_paint: Rect::default(),
            f_restore: BOOL::FALSE,
            f_inc_update: BOOL::FALSE,
            rgb_reserved: [0; 32],
        };

        let hdc = unsafe { begin_paint_on(&run, hwnd_a, &mut ps) };
        assert!(!hdc.is_null());

        let wrong = unsafe { end_paint_on(&run, hwnd_b, &ps) };
        assert_eq!(wrong, BOOL::FALSE);

        let correct = unsafe { end_paint_on(&run, hwnd_a, &ps) };
        assert_eq!(correct, BOOL::TRUE);
    }

    #[test]
    fn window_dc_handles_live_in_the_gdi_dc_table() {
        let run = test_bundle();
        let hwnd = run.create_window(test_window_state());

        let pen = unsafe { rine_common_gdi32::create_pen(0, 0, 0xFF_0000) };
        let second_pen = unsafe { rine_common_gdi32::create_pen(0, 0, 0x00_00_FF) };
        let hdc = get_dc_on(&run, hwnd);

        // The window DC's handle is accepted by the GDI object operations,
        // and selecting reports the previously selected object of the same
        // type, like Win32.
        let previous = unsafe { rine_common_gdi32::select_object(hdc.as_raw(), pen) };
        assert_eq!(previous, 0, "a fresh window DC starts with no pen selected");
        let previous = unsafe { rine_common_gdi32::select_object(hdc.as_raw(), second_pen) };
        assert_eq!(
            previous, pen,
            "SelectObject must return the pen it replaced"
        );

        assert_eq!(release_dc(hwnd, hdc), 1);
        unsafe {
            rine_common_gdi32::delete_object(pen);
            rine_common_gdi32::delete_object(second_pen);
        }
    }

    #[test]
    fn window_destroy_releases_its_dcs_and_paint_sessions_with_last_error() {
        let run = test_bundle();
        let hwnd = run.create_window(test_window_state());

        let dc = get_dc_on(&run, hwnd);
        let mut ps = PaintStruct {
            hdc: HDC::NULL,
            f_erase: BOOL::FALSE,
            rc_paint: Rect::default(),
            f_restore: BOOL::FALSE,
            f_inc_update: BOOL::FALSE,
            rgb_reserved: [0; 32],
        };
        let paint = unsafe { begin_paint_on(&run, hwnd, &mut ps) };
        // The begun paint session rides the window's record: the bundle's
        // paint cell answers this window's `HDC` until destroy releases it.
        assert_ne!(paint, HDC::NULL);
        unsafe { crate::window_lifecycle::destroy_window_on(&run, hwnd, |_, _, _, _, _| 0) };

        // The released records report the documented failure — and the
        // last-error value a guest can read through GetLastError.
        rine_types::last_error::set_last_error(rine_types::errors::ERROR_SUCCESS);
        assert_eq!(release_dc(hwnd, dc), 0);
        assert_eq!(
            rine_types::last_error::get_last_error(),
            rine_types::errors::ERROR_INVALID_HANDLE
        );
        assert_eq!(unsafe { end_paint_on(&run, hwnd, &ps) }, BOOL::FALSE);
        assert_eq!(
            rine_types::last_error::get_last_error(),
            rine_types::errors::ERROR_INVALID_HANDLE
        );
    }

    #[test]
    fn two_bundles_answer_their_own_window_device_contexts() {
        // The story 17 pattern: two managers built directly, each with its
        // own window-handle base; a window one bundle hands out is no
        // window at all to the next bundle, so its DC stays at null.
        let first = test_bundle();
        let second = test_bundle();
        let hwnd = first.create_window(test_window_state());
        assert_eq!(get_dc_on(&second, hwnd), HDC::NULL);
        let hdc = get_dc_on(&first, hwnd);
        assert!(!hdc.is_null());
        assert_eq!(release_dc(hwnd, hdc), 1);
    }
}
