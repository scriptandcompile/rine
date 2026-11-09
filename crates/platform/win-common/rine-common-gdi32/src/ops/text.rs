use super::*;

/// Draws the specified text string at the given coordinates in the device context identified by `hdc`.
/// # Arguments
/// * `hdc`: A handle to the device context in which to draw the text. This DC must have a bitmap selected into it.
/// * `x`: The x-coordinate of the reference point for the text. The interpretation of this coordinate depends on the current mapping mode of the DC.
/// * `y`: The y-coordinate of the reference point for the text. The interpretation of this coordinate depends on the current mapping mode of the DC.
/// * `text`: The text string to be drawn.
///
/// # Safety
/// The caller must ensure that `hdc` is a valid device context handle that belongs to this runtime and has a bitmap selected into it.
/// The caller is responsible for ensuring that the coordinates and text are appropriate for the current mapping mode and selected bitmap
/// to avoid unexpected results.
///
/// # Returns
/// Returns `BOOL::TRUE` if the text was successfully drawn,
/// or `BOOL::FALSE` if the `hdc` was invalid or if no bitmap was selected into the DC.
pub fn text_out(state: &mut GdiState, hdc: usize, x: i32, y: i32, text: &str) -> BOOL {
    if with_selected_bitmap_mut(state, hdc, |bitmap| draw_text(bitmap, x, y, text)).is_none() {
        return BOOL::FALSE;
    }

    BOOL::TRUE
}

/// Computes the text extent using the software renderer's fixed pseudo-font metrics.
///
/// # Arguments
/// * `hdc`: A handle to the device context used for text measurement.
/// * `text`: The text to measure.
///
/// # Returns
/// The measured extent when `hdc` names a device context in the one table,
/// or `None` when the handle is unknown.
///
/// # Notes
/// This is the pseudo-glyph measurement behind `GetTextExtentPointA`. See
/// [`get_text_extent_point32`] for the measurement that honors the selected font.
pub fn get_text_extent_point(state: &GdiState, hdc: usize, text: &str) -> Option<Size> {
    if !state.dcs.contains_key(&hdc) {
        return None;
    }

    let glyph_count = text.chars().count() as i32;
    Some(Size {
        cx: glyph_count.saturating_mul(PSEUDO_GLYPH_WIDTH),
        cy: PSEUDO_GLYPH_HEIGHT,
    })
}

/// Writes a `Size` into guest memory from an extent measurement.
///
/// # Safety
/// The caller must ensure that `size` points to writable memory for a valid
/// `Size` structure, when non-null.
pub unsafe fn get_text_extent_point_a(
    state: &GdiState,
    hdc: usize,
    text: &str,
    size: *mut Size,
) -> BOOL {
    if size.is_null() {
        return BOOL::FALSE;
    }

    let Some(measured) = get_text_extent_point(state, hdc, text) else {
        return BOOL::FALSE;
    };

    unsafe {
        (*size).cx = measured.cx;
        (*size).cy = measured.cy;
    }

    BOOL::TRUE
}

/// Computes the extent of `text` using the metrics of the font currently
/// selected into the DC, falling back to the default UI font when the DC
/// has no font selected.
///
/// # Arguments
/// * `hdc`: A handle to a device context in the one DC table.
/// * `text`: The text to measure.
///
/// # Returns
/// The measured extent when `hdc` names a device context, or `None` when
/// the handle is unknown.
///
/// # Notes
/// Metrics come from the host face matched to the logical font request:
/// `cy` tracks the requested character height, `cx` sums advance widths.
/// Map-mode scaling, escapement rotation, and Windows GDI's exact font
/// mapper are not honored.
pub fn get_text_extent_point32(state: &GdiState, hdc: usize, text: &str) -> Option<Size> {
    let dc = state.dcs.get(&hdc)?;
    let font = dc
        .selected_font
        .and_then(|handle| match state.objects.get(&handle) {
            Some(GdiObject::Font(font)) => Some(font),
            _ => None,
        });

    Some(crate::fonts::measure_text(font, text))
}

