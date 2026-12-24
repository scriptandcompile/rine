//! Device-context state — the one table every device context and GDI object
//! lives in, plus the one allocator that hands out their handles, plus the
//! surfaces window device contexts draw into.
//!
//! This is the state half of the Device Context module. Operations take it
//! as a received dependency (see [`crate::ops`]); the process-global
//! [`crate::global`] adapter keeps existing call sites compiling while the
//! registries are still process-wide (roadmap R10).
//!
//! # Handle space
//!
//! One allocator owns this whole handle space: every device context
//! (memory, window, and paint alike) and every GDI object (bitmap, brush,
//! pen, font) gets its handle from the same monotonic counter. The handle
//! base is [`GDI_HANDLE_BASE`] (0x10000); allocation only moves upward from
//! there. The counter belongs to the [`GdiState`] record, so a test-built
//! state has its own space and cannot collide with another test's.
//!
//! user32 used to run a second counter for window DCs from 0x20000; that
//! counter is gone — `GetDC`/`BeginPaint` now allocate through this one.
//!
//! # Window surfaces
//!
//! A window DC — the one `GetDC`, `GetWindowDC`, and `BeginPaint` hand out —
//! owns a real [`Surface`], sized from the window's client rectangle at
//! acquire time. The surface belongs to the *window*, not the DC record:
//! every DC acquired for a window (paint sessions included) draws into the
//! same surface, which lives until the window is destroyed. `TextOut` inks
//! glyph coverage into it and the present path composites it onto the
//! screen; this is what makes a guest's `BeginPaint → TextOut → EndPaint`
//! visible.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use crate::objects::{Bitmap, DeviceContext, GdiObject};
use crate::surface::Surface;

/// Base of the single GDI/device-context handle space.
pub const GDI_HANDLE_BASE: usize = 0x10000;

/// The background a fresh window-DC surface starts on: the opaque white
/// (`COLOR_WINDOW` system color) that the native path clears the client
/// area to.
pub const COLOR_WINDOW: u32 = 0xFFFF_FFFF;

/// The state of the Device Context module: the DC table, the GDI object
/// table, and the one allocator feeding both.
///
/// Owned by the process-wide adapter in [`crate::global`] today; a session
/// (roadmap R10) will own one per guest run. Tests construct a fresh state
/// per test instead.
pub struct GdiState {
    pub(crate) dcs: HashMap<usize, DeviceContext>,
    pub(crate) objects: HashMap<usize, GdiObject>,
    pub(crate) stock_objects: HashMap<i32, usize>,
    /// The surface every window device context draws into, keyed by the raw
    /// window handle from the window registry (issue #3).
    pub(crate) window_surfaces: HashMap<usize, Surface>,
    next_handle: usize,
}

impl Default for GdiState {
    fn default() -> Self {
        Self {
            dcs: HashMap::new(),
            objects: HashMap::new(),
            stock_objects: HashMap::new(),
            window_surfaces: HashMap::new(),
            next_handle: GDI_HANDLE_BASE,
        }
    }
}

impl GdiState {
    /// Allocates the next handle in the single GDI/device-context space.
    pub(crate) fn alloc_handle(&mut self) -> usize {
        let handle = self.next_handle;
        self.next_handle = self.next_handle.saturating_add(1);
        handle
    }

    /// Ensures the window `hwnd` has a surface sized from its client
    /// rectangle (`width`/`height` come from user32, which owns the window's
    /// geometry). A resize at acquire time replaces the surface: content is
    /// not preserved across a client-area resize, matching this runtime's
    /// coalesced whole-window repaint.
    ///
    /// Returns `false` when the dimensions are not usable for a surface.
    pub(crate) fn ensure_window_surface(&mut self, hwnd: usize, width: i32, height: i32) -> bool {
        let (Ok(width), Ok(height)) = (usize::try_from(width), usize::try_from(height)) else {
            return false;
        };
        if let Some(surface) = self.window_surfaces.get(&hwnd)
            && surface.width() == width
            && surface.height() == height
        {
            return true;
        }

        let Some(mut surface) = Surface::new(
            width.try_into().unwrap_or(i32::MAX),
            height.try_into().unwrap_or(i32::MAX),
        ) else {
            return false;
        };
        // The client area a window DC starts on is painted with the
        // `COLOR_WINDOW` background, the opaque white the native path
        // clears to.
        surface.fill(COLOR_WINDOW);
        self.window_surfaces.insert(hwnd, surface);
        true
    }

    /// The surface a window's device contexts draw into, once
    /// [`Self::ensure_window_surface`] has run for the window.
    pub fn window_surface(&self, hwnd: usize) -> Option<&Surface> {
        self.window_surfaces.get(&hwnd)
    }

