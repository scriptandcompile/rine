use super::*;
use rine_types::errors::{ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER};
use rine_types::last_error::set_last_error;

/// The Device Context module's text drawing: `TextOut` inks the selected
/// font's glyph coverage into the DC's drawing target — the window's own
/// surface for a window DC, the selected bitmap for a memory DC.
///
/// # Arguments
/// * `hdc`: A handle to the device context in which to draw the text. A
///   window DC draws its window's surface; a memory DC requires a bitmap
///   selected into it.
/// * `x`: The x-coordinate of the reference point for the text. The interpretation of this coordinate depends on the current mapping mode of the DC.
/// * `y`: The y-coordinate of the reference point for the text. The interpretation of this coordinate depends on the current mapping mode of the DC.
/// * `text`: The text string to be drawn.
///
/// # Returns
/// Returns `BOOL::TRUE` when the renderer resolved a face and the glyph
/// coverage was handed to the DC's drawing surface, or `BOOL::FALSE` when
/// `hdc` is not a device context, a memory DC has no bitmap selected, or the
/// host has no face matching the selected font — there is nothing inked to
/// report, so the call fails rather than claiming an empty success.
pub fn text_out(state: &mut GdiState, hdc: usize, x: i32, y: i32, text: &str) -> BOOL {
    let Some(dc) = state.dcs.get(&hdc) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return BOOL::FALSE;
    };
    // DcKind is Copy: the kind decides before `state` is borrowed mutably.
    let kind = dc.kind;
    let render = selected_text_render(state, hdc);

    match kind {
        DcKind::Memory => {
            // A memory DC without a bitmap selected cannot be drawn into:
            // Windows reports the call as failing.
            if with_selected_bitmap_mut(state, hdc, |bitmap| {
                drawing::draw_glyphs_on(bitmap, x, y, text, &render)
            }) != Some(true)
            {
                return BOOL::FALSE;
            }
            BOOL::TRUE
        }
        DcKind::Window { hwnd } => {
            let Some(surface) = state.window_surfaces.get_mut(&hwnd) else {
                return BOOL::FALSE;
            };
            if !drawing::draw_glyphs_on(surface, x, y, text, &render) {
                return BOOL::FALSE;
            }
            BOOL::TRUE
        }
    }
}

/// The font object selected into `hdc`'s device context, or `None` when
/// the DC has no font selected. [`selected_text_render`] answers that
/// case with [`TextRender::default_ui`].
pub(super) fn selected_font(state: &GdiState, hdc: usize) -> Option<&Font> {
    state
        .dcs
        .get(&hdc)
        .and_then(|dc| dc.selected_font)
        .and_then(|handle| state.objects.get(&handle))
        .and_then(|object| match object {
            GdiObject::Font(font) => Some(font),
            _ => None,
        })
}

/// The renderer parameters for the logical font selected into `hdc`, or the
/// default UI renderer when no font is selected (the font mapper's default
/// on Windows).
fn selected_text_render(state: &GdiState, hdc: usize) -> TextRender {
    match selected_font(state, hdc) {
        Some(font) => TextRender::from_gdi_font(font),
        None => TextRender::default_ui(),
    }
}

/// A `CreateFont*` `BOOL` flag answered as a `TEXTMETRICA` `BYTE` flag.
const fn byte_flag(value: u32) -> u8 {
    (value != 0) as u8
}

/// Computes the text extent using the same font renderer [`text_out`]
/// inks glyph coverage with: the extents and the rendered glyphs come from
/// one renderer.
///
/// # Arguments
/// * `hdc`: A handle to the device context used for text measurement.
/// * `text`: The text to measure.
///
/// # Returns
/// The measured extent when `hdc` names a device context in the one table,
/// or `None` when the handle is unknown.
pub fn get_text_extent_point(state: &GdiState, hdc: usize, text: &str) -> Option<Size> {
    if !state.dcs.contains_key(&hdc) {
        return None;
    }

    Some(crate::fonts::measure_text(
        &selected_text_render(state, hdc),
        text,
    ))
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
        set_last_error(ERROR_INVALID_PARAMETER);
        return BOOL::FALSE;
    }

    let Some(measured) = get_text_extent_point(state, hdc, text) else {
        set_last_error(ERROR_INVALID_HANDLE);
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
/// mapper are not honored. This is the same renderer [`text_out`] inks
/// with: the inked glyphs sit inside the reported extent.
pub fn get_text_extent_point32(state: &GdiState, hdc: usize, text: &str) -> Option<Size> {
    if !state.dcs.contains_key(&hdc) {
        return None;
    }

    Some(crate::fonts::measure_text(
        &selected_text_render(state, hdc),
        text,
    ))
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
        set_last_error(ERROR_INVALID_PARAMETER);
        return BOOL::FALSE;
    }

    let Some(measured) = get_text_extent_point32(state, hdc, text) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return BOOL::FALSE;
    };

    unsafe {
        (*size).cx = measured.cx;
        (*size).cy = measured.cy;
    }

    BOOL::TRUE
}

