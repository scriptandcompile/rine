//! The Device Context module: one deep interface over device contexts (DCs)
//! and the GDI objects selected into them.
//!
//! Every DC — memory, window, and paint — lives in one table and takes its
//! handle from one allocator (`crate::state`, base `0x10000`).
//!
//! Modules:
//! - [`state`]: the received state — the DC table, the object table, and the
//!   one handle allocator.
//! - [`fonts`]: the one text renderer — the face behind both
//!   `GetTextExtentPoint32`'s extents and `TextOut`'s glyph coverage, the
//!   font linking that resolves a logical font's name, pitch, and weight
//!   onto it, and the line metrics a control measures its rows with.
//! - [`ops`]: the module's operations, each taking the state as a received
//!   dependency. This is the seam hermetic unit tests build against.
//! - [`global`]: the process-global adapter keeping existing call sites
//!   compiling until per-session state (roadmap R10) lands.
//! - [`objects`]: the record types — DCs and GDI objects.
//! - [`surface`]: the pixel surfaces drawing operations write into.
//! - [`telemetry`]: developer events for handle lifetimes.

#![allow(unsafe_op_in_unsafe_fn)]

pub mod fonts;
pub mod global;
pub mod objects;
pub mod ops;
pub mod state;
pub mod surface;
pub mod telemetry;

pub use global::{
    acquire_window_dc, bit_blt, blit_window_surface, create_compatible_bitmap,
    create_compatible_dc, create_font_a, create_font_w, create_pen, create_solid_brush, delete_dc,
    delete_object, ensure_window_surface, fill_window_surface, frame_window_surface,
    get_logical_font_info, get_stock_object, get_text_charset, get_text_extent_point_a,
    get_text_extent_point32, get_text_metrics_a, release_window_dc, release_window_device_contexts,
    release_window_surface, select_object, set_bk_mode, set_map_mode, text_on_window_surface,
    text_out, window_surface_pixels,
};
pub use ops::{
    BLACK_BRUSH, BLACK_PEN, DC_BRUSH, DC_PEN, DKGRAY_BRUSH, GRAY_BRUSH, HOLLOW_BRUSH, LTGRAY_BRUSH,
    LogicalFontInfo, MM_ANISOTROPIC, MM_HIENGLISH, MM_HIMETRIC, MM_ISOTROPIC, MM_LOENGLISH,
    MM_LOMETRIC, MM_TEXT, MM_TWIPS, NULL_BRUSH, NULL_PEN, OPAQUE, SRCCOPY, TRANSPARENT,
    WHITE_BRUSH, WHITE_PEN, abort_doc, create_dc_a, end_doc, end_page, get_device_caps,
    get_text_metrics, lp_to_dp, set_abort_proc, set_viewport_ext_ex, set_window_ext_ex, start_doc,
    start_page,
};
pub use state::{GDI_HANDLE_BASE, GdiState, host_gdi_state_cell};