    /// Discards the window's surface when its window is destroyed.
    pub fn release_window_surface(&mut self, hwnd: usize) {
        self.window_surfaces.remove(&hwnd);
    }
}

// Owner: the run's session state bundle — the one GDI/device-context handle
// space the module header names, shared across host and provider images
// through the single accessor seam below (issue #91, roadmap R10d;
// docs/singleton-inventory.md).

/// The one [`GdiState`] the active session's run reaches through the
/// accessor seam below. While a session owns the run, the seam answers
/// from the run's bundle cell. Where no session bundle is installed — in
/// unit tests and statically linked tools — this image keeps its own
/// private bundle's cell instead, the fallback
/// [`state_cell`](rine_types::session_state::state_cell) documents.
///
/// The loader dlopens each reimplemented DLL as its own shared object, so a
/// plain static would give every DLL image a private copy — and `GetDC`
/// handles from the user32 image would not be recognized by the gdi32
/// image. The host binaries (rine, rine32) link with `--export-dynamic` and
/// export a `rine_gdi_state_acquire` accessor; every provider image
/// resolves its state through that symbol, so host and providers share one
/// DC table and one handle allocator — one accessor cell across the plugin
/// boundary, now answering from the session's bundle (issue #91, roadmap
/// R10d). Without the symbol (unit tests, statically linked tools) this
/// image keeps its own state instead.
///
/// The accessor must point at a [`GdiState`] built by the same build of this
/// crate. The workspace always builds the host and every provider together,
/// so their layouts agree — the same guarantee the dynamic-provider
/// descriptor ABI relies on.
pub fn host_gdi_state_cell() -> &'static Mutex<GdiState> {
    rine_types::session_state::state_cell(|| Mutex::new(GdiState::default()))
}

fn gdi_state() -> &'static Mutex<GdiState> {
    // Owner: this image's resolved pointer to the host's
    // `rine_gdi_state_acquire` accessor — the accessor seam over the owner
    // cell, not a state row; already threaded. The cell address itself is
    // *not* cached: the accessor is called on each use, so the answer
    // follows the installed session.
    if let Some(acquire) = host_gdi_state_accessor() {
        let cell = acquire();
        if !cell.is_null() {
            // SAFETY: the accessor hands out the address of a cell its
            // owner keeps alive while installed, and an installed cell
            // lives until the owning session retires it.
            return unsafe { &*cell };
        }
    }
    host_gdi_state_cell()
}

/// This image's resolved pointer to the host's `rine_gdi_state_acquire`
/// accessor (issue #2) — resolved once, called on each use so the cell the
/// provider reads follows the installed session (issue #91, roadmap R10d).
fn host_gdi_state_accessor() -> Option<extern "C" fn() -> *const Mutex<GdiState>> {
    static LOCATED: OnceLock<Option<extern "C" fn() -> *const Mutex<GdiState>>> = OnceLock::new();
    *LOCATED.get_or_init(locate_host_gdi_state)
}

#[cfg(unix)]
fn locate_host_gdi_state() -> Option<extern "C" fn() -> *const Mutex<GdiState>> {
    let symbol = std::ffi::CString::new("rine_gdi_state_acquire").ok()?;
    // SAFETY: `symbol` is a valid NUL-terminated C string; a null return is
    // the ordinary "no host accessor here" answer.
    let found = unsafe { libc::dlsym(libc::RTLD_DEFAULT, symbol.as_ptr()) };
    if found.is_null() {
        tracing::warn!(
            "no host `rine_gdi_state_acquire` accessor in global symbol scope; \
             this image keeps a private GDI state (expected only in unit tests \
             or statically linked tools)"
        );
        return None;
    }
    // SAFETY: the host-export contract above pins the accessor's signature.
    let acquire: extern "C" fn() -> *const Mutex<GdiState> = unsafe { std::mem::transmute(found) };
    Some(acquire)
}

#[cfg(not(unix))]
fn locate_host_gdi_state() -> Option<extern "C" fn() -> *const Mutex<GdiState>> {
    None
}

/// Process-global adapter entry: runs `f` against the shared [`GdiState`].
pub(crate) fn with_gdi_state<R>(f: impl FnOnce(&mut GdiState) -> R) -> R {
    let mut state = gdi_state().lock().unwrap();
    f(&mut state)
}

pub(crate) fn object_selected_by_any_dc(state: &GdiState, object: usize) -> bool {
    state.dcs.values().any(|dc| {
        dc.selected_bitmap == Some(object)
            || dc.selected_brush == Some(object)
            || dc.selected_pen == Some(object)
            || dc.selected_font == Some(object)
    })
}