/// Composes the `TEXTMETRICA` block `GetTextMetricsA` writes from the
/// same face [`text_out`] and the extents measure: the device context's
/// own face answer for a selected font, and the default UI face when no
/// font is selected — where Windows' font mapper answers the default
/// face too.
///
/// # Arguments
/// * `hdc`: A handle to a device context in the one DC table.
///
/// # Returns
/// The whole block when `hdc` names a device context, or `None` when the
/// handle is unknown. The block is never a partial write: the fields this
/// slice cannot answer yet carry the record's own values, so a guest
/// reading the box sees a consistent record, never uninitialized memory.
///
/// # Notes
/// The measured half — height, ascent, descent, internal leading, and the
/// average and widest glyph advances — comes from
/// [`crate::fonts::text_metrics`]: `tmAveCharWidth` is the face's `'n'`
/// advance, `tmMaxCharWidth` its widest advance at the requested height,
/// measured from the advances the layout walk sums. Fixed values answer
/// `tmFirstChar` 0x20, `tmLastChar` 0xFF, `tmDefaultChar` and
/// `tmBreakChar` a space, `tmOverhang` 0, `tmDigitizedAspectX`/
/// `tmDigitizedAspectY` 1, and `tmExternalLeading` 0. The flag fields —
/// weight, italic, underlined, struck out, pitch and family, charset —
/// echo the record the guest passed to `CreateFont*` and selected into
/// the device context, carried as the guest asked for them. A device
/// context with no font selected answers their zero values, consistent
/// with the default UI fallback the text entries already use.
pub fn get_text_metrics(state: &GdiState, hdc: usize) -> Option<TextMetricA> {
    if !state.dcs.contains_key(&hdc) {
        return None;
    }

    let metrics = crate::fonts::text_metrics(&selected_text_render(state, hdc));
    let record = selected_font(state, hdc);
    Some(TextMetricA {
        tm_height: metrics.height,
        tm_ascent: metrics.ascent,
        tm_descent: metrics.descent,
        tm_internal_leading: metrics.leading,
        tm_external_leading: 0,
        tm_ave_char_width: metrics.average_char_width,
        tm_max_char_width: metrics.max_char_width,
        tm_weight: record.map_or(0, |font| font.weight),
        tm_overhang: 0,
        tm_digitized_aspect_x: 1,
        tm_digitized_aspect_y: 1,
        tm_first_char: b' ',
        tm_last_char: 0xFF,
        tm_default_char: b' ',
        tm_break_char: b' ',
        tm_italic: record.map_or(0, |font| byte_flag(font.italic)),
        tm_underlined: record.map_or(0, |font| byte_flag(font.underline)),
        tm_struck_out: record.map_or(0, |font| byte_flag(font.strike_out)),
        tm_pitch_and_family: record.map_or(0, |font| (font.pitch_and_family & 0xFF) as u8),
        tm_char_set: record.map_or(0, |font| (font.char_set & 0xFF) as u8),
    })
}

