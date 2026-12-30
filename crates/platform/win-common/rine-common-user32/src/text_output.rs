//! Text output entries that draw with tab stops, as the menu and list drawing
//! of a guest app climb through them.
//!
//! The run draws a window's text through the GDI text seam on the screen
//! surface; a tabbed draw with caller-supplied tab positions is not mounted,
//! so the entry answers its documented failure value.

use rine_types::strings::LPCSTR;

/// Draws text with embedded tabs, expanding them at the caller's tab stops
/// (`TabbedTextOutA`).
///
/// # Arguments
/// * `hdc` - A handle to the device context to draw on.
/// * `x` - The logical x coordinate to start drawing at.
/// * `y` - The logical y coordinate to start drawing at.
/// * `text` - The text to draw, tabs included.
/// * `count` - The length of `text` in characters.
/// * `num_tab_stops` - The number of entries in `tab_stops`.
/// * `tab_stops` - The tab stops, in logical units from the tab origin.
/// * `tab_origin` - The x coordinate the tab stops are measured from.
///
/// # Returns
/// The width of the drawn text, or -1 when the draw is not mounted.
///
/// # Notes
/// Missing implementation features:
/// - The run draws a window's text through the GDI text seam and never
///   expands a caller's own tab stops, so the entry answers -1 rather than
///   drawing text the guest cannot measure afterwards.
#[allow(clippy::too_many_arguments)]
pub fn tabbed_text_out(
    hdc: usize,
    x: i32,
    y: i32,
    text: LPCSTR,
    count: i32,
    num_tab_stops: i32,
    tab_stops: *const i32,
    tab_origin: i32,
) -> i32 {
    let _ = (hdc, x, y, text, count, num_tab_stops, tab_stops, tab_origin);
    -1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_unmounted_tabbed_draw_answers_the_failure_value() {
        assert_eq!(
            tabbed_text_out(0, 0, 0, LPCSTR::NULL, 0, 0, core::ptr::null(), 0),
            -1
        );
    }
}
