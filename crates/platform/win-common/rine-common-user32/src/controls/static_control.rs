use std::collections::HashMap;
use std::sync::Mutex;

use rine_types::errors::BOOL;
use rine_types::windows::{HWND, PaintStruct, window_message};

use crate::device_context::{begin_paint, end_paint};
use crate::window_lifecycle::invalidate_rect;

// Owner: the static control module, one font handle per control window.
// The store keys the windows' font handles into the window handle space.
// The run's session state bundle owns the store (issue #91, roadmap R10d);
// the fallback where no host accessor resolves is spelled out in
// [`rine_types::session_state::state_cell`] (docs/singleton-inventory.md).
// The cell names its rows with its own type so the bundle never keys the
// edit and static stores' maps by one shared type id.
#[derive(Default)]
struct StaticFontStore(Mutex<HashMap<HWND, usize>>);

fn font_store() -> &'static StaticFontStore {
    rine_types::session_state::state_cell(StaticFontStore::default)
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
        window_message::WM_PAINT => {
            let mut ps = PaintStruct {
                hdc: rine_types::windows::HDC::NULL,
                f_erase: BOOL::FALSE,
                rc_paint: rine_types::windows::Rect::default(),
                f_restore: BOOL::FALSE,
                f_inc_update: BOOL::FALSE,
                rgb_reserved: [0; 32],
            };
            unsafe {
                let hdc = begin_paint(hwnd, &mut ps);
                if !hdc.is_null() {
                    let _ = end_paint(hwnd, &ps);
                }
            }
            0
        }
        window_message::WM_DESTROY => {
            font_store().0.lock().unwrap().remove(&hwnd);
            0
        }
        _ => 0,
    }
}