/// Writes the `TEXTMETRICA` block into guest memory from the DC's face
/// answer.
///
/// # Safety
/// The caller must ensure that `text_metric` points to writable memory for
/// a valid `TextMetricA` block, when non-null.
pub unsafe fn write_text_metrics(
    state: &GdiState,
    hdc: usize,
    text_metric: *mut TextMetricA,
) -> BOOL {
    if text_metric.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return BOOL::FALSE;
    }

    let Some(metrics) = get_text_metrics(state, hdc) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return BOOL::FALSE;
    };

    unsafe {
        (*text_metric) = metrics;
    }

    BOOL::TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::GdiState;

    #[test]
    fn get_text_metrics_answers_the_default_ui_face_for_an_unselected_dc() {
        // A device context that has never had a font selected still
        // answers metrics: the default UI face, the same fallback the
        // extent entries and `text_out` ink with.
        let mut state = GdiState::default();
        unsafe {
            let dc = create_compatible_dc(&mut state, 0);
            let metrics = get_text_metrics(&state, dc).expect("memory DC answers metrics");

            assert!(metrics.tm_height > 0, "tmHeight {}", metrics.tm_height);
            assert!(metrics.tm_ascent > 0);
            assert!(metrics.tm_descent >= 0);
            assert!(metrics.tm_ave_char_width > 0);
            assert!(metrics.tm_max_char_width >= metrics.tm_ave_char_width);
            // Notepad splits its caret on the block's line-height: the
            // ascent, descent and internal leading must add to tmHeight.
            assert_eq!(
                metrics.tm_height,
                metrics.tm_ascent + metrics.tm_descent + metrics.tm_internal_leading,
                "tmHeight {} does not split into ascent {} + descent {} + leading {}",
                metrics.tm_height,
                metrics.tm_ascent,
                metrics.tm_descent,
                metrics.tm_internal_leading,
            );

            // A DC with no font selected answers zero flags, the same
            // default UI fallback the text entries already use.
            assert_eq!(metrics.tm_weight, 0);
            assert_eq!(metrics.tm_italic, 0);
            assert_eq!(metrics.tm_underlined, 0);
            assert_eq!(metrics.tm_struck_out, 0);
            assert_eq!(metrics.tm_pitch_and_family, 0);
            assert_eq!(metrics.tm_char_set, 0);

            // The record's own values, never uninitialized memory.
            assert_eq!(metrics.tm_first_char, b' ');
            assert_eq!(metrics.tm_last_char, 0xFF);
            assert_eq!(metrics.tm_default_char, b' ');
            assert_eq!(metrics.tm_break_char, b' ');
            assert_eq!(metrics.tm_overhang, 0);
            assert_eq!(metrics.tm_digitized_aspect_x, 1);
            assert_eq!(metrics.tm_digitized_aspect_y, 1);
            assert_eq!(metrics.tm_external_leading, 0);
        }
    }

    #[test]
    fn get_text_metrics_follows_the_selected_font_and_the_extent_renderer() {
        // One face answers all three halves: the metrics height agrees with
        // the extent cy the same renderer measures for an empty string.
        let mut state = GdiState::default();
        unsafe {
            let dc = acquire_window_dc(&mut state, 0x111, 60, 40);
            let font = create_font(&mut state, -20, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, None);
            select_object(&mut state, dc, font);

            let metrics = get_text_metrics(&state, dc).expect("window DC answers metrics");
            let extent = get_text_extent_point32(&state, dc, "").expect("measurable");
            assert!(metrics.tm_height > 0);
            assert!(
                metrics.tm_ave_char_width > 0,
                "the selected font averages a width"
            );
            assert_eq!(
                metrics.tm_height, extent.cy,
                "metrics height and extent cy disagree on one face"
            );
        }
    }

    #[test]
    fn get_text_metrics_flag_fields_echo_the_selected_font_record() {
        // The flag half comes from the record the guest itself passed to
        // `CreateFont*` and selected into the device context — a guest
        // that asks for a bold, italic, underlined, fixed-pitch font
        // reads its own choices back, not the resolved face's guesses.
        let mut state = GdiState::default();
        unsafe {
            let dc = acquire_window_dc(&mut state, 0x111, 60, 40);
            let font = create_font(
                &mut state, -16, 0, 0, 0, 700, 1, 1, 1, 1, 0, 0, 0, 0x0031, None,
            );
            select_object(&mut state, dc, font);

            let metrics = get_text_metrics(&state, dc).expect("window DC answers metrics");
            assert_eq!(metrics.tm_weight, 700, "tmWeight echoes FW_BOLD");
            assert_eq!(metrics.tm_italic, 1);
            assert_eq!(metrics.tm_underlined, 1);
            assert_eq!(metrics.tm_struck_out, 1);
            assert_eq!(metrics.tm_pitch_and_family, 0x31, "FF_MODERN | FIXED_PITCH");
            assert_eq!(metrics.tm_char_set, 1);

            // The record travels with the handle the guest selected: a
            // second request with different flags answers its own record,
            // and the measured half keeps its own source.
            let other = create_font(&mut state, -16, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0, None);
            select_object(&mut state, dc, other);
            let metrics = get_text_metrics(&state, dc).expect("window DC answers metrics");
            assert_eq!(metrics.tm_weight, 400);
            assert_eq!(metrics.tm_italic, 0);
            assert_eq!(metrics.tm_pitch_and_family, 0);
            assert_eq!(metrics.tm_char_set, 0);
            assert!(metrics.tm_height > 0);
        }
    }

    #[test]
    fn get_text_metrics_grows_with_selected_font_height() {
        // The face-measured `TEXTMETRICA` fields ride the face's own
        // advances and line metrics at the requested height, like the
        // extent-height test above.
        let mut state = GdiState::default();
        unsafe {
            let dc = acquire_window_dc(&mut state, 0x111, 60, 40);
            let small = create_font(&mut state, -12, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, None);
            let large = create_font(&mut state, -36, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, None);
            select_object(&mut state, dc, small);
            let small_metrics = get_text_metrics(&state, dc).expect("window DC answers metrics");
            select_object(&mut state, dc, large);
            let large_metrics = get_text_metrics(&state, dc).expect("window DC answers metrics");

            // A 12px font request answers tmHeight near 12.
            assert!(
                (9..=17).contains(&small_metrics.tm_height),
                "height -12 measured tmHeight {}",
                small_metrics.tm_height
            );
            // The face answers tmMaxCharWidth with its widest advance at
            // that height: never a constant, always at least as wide as
            // the average advance, even when a monospace face ties them.
            assert!(small_metrics.tm_max_char_width > 0);
            assert!(small_metrics.tm_max_char_width >= small_metrics.tm_ave_char_width);

            // Tripling the requested height scales the measured fields
            // proportionally; bounds stay proportional because the exact
            // face depends on the host's fonts.
            assert!(
                (small_metrics.tm_height * 2..=small_metrics.tm_height * 4)
                    .contains(&large_metrics.tm_height),
                "height -36 measured tmHeight {}, expected near 3x {}",
                large_metrics.tm_height,
                small_metrics.tm_height
            );
            assert!(
                (small_metrics.tm_ave_char_width * 2..=small_metrics.tm_ave_char_width * 4)
                    .contains(&large_metrics.tm_ave_char_width),
                "height -36 measured tmAveCharWidth {}, expected near 3x {}",
                large_metrics.tm_ave_char_width,
                small_metrics.tm_ave_char_width
            );
            assert!(
                (small_metrics.tm_max_char_width * 2..=small_metrics.tm_max_char_width * 4)
                    .contains(&large_metrics.tm_max_char_width),
                "height -36 measured tmMaxCharWidth {}, expected near 3x {}",
                large_metrics.tm_max_char_width,
                small_metrics.tm_max_char_width
            );
        }
    }

    #[test]
    fn write_text_metrics_writes_the_block_and_reports_documented_failures() {
        let mut state = GdiState::default();
        unsafe {
            let dc = acquire_window_dc(&mut state, 0x222, 60, 40);
            let mut block = TextMetricA::default();
            assert_eq!(write_text_metrics(&state, dc, &mut block), BOOL::TRUE);
            assert!(block.tm_height > 0);
            assert_eq!(block.tm_first_char, b' ');

            // A handle that is not a device context, and a null block
            // pointer, answer the documented failures with their errors.
            assert_eq!(
                write_text_metrics(&state, 0xDEADBEEF, &mut block),
                BOOL::FALSE
            );
            assert_eq!(
                rine_types::last_error::get_last_error(),
                rine_types::errors::ERROR_INVALID_HANDLE
            );
            assert_eq!(
                write_text_metrics(&state, dc, core::ptr::null_mut()),
                BOOL::FALSE
            );
            assert_eq!(
                rine_types::last_error::get_last_error(),
                rine_types::errors::ERROR_INVALID_PARAMETER
            );
        }
    }
    #[test]
    fn get_text_extent_point32_grows_with_selected_font_height() {
        let mut state = GdiState::default();
        unsafe {
            let dc = acquire_window_dc(&mut state, 0x111, 60, 40);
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
            let dc = acquire_window_dc(&mut state, 0x222, 60, 40);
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
            let dc = acquire_window_dc(&mut state, 0x333, 60, 40);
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
    fn get_text_extent_point_a_uses_the_selected_font_renderer() {
        // The fixed 8x12 pseudo-glyph constants are gone: the A variant
        // measures with the selected font, exactly like the 32 variant.
        let mut state = GdiState::default();
        unsafe {
            let dc = create_compatible_dc(&mut state, 0);
            let font = create_font(&mut state, -20, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, None);
            select_object(&mut state, dc, font);

            let mut size = Size::default();
            let result = get_text_extent_point_a(&state, dc, "Hello", &mut size as *mut Size);

            assert_eq!(result, BOOL::TRUE);
            let measured = get_text_extent_point32(&state, dc, "Hello").expect("measurable");
            assert_eq!(size.cx, measured.cx);
            assert_eq!(size.cy, measured.cy);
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

    #[test]
    fn text_out_inks_glyphs_into_the_window_surface_inside_the_extent() {
        // The issue #3 seam, unit-tested per the issue: a fresh state, a
        // window DC, a selected font, TextOut — and ink pixels appear in
        // the glyph region of the window-DC surface. No winit, no display
        // server.
        let mut state = GdiState::default();
        unsafe {
            let dc = acquire_window_dc(&mut state, 0x1234, 80, 40);
            let font = create_font(&mut state, -16, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, None);
            select_object(&mut state, dc, font);

            let text = "Ink";
            assert_eq!(text_out(&mut state, dc, 5, 5, text), BOOL::TRUE);

            let extent = get_text_extent_point32(&state, dc, text).expect("measurable");
            let surface = state
                .window_surface(0x1234)
                .expect("window DC acquire created its surface");

            // A fresh window-DC surface is COLOR_WINDOW white; the guest's
            // text puts real ink down.
            let white = 0xFFFF_FFFFu32;
            let mut inked: Vec<(i32, i32)> = Vec::new();
            for y in 0..surface.height() as i32 {
                for x in 0..surface.width() as i32 {
                    if surface.pixels()[(y as usize) * surface.width() + (x as usize)] != white {
                        inked.push((x, y));
                    }
                }
            }
            assert!(!inked.is_empty(), "TextOut inked no pixels");

            let min_x = inked.iter().map(|(x, _)| *x).min().unwrap();
            let max_x = inked.iter().map(|(x, _)| *x).max().unwrap();
            let min_y = inked.iter().map(|(_, y)| *y).min().unwrap();
            let max_y = inked.iter().map(|(_, y)| *y).max().unwrap();

            // Extent and glyphs come from one renderer: the inked glyph
            // region sits inside the extent reported for the same string,
            // anchored at the reference point given to TextOut.
            assert!(
                (5..=5 + extent.cx).contains(&min_x),
                "ink starts at {min_x}"
            );
            assert!(
                (5..=5 + extent.cx + 1).contains(&max_x),
                "ink ends at {max_x}, extent cx {}",
                extent.cx
            );
            assert!((5..=5 + extent.cy).contains(&min_y), "ink top at {min_y}");
            assert!(
                (5..=5 + extent.cy + 1).contains(&max_y),
                "ink bottom at {max_y}, extent cy {}",
                extent.cy
            );

            assert!(release_window_dc(&mut state, dc, 0x1234));
            // The window's surface outlives its DCs: it survives the
            // release and belongs to the window until it is destroyed.
            assert!(state.window_surface(0x1234).is_some());
            state.release_window_surface(0x1234);
            assert!(state.window_surface(0x1234).is_none());
        }
    }

    #[test]
    fn text_out_inks_the_bitmap_selected_into_a_memory_dc() {
        let mut state = GdiState::default();
        unsafe {
            let dc = create_compatible_dc(&mut state, 0);
            let bitmap = create_compatible_bitmap(&mut state, dc, 8, 8);
            select_object(&mut state, dc, bitmap);
            assert_eq!(text_out(&mut state, dc, 0, 0, "x"), BOOL::TRUE);

            let GdiObject::Bitmap(bitmap) = state.objects.get(&bitmap).expect("bitmap exists")
            else {
                panic!("selected object is a bitmap");
            };
            assert!(
                bitmap.pixels.iter().any(|&p| p != 0),
                "TextOut inked the selected bitmap"
            );
        }
    }

    #[test]
    fn text_out_rejects_unknown_dcs_and_windows_without_surfaces() {
        let mut state = GdiState::default();
        assert_eq!(text_out(&mut state, 0xDEADBEEF, 0, 0, "x"), BOOL::FALSE);
        // The released/unknown handle reports the documented failure with a
        // last-error value the guest can read.
        assert_eq!(
            rine_types::last_error::get_last_error(),
            rine_types::errors::ERROR_INVALID_HANDLE
        );

        let mut measured = Size::default();
        assert_eq!(
            unsafe { get_text_extent_point_a(&state, 0xDEADBEEF, "x", &mut measured) },
            BOOL::FALSE
        );
        assert_eq!(
            rine_types::last_error::get_last_error(),
            rine_types::errors::ERROR_INVALID_HANDLE
        );

        // A window whose client area was unusable never got a surface; its
        // DC measures but cannot ink.
        let dc = acquire_window_dc(&mut state, 0x42, 0, 0);
        assert_eq!(text_out(&mut state, dc, 0, 0, "x"), BOOL::FALSE);
        assert!(get_text_extent_point32(&state, dc, "x").is_some());
    }
}
