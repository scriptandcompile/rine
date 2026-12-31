use std::collections::HashMap;
use std::sync::Mutex;

use rine_types::errors::BOOL;
use rine_types::windows::{
    HDC, HWND, PaintStruct, Rect, TextMetricA, WindowManager, window_manager, window_message,
};

use crate::device_context::{begin_paint_on, end_paint_on};
use crate::window_lifecycle::invalidate_rect;
use crate::window_text::ansi_message_argument;

// Owner: the edit control module, one font handle per control window. The
// store keys the windows' font handles into the window handle space. The
// run's session state bundle owns the store (issue #91, roadmap R10d);
// the fallback where no host accessor resolves is spelled out in
// [`rine_types::session_state::state_cell`] (docs/singleton-inventory.md).
// The cell names its rows with its own type so the bundle never keys the
// edit and static stores' maps by one shared type id.
#[derive(Default)]
struct EditFontStore(Mutex<HashMap<HWND, usize>>);

fn font_store() -> &'static EditFontStore {
    rine_types::session_state::state_cell(EditFontStore::default)
}

// Owner: the edit control module, the text one control window holds — the
// row `WM_SETTEXT` answers, `WM_GETTEXT` and `WM_GETTEXTLENGTH` read back,
// and the first `WM_PAINT` inks through the text seam. The store keys the
// rows into the window handle space, beside the font store.
#[derive(Default)]
struct EditTextStore(Mutex<HashMap<HWND, String>>);

fn text_store() -> &'static EditTextStore {
    rine_types::session_state::state_cell(EditTextStore::default)
}

/// The row the control answers: the row stored through `WM_SETTEXT`, or,
/// when nothing was stored that way, the window text — a `SetWindowTextA`
/// or the dialog route's `WM_SETTEXT` reaches the window text, and Windows
/// reads the control's text from there too.
fn readable_text(manager: &WindowManager, hwnd: HWND) -> String {
    match text_store().0.lock().unwrap().get(&hwnd) {
        Some(text) => text.clone(),
        None => manager
            .get_window(hwnd)
            .map(|state| state.title)
            .unwrap_or_default(),
    }
}

pub fn default_proc(hwnd: HWND, msg: u32, w_param: usize, l_param: isize) -> isize {
    match msg {
        window_message::WM_SETFONT => {
            font_store().0.lock().unwrap().insert(hwnd, w_param);
            if l_param != 0 {
                let _ = invalidate_rect(hwnd, None, BOOL::FALSE);
            }
            0
        }
        window_message::WM_GETFONT => font_store()
            .0
            .lock()
            .unwrap()
            .get(&hwnd)
            .copied()
            .unwrap_or(0) as isize,
        // The text row the control holds. Windows stores the text
        // `WM_SETTEXT` hands over behind the window and invalidates the
        // control with it; the run answers both. The row is also the
        // window text Windows keeps behind the control, so the
        // window-text write reaches the title bar and carries the
        // invalidate-itself side effect.
        window_message::WM_SETTEXT => {
            let text = unsafe { ansi_message_argument(l_param) };
            let _ = crate::window_text::set_window_text_on(window_manager(), hwnd, text.clone());
            text_store().0.lock().unwrap().insert(hwnd, text);
            1
        }
        window_message::WM_GETTEXT => {
            let text = readable_text(window_manager(), hwnd);
            unsafe {
                text::write_ansi_truncating_nul(
                    l_param as *mut u8,
                    w_param as isize,
                    text.as_bytes(),
                ) as isize
            }
        }
        window_message::WM_GETTEXTLENGTH => readable_text(window_manager(), hwnd).len() as isize,
        window_message::WM_PAINT => {
            paint_text(window_manager(), hwnd);
            0
        }
        window_message::WM_DESTROY => {
            font_store().0.lock().unwrap().remove(&hwnd);
            text_store().0.lock().unwrap().remove(&hwnd);
            0
        }
        _ => 0,
    }
}

