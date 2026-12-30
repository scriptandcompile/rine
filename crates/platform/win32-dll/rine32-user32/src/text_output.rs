use rine_common_user32 as common;
use rine_types::strings::LPCSTR;

/// Draws text with embedded tabs, expanding them at the caller's tab stops.
///
/// # Arguments
/// * `_hdc`: A handle to the device context to draw on.
/// * `_x`: The logical x coordinate to start drawing at.
/// * `_y`: The logical y coordinate to start drawing at.
/// * `_text`: The text to draw, tabs included.
/// * `_count`: The length of `_text` in characters.
/// * `_num_tab_stops`: The number of entries in `_tab_stops`.
/// * `_tab_stops`: The tab stops, in logical units from `_tab_origin`.
/// * `_tab_origin`: The x coordinate the tab stops are measured from.
///
/// # Returns
/// The width of the drawn text, in logical units; `-1` on failure.
/// This stub answers -1.
///
/// # Safety
/// The caller must pass a device context handle of the run, a readable string
/// of `_count` characters, and, for a non-zero tab count, a readable array of
/// `_num_tab_stops` tab stops. The stub reads none.
///
/// # Notes
/// Missing implementation features:
/// - The run draws a window's text through the GDI text seam and never
///   expands a caller's own tab stops, so the entry answers -1 rather than
///   drawing text the guest cannot measure afterwards.
#[rine_dlls::stubbed]
#[allow(non_snake_case, clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn TabbedTextOutA(
    _hdc: usize,
    _x: i32,
    _y: i32,
    _text: LPCSTR,
    _count: i32,
    _num_tab_stops: i32,
    _tab_stops: *const i32,
    _tab_origin: i32,
) -> i32 {
    common::tabbed_text_out(
        _hdc,
        _x,
        _y,
        _text,
        _count,
        _num_tab_stops,
        _tab_stops,
        _tab_origin,
    )
}
