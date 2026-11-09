//! The Device Context module: one deep interface over device contexts (DCs)
//! and the GDI objects selected into them.
//!
//! Every DC — memory, window, and paint — lives in one table and takes its
//! handle from one allocator (`crate::state`, base `0x10000`).
//!
//! Modules:
//! - [`state`]: the received state — the DC table, the object table, and the
//!   one handle allocator.
//! - [`fonts`]: the font metrics behind `GetTextExtentPoint32`.
//! - [`ops`]: the module's operations, each taking the state as a received
//!   dependency. This is the seam hermetic unit tests build against.
//! - [`global`]: the process-global adapter keeping existing call sites
//!   compiling until per-session state (roadmap R10) lands.
//! - [`objects`]: the record types — DCs and GDI objects.
//! - [`text`]: the software renderer's pseudo-glyph raster.
//! - [`telemetry`]: developer events for handle lifetimes.

#![allow(unsafe_op_in_unsafe_fn)]

pub mod fonts;
pub mod global;
pub mod objects;
pub mod ops;
pub mod state;
pub mod telemetry;
pub mod text;

pub use global::{
    acquire_window_dc, bit_blt, create_compatible_bitmap, create_compatible_dc, create_font_a,
    create_font_w, create_pen, create_solid_brush, delete_dc, delete_object, get_logical_font_info,
    get_stock_object, get_text_extent_point_a, get_text_extent_point32, release_window_dc,
    select_object, set_bk_mode, set_map_mode, text_out,
};
pub use ops::{
    BLACK_BRUSH, BLACK_PEN, DC_BRUSH, DC_PEN, DKGRAY_BRUSH, GRAY_BRUSH, HOLLOW_BRUSH, LTGRAY_BRUSH,
    LogicalFontInfo, MM_ANISOTROPIC, MM_HIENGLISH, MM_HIMETRIC, MM_ISOTROPIC, MM_LOENGLISH,
    MM_LOMETRIC, MM_TEXT, MM_TWIPS, NULL_BRUSH, NULL_PEN, OPAQUE, SRCCOPY, TRANSPARENT,
    WHITE_BRUSH, WHITE_PEN,
};
pub use state::{GDI_HANDLE_BASE, GdiState, host_gdi_state_cell};