/// The paint of an edit control's text row: the text the control holds,
/// inked through the Device Context module's text seam into the window's
/// own surface the way the guest would draw it on the `BeginPaint` DC.
/// The row sits at the client's left margin and centers vertically on the
/// line height the selected face answers — the same position the frame
/// composition draws the control chrome's text at.
fn paint_text(manager: &WindowManager, hwnd: HWND) {
    let Some(state) = manager.get_window(hwnd) else {
        return;
    };
    let client = state.client_rect;
    let text = readable_text(manager, hwnd);

    let mut ps = PaintStruct {
        hdc: HDC::NULL,
        f_erase: BOOL::FALSE,
        rc_paint: Rect::default(),
        f_restore: BOOL::FALSE,
        f_inc_update: BOOL::FALSE,
        rgb_reserved: [0; 32],
    };
    unsafe {
        let hdc = begin_paint_on(manager, hwnd, &mut ps);
        if hdc.is_null() {
            return;
        }

        if !text.is_empty() {
            // The font the control holds rides in first, so the draw and
            // the metrics ride the same face; an unselected window DC
            // answers the default UI face behind it.
            let font = font_store().0.lock().unwrap().get(&hwnd).copied();
            if let Some(font) = font.filter(|font| *font != 0) {
                rine_common_gdi32::select_object(hdc.as_raw(), font);
            }

            let mut metrics = TextMetricA::default();
            let row_height = if rine_common_gdi32::get_text_metrics_a(hdc.as_raw(), &mut metrics)
                == BOOL::TRUE
            {
                metrics.tm_height.max(0)
            } else {
                0
            };
            let height = client.bottom.saturating_sub(client.top);
            let y = (height - row_height).max(0) / 2;
            rine_common_gdi32::text_out(hdc.as_raw(), 3, y, &text);
        }

        end_paint_on(manager, hwnd, &ps);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rine_types::windows::WindowState;
    use std::ffi::CString;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // The moved-family lane (story 17 of the per-session spec): the test
    // drives its own window manager directly, and the window-handle base
    // comes from a bump counter because the gdi32 DC and surface stores are
    // keyed by the raw window handle process-wide.

    fn test_bundle() -> WindowManager {
        static NEXT_BASE: AtomicUsize = AtomicUsize::new(0x5000_0000);
        WindowManager::new_at(NEXT_BASE.fetch_add(0x1_0000, Ordering::Relaxed))
    }

    fn edit_state() -> WindowState {
        WindowState {
            hwnd: HWND::NULL,
            class_name: "EDIT".to_owned(),
            title: "".to_owned(),
            style: rine_types::windows::window_style::WS_CHILD,
            ex_style: 0,
            rect: Rect {
                left: 0,
                top: 0,
                right: 40,
                bottom: 20,
            },
            client_rect: Rect {
                left: 0,
                top: 0,
                right: 40,
                bottom: 20,
            },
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
    fn wm_settext_and_wm_gettext_answer_the_round_trip() {
        // The issue #128 seam: the guest reads back what it set.
        let run = test_bundle();
        let hwnd = run.create_window(edit_state());

        let text = CString::new("Hello").unwrap();
        let stored = default_proc(hwnd, window_message::WM_SETTEXT, 0, text.as_ptr() as isize);
        assert_eq!(stored, 1, "WM_SETTEXT answers nonzero when it stores");
        assert_eq!(
            default_proc(hwnd, window_message::WM_GETTEXTLENGTH, 0, 0),
            5
        );

        let mut buf = [0u8; 16];
        let written = default_proc(
            hwnd,
            window_message::WM_GETTEXT,
            16,
            buf.as_mut_ptr() as isize,
        );
        assert_eq!(written, 5);
        assert_eq!(&buf[..6], b"Hello\0");

        // The destroy cleanup retires both rows.
        default_proc(hwnd, window_message::WM_DESTROY, 0, 0);
        assert_eq!(
            default_proc(hwnd, window_message::WM_GETTEXTLENGTH, 0, 0),
            0
        );
    }

    #[test]
    fn wm_settext_null_clears_the_row() {
        let run = test_bundle();
        let hwnd = run.create_window(edit_state());
        let text = CString::new("Hello").unwrap();
        default_proc(hwnd, window_message::WM_SETTEXT, 0, text.as_ptr() as isize);
        default_proc(hwnd, window_message::WM_SETTEXT, 0, 0);
        assert_eq!(
            default_proc(hwnd, window_message::WM_GETTEXTLENGTH, 0, 0),
            0
        );
    }

    #[test]
    fn the_window_text_answers_when_nothing_was_stored() {
        // A `SetWindowTextA` (or the dialog route's `WM_SETTEXT`) reaches
        // the window text, and the control reads its text from there: a
        // guest that set the text that way still reads it back, and the
        // paint inks it. The arms themselves consult the run's global
        // manager, so the seam the arms share is pinned here.
        let run = test_bundle();
        let hwnd = run.create_window(WindowState {
            title: "dialog set this".to_owned(),
            ..edit_state()
        });
        assert_eq!(readable_text(&run, hwnd), "dialog set this");

        paint_text(&run, hwnd);
        let (width, height, pixels) = rine_common_gdi32::window_surface_pixels(hwnd.as_raw())
            .expect("the paint made a surface");
        assert_eq!((width, height), (40, 20));
        assert!(
            pixels.iter().any(|&pixel| pixel != 0xFFFF_FFFF),
            "the window text left no ink on the window surface"
        );

        // A stored row wins over the window text.
        let text = CString::new("stored").unwrap();
        default_proc(hwnd, window_message::WM_SETTEXT, 0, text.as_ptr() as isize);
        assert_eq!(readable_text(&run, hwnd), "stored");
    }

    #[test]
    fn wm_paint_inks_the_stored_text_through_the_text_seam() {
        // The first paint answers the stored row visibly: the window's own
        // surface starts at the COLOR_WINDOW background and leaves it where
        // the glyphs ink — so a glyph pixel differs from the background.
        let run = test_bundle();
        let hwnd = run.create_window(edit_state());
        let text = CString::new("Hi").unwrap();
        default_proc(hwnd, window_message::WM_SETTEXT, 0, text.as_ptr() as isize);

        paint_text(&run, hwnd);

        let (width, height, pixels) = rine_common_gdi32::window_surface_pixels(hwnd.as_raw())
            .expect("the paint made a surface");
        assert_eq!(
            (width, height),
            (40, 20),
            "the surface sizes from the client"
        );
        assert!(
            pixels.iter().any(|&pixel| pixel != 0xFFFF_FFFF),
            "the stored text left no ink on the window surface"
        );
    }
}
