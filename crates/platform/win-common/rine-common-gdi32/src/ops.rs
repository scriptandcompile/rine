use rine_types::errors::BOOL;
use rine_types::strings::{LPCSTR, LPCWSTR};
use rine_types::windows::{Rect, Size, TextMetricA};

use crate::fonts::TextRender;
use crate::objects::{Bitmap, Brush, DcKind, DeviceContext, Font, GdiObject, Pen};
use crate::state::{GdiState, object_selected_by_any_dc, with_selected_bitmap_mut};
use crate::telemetry::{notify_bitmap_alloc, notify_bitmap_free};

mod constants;
mod dc_setup;
mod drawing;
mod object_ops;
mod print_job;
mod text;

pub(crate) use constants::bitmap_bytes;
pub use constants::{
    ANSI_FIXED_FONT, ANSI_VAR_FONT, BLACK_BRUSH, BLACK_PEN, BLACKNESS, BLACKNESS_W32API, DC_BRUSH,
    DC_PEN, DEFAULT_GUI_FONT, DEVICE_DEFAULT_FONT, DITHER, DITHER_EXTEND, DKGRAY_BRUSH, DSTINVERT,
    GRAY_BRUSH, HOLLOW_BRUSH, LTGRAY_BRUSH, MERGECOPY, MERGEPAINT, MERGEPAINT_W32API,
    MM_ANISOTROPIC, MM_HIENGLISH, MM_HIMETRIC, MM_ISOTROPIC, MM_LOENGLISH, MM_LOMETRIC, MM_TEXT,
    MM_TWIPS, NOTSRCCOPY, NOTSRCERASE, NULL_BRUSH, NULL_PEN, OEM_FIXED_FONT, OPAQUE, PATCOPY,
    PATINVERT, PATPAINT, PS_DASH, PS_DASHDOT, PS_DASHDOTDOT, PS_DOT, PS_NULL, PS_SOLID, SRCAND,
    SRCCOPY, SRCCOPY_W32API, SRCERASE, SRCERASE_W32API, SRCINVERT, SRCPAINT, SYSTEM_FIXED_FONT,
    SYSTEM_FONT, TRANSPARENT, WHITE_BRUSH, WHITE_PEN, WHITENESS,
};
use constants::{is_valid_bk_mode, is_valid_map_mode, stock_object_for_index};

pub use dc_setup::{
    create_dc_a, get_device_caps, lp_to_dp, set_abort_proc, set_viewport_ext_ex, set_window_ext_ex,
};
pub use drawing::{
    bit_blt, blit_window_surface, ensure_window_surface, fill_window_surface, frame_dc,
    frame_window_surface, release_window_surface, text_on_window_surface, window_surface_pixels,
};
pub use object_ops::{
    LogicalFontInfo, acquire_window_dc, create_compatible_bitmap, create_compatible_dc,
    create_font, create_font_a, create_font_w, create_pen, create_solid_brush, delete_dc,
    delete_object, get_logical_font_info, get_stock_object, get_text_charset, release_window_dc,
    release_window_device_contexts, select_object, set_bk_mode, set_map_mode,
};
pub use print_job::{abort_doc, end_doc, end_page, start_doc, start_page};
pub use text::{
    get_text_extent_point, get_text_extent_point_a, get_text_extent_point32, get_text_metrics,
    text_out, write_text_extent_point32, write_text_metrics,
};