/// Writes the selected-font extent of `text` into a `Size` in guest memory.
///
/// # Safety
/// The caller must ensure that `size` points to writable memory for a valid
/// `Size` structure, when non-null.
pub unsafe fn write_text_extent_point32(
    state: &GdiState,
    hdc: usize,
    text: &str,
    size: *mut Size,
) -> BOOL {
    if size.is_null() {
        return BOOL::FALSE;
    }

    let Some(measured) = get_text_extent_point32(state, hdc, text) else {
        return BOOL::FALSE;
    };

    unsafe {
        (*size).cx = measured.cx;
        (*size).cy = measured.cy;
    }

    BOOL::TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::GdiState;

    #[test]
    fn get_text_extent_point32_grows_with_selected_font_height() {
        let mut state = GdiState::default();
        unsafe {
            let dc = acquire_window_dc(&mut state, 0x111);
            let small = create_font(&mut state, -12, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, None);
            let large = create_font(&mut state, -36, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, None);
            select_object(&mut state, dc, small);

            let small_extent =
                get_text_extent_point32(&state, dc, "Hello").expect("window DC is measurable");
            select_object(&mut state, dc, large);
            let large_extent =
                get_text_extent_point32(&state, dc, "Hello").expect("window DC is measurable");

            // The metrics follow the CreateFont height parameter:
            // a 12px request measures near 12, and tripling the height
            // scales the extent proportionally. Bounds stay proportional
            // because the exact face depends on the host's fonts.
            assert!(
                (9..=17).contains(&small_extent.cy),
                "height -12 measured cy {}",
                small_extent.cy
            );
            assert!(
                (small_extent.cy * 2..=small_extent.cy * 4).contains(&large_extent.cy),
                "height -36 measured cy {}, expected near 3x {}",
                large_extent.cy,
                small_extent.cy
            );
            assert!(
                large_extent.cx >= small_extent.cx * 2,
                "{large_extent:?} should be much wider than {small_extent:?}"
            );
            assert!(
                large_extent.cx <= small_extent.cx * 4,
                "{large_extent:?} should scale proportionally from {small_extent:?}"
            );
            // The fixed pseudo-glyph constants (8x12 per char) never appear
            // once a real font is selected.
            assert!(
                (15..=50).contains(&small_extent.cx),
                "width of 'Hello' at 12px: {}",
                small_extent.cx
            );
        }
    }

    #[test]
    fn get_text_extent_point32_measures_an_unselected_dc_with_default_metrics() {
        let mut state = GdiState::default();
        unsafe {
            let dc = create_compatible_dc(&mut state, 0);
            let extent =
                get_text_extent_point32(&state, dc, "Hello").expect("memory DC is measurable");
            assert!(extent.cx > 0);
            assert!(extent.cy > 0);
        }
    }

    #[test]
    fn get_text_extent_point32_rejects_unknown_dcs() {
        let state = GdiState::default();
        assert!(get_text_extent_point32(&state, 0xDEADBEEF, "abc").is_none());
    }

    #[test]
    fn write_text_extent_point32_writes_measured_size_into_the_out_param() {
        let mut state = GdiState::default();
        unsafe {
            let dc = acquire_window_dc(&mut state, 0x222);
            let font = create_font(&mut state, -20, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, None);
            select_object(&mut state, dc, font);

            let mut size = Size::default();
            let result = write_text_extent_point32(&state, dc, "Hello", &mut size as *mut Size);

            assert_eq!(result, BOOL::TRUE);
            let measured = get_text_extent_point32(&state, dc, "Hello").expect("measurable");
            assert_eq!(size.cx, measured.cx);
            assert_eq!(size.cy, measured.cy);
        }
    }

    #[test]
    fn write_text_extent_point32_rejects_invalid_inputs() {
        let mut state = GdiState::default();
        unsafe {
            let dc = acquire_window_dc(&mut state, 0x333);
            let mut size = Size::default();

            assert_eq!(
                write_text_extent_point32(&state, 0xDEADBEEF, "abc", &mut size as *mut Size),
                BOOL::FALSE
            );
            assert_eq!(
                write_text_extent_point32(&state, dc, "abc", core::ptr::null_mut()),
                BOOL::FALSE
            );
        }
    }

    #[test]
    fn get_text_extent_point_a_reports_expected_dimensions() {
        let mut state = GdiState::default();
        unsafe {
            let dc = create_compatible_dc(&mut state, 0);
            let mut size = Size::default();

            let result = get_text_extent_point_a(&state, dc, "Hello", &mut size as *mut Size);

            assert_eq!(result, BOOL::TRUE);
            assert_eq!(size.cx, 5 * PSEUDO_GLYPH_WIDTH);
            assert_eq!(size.cy, PSEUDO_GLYPH_HEIGHT);
            assert_eq!(delete_dc(&mut state, dc), BOOL::TRUE);
        }
    }

    #[test]
    fn get_text_extent_point_a_rejects_invalid_inputs() {
        let mut state = GdiState::default();
        unsafe {
            let dc = create_compatible_dc(&mut state, 0);
            let mut size = Size::default();

            assert_eq!(
                get_text_extent_point_a(&state, 0xDEADBEEF, "abc", &mut size as *mut Size),
                BOOL::FALSE
            );
            assert_eq!(
                get_text_extent_point_a(&state, dc, "abc", core::ptr::null_mut()),
                BOOL::FALSE
            );
            assert_eq!(delete_dc(&mut state, dc), BOOL::TRUE);
        }
    }
}