pub(crate) fn with_selected_bitmap_mut<R>(
    state: &mut GdiState,
    dc_handle: usize,
    f: impl FnOnce(&mut Bitmap) -> R,
) -> Option<R> {
    let dc = state.dcs.get(&dc_handle)?;
    let bitmap_handle = dc.selected_bitmap?;
    let object = state.objects.get_mut(&bitmap_handle)?;
    let GdiObject::Bitmap(bitmap) = object else {
        return None;
    };
    Some(f(bitmap))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::DeviceContext;

    #[test]
    fn object_not_selected_when_no_dcs() {
        let state = GdiState::default();
        assert!(!object_selected_by_any_dc(&state, 0x10001));
    }

    #[test]
    fn object_selected_as_bitmap() {
        let mut state = GdiState::default();
        let dc_handle = 1;
        let obj_handle = 42;
        state.dcs.insert(
            dc_handle,
            DeviceContext {
                selected_bitmap: Some(obj_handle),
                ..Default::default()
            },
        );
        assert!(object_selected_by_any_dc(&state, obj_handle));
    }

    #[test]
    fn object_selected_as_brush() {
        let mut state = GdiState::default();
        let dc_handle = 1;
        let obj_handle = 42;
        state.dcs.insert(
            dc_handle,
            DeviceContext {
                selected_brush: Some(obj_handle),
                ..Default::default()
            },
        );
        assert!(object_selected_by_any_dc(&state, obj_handle));
    }

    #[test]
    fn object_selected_as_pen() {
        let mut state = GdiState::default();
        let dc_handle = 1;
        let obj_handle = 42;
        state.dcs.insert(
            dc_handle,
            DeviceContext {
                selected_pen: Some(obj_handle),
                ..Default::default()
            },
        );
        assert!(object_selected_by_any_dc(&state, obj_handle));
    }

    #[test]
    fn object_selected_as_font() {
        let mut state = GdiState::default();
        let dc_handle = 1;
        let obj_handle = 42;
        state.dcs.insert(
            dc_handle,
            DeviceContext {
                selected_font: Some(obj_handle),
                ..Default::default()
            },
        );
        assert!(object_selected_by_any_dc(&state, obj_handle));
    }

    #[test]
    fn object_selected_in_one_of_many_dcs() {
        let mut state = GdiState::default();
        let obj_handle = 99;
        state.dcs.insert(1, DeviceContext::default());
        state.dcs.insert(
            2,
            DeviceContext {
                selected_bitmap: Some(obj_handle),
                ..Default::default()
            },
        );
        state.dcs.insert(3, DeviceContext::default());
        assert!(object_selected_by_any_dc(&state, obj_handle));
    }

    #[test]
    fn object_not_selected_when_different_handle() {
        let mut state = GdiState::default();
        state.dcs.insert(
            1,
            DeviceContext {
                selected_bitmap: Some(10),
                ..Default::default()
            },
        );
        assert!(!object_selected_by_any_dc(&state, 99));
    }

    #[test]
    fn with_selected_bitmap_mut_returns_none_for_missing_dc() {
        let mut state = GdiState::default();
        let result = with_selected_bitmap_mut(&mut state, 999, |_| 42);
        assert!(result.is_none());
    }

    #[test]
    fn with_selected_bitmap_mut_returns_none_when_no_bitmap_selected() {
        let mut state = GdiState::default();
        state.dcs.insert(1, DeviceContext::default());
        let result = with_selected_bitmap_mut(&mut state, 1, |_| 42);
        assert!(result.is_none());
    }

    #[test]
    fn with_selected_bitmap_mut_returns_none_for_missing_object() {
        let mut state = GdiState::default();
        state.dcs.insert(
            1,
            DeviceContext {
                selected_bitmap: Some(100),
                ..Default::default()
            },
        );
        let result = with_selected_bitmap_mut(&mut state, 1, |_| 42);
        assert!(result.is_none());
    }

    #[test]
    fn with_selected_bitmap_mut_mutates_bitmap() {
        let mut state = GdiState::default();
        let obj_handle = 100;
        state.dcs.insert(
            1,
            DeviceContext {
                selected_bitmap: Some(obj_handle),
                ..Default::default()
            },
        );
        state
            .objects
            .insert(obj_handle, GdiObject::Bitmap(Bitmap::new(2, 2).unwrap()));

        let pixel_count = with_selected_bitmap_mut(&mut state, 1, |bmp| {
            bmp.pixels[0] = 0xFF0000;
            bmp.pixels.len()
        })
        .unwrap();
        assert_eq!(pixel_count, 4);

        let updated = match state.objects.get(&obj_handle).unwrap() {
            GdiObject::Bitmap(b) => b,
            _ => panic!("not a bitmap"),
        };
        assert_eq!(updated.pixels[0], 0xFF0000);
    }

    #[test]
    fn object_selected_does_not_panic_with_empty_state() {
        let state = GdiState::default();
        assert!(!object_selected_by_any_dc(&state, 0));
    }
}
