use rine_common_gdi32 as common;
use rine_types::errors::BOOL;
use rine_types::strings::{LPCSTR, LPCWSTR};
use rine_types::windows::{Rect, Size, TextMetricA};

/// Creates a memory device context (DC) compatible with the specified device.
///
/// # Arguments
/// * `_hdc`: A handle to an existing DC.
///   If this handle is NULL, the function creates a memory DC compatible with the application's current screen.
///   The runtime draws one screen, so the new DC is that screen's, whichever
///   handle the caller passes.
///
/// # Safety
/// The caller must ensure that `_hdc` is a valid device context handle or NULL.
/// The returned handle must be deleted with `delete_dc` when no longer needed to avoid resource leaks.
///
/// # Returns
/// A handle to the compatible memory DC, or 0 if the function fails.
///
/// The new memory DC already has a 1x1 bitmap, a stock pen, and a stock brush
/// selected, the way Windows selects them: the first `SelectObject` of a
/// bitmap, pen, or brush therefore answers the object it replaced.
/// `delete_dc` frees the bitmap the DC created and leaves the stock objects to
/// the runtime (issue #119).
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateCompatibleDC(_hdc: usize) -> usize {
    unsafe { common::create_compatible_dc(_hdc) }
}

/// Deletes a device context (DC) and all GDI objects owned by it.
///
/// # Arguments
/// * `hdc`: A handle to the DC to be deleted. This handle must have been returned by a previous call to `create_compatible_dc`.
///
/// # Safety
/// The caller must pass a valid DC handle that belongs to this runtime.
/// After this call, the handle and any GDI objects owned by it must not be used, as they have been freed.
/// This function will fail if any of the DC's selected objects are still selected in any DC (including itself).
///
/// # Returns
/// Returns `BOOL::TRUE` if the DC was successfully deleted,
/// or `BOOL::FALSE` if the handle was invalid or if any selected objects are still in use.///
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DeleteDC(hdc: usize) -> BOOL {
    unsafe { common::delete_dc(hdc) }
}

/// Sets the background mix mode for text, hatched brushes, and pen styles in the specified device context.
///
/// # Arguments
/// * `hdc`: A handle to the device context whose background mode is updated.
/// * `mode`: The new background mode. Supported values are `TRANSPARENT` (1) and `OPAQUE` (2).
///
/// # Safety
/// The caller must ensure that `hdc` is a valid device context handle and that `mode` is one of the supported values.
/// Passing an invalid handle or unsupported mode causes this function to fail and return 0.
///
/// # Returns
/// Returns the previous background mode on success, or 0 on failure.
///
/// # Notes
/// The current renderer does not yet apply background-mode semantics to all drawing paths; this call currently stores mode state for compatibility.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetBkMode(hdc: usize, mode: i32) -> i32 {
    unsafe { common::set_bk_mode(hdc, mode) }
}

/// Sets the mapping mode for the specified device context.
///
/// # Arguments
/// * `hdc`: A handle to the device context whose mapping mode is updated.
/// * `mode`: The new mapping mode. Supported values are `MM_TEXT` through `MM_ANISOTROPIC`.
///
/// # Safety
/// The caller must ensure that `hdc` is a valid device context handle and that `mode` is a supported map mode.
/// Passing an invalid handle or unsupported mode causes this function to fail and return 0.
///
/// # Returns
/// Returns the previous mapping mode on success, or 0 on failure.
///
/// # Notes
/// Coordinate transformation behavior for non-`MM_TEXT` modes is not fully implemented yet; this call currently stores mode state for API compatibility.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetMapMode(hdc: usize, mode: i32) -> i32 {
    unsafe { common::set_map_mode(hdc, mode) }
}

/// Creates a bitmap compatible with the device that is associated with the specified device context (DC).
///
/// # Arguments
/// * `_hdc`: A handle to a DC. The bitmap created will be compatible with the device associated with this DC.
///   If this handle is NULL, the bitmap will be compatible with the application's current screen.
///   The runtime draws one screen of 32-bit ARGB surfaces, so the bitmap is
///   that screen's, whichever handle the caller passes.
/// * `width`: The width of the bitmap, in pixels. Must be greater than 0.
/// * `height`: The height of the bitmap, in pixels. Must be greater than 0.
///
/// # Safety
/// The caller must ensure that `_hdc` is a valid device context handle or NULL.
/// The returned handle must be deleted with `delete_object` when no longer needed to avoid resource leaks.
/// The caller is responsible for ensuring that the width and height are positive to avoid unexpected results.
///
/// # Returns
/// A handle to the compatible bitmap, or 0 if the function fails
/// (e.g., if the dimensions are invalid or if there are insufficient resources to create the bitmap).
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateCompatibleBitmap(
    _hdc: usize,
    width: i32,
    height: i32,
) -> usize {
    unsafe { common::create_compatible_bitmap(_hdc, width, height) }
}

/// Creates a solid brush with the specified color.
///
/// # Arguments
/// * `color`: The color of the brush, specified as an RGB value in the lower 24 bits (0x00BBGGRR).
///
/// # Safety
/// The caller must ensure that the color value is valid (i.e., does not have bits set outside the lower 24 bits).
/// The returned handle must be deleted with `delete_object` when no longer needed to avoid resource leaks.
/// The function will fail if there are insufficient resources to create the brush.
///
/// # Returns
/// A handle to the solid brush, or 0 if the function fails.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateSolidBrush(color: u32) -> usize {
    unsafe { common::create_solid_brush(color) }
}

/// Creates a logical pen that has the specified style, width, and color.
///
/// # Arguments
/// * `style`: The pen style. This parameter can be one of the following values:
///   - `PS_SOLID`: The pen is solid.
///   - `PS_DASH`: The pen is dashed.
///   - `PS_DOT`: The pen is dotted.
///   - `PS_DASHDOT`: The pen is dashed and dotted.
///   - `PS_DASHDOTDOT`: The pen is dashed and double-dotted.
///   - `PS_NULL`: The pen draws no pixels.
///
///   The style decides whether a drawing path inks at all: a `PS_NULL` pen
///   draws no pixels. Windows draws the four cosmetic dash styles from a
///   device-fixed pattern, and this runtime answers them with solid
///   ink like `PS_SOLID`.
/// * `width`: The width of the pen, in logical units. The pen is always drawn centered on the perimeter of a shape.
///   Therefore, when you draw a line with a pen that has a width of 1, the line is always one pixel wide.
///   When you draw a line with a pen that has a width of 5, the line is 5 pixels wide, with 2 pixels on either side of the theoretical center line.
///   If `width` is zero, the pen is 1 pixel wide.
///   If `width` is greater than 0, the pen is the specified width.
///   If `width` is less than 0, the pen is the absolute value of `width`, but the pen width is always at least 1 pixel.
///   The width sizes the band a drawing path paints.
///
/// * `color`: The color of the pen, specified as an RGB value in the lower 24 bits (0x00BBGGRR).
///
/// # Safety
/// The caller must ensure that `style` is a valid pen style value, and that `color` is a valid RGB color value
/// (i.e., does not have bits set outside the lower 24 bits).
/// The returned handle must be deleted with `delete_object` when no longer needed to avoid resource leaks.
/// The function will fail if there are insufficient resources to create the pen.
/// The caller is responsible for ensuring that the width is not negative to avoid unexpected results.
///
/// # Returns
/// A handle to the logical pen, or 0 if the function fails.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreatePen(style: i32, width: i32, color: u32) -> usize {
    unsafe { common::create_pen(style, width, color) }
}

/// Creates a logical font with the specified characteristics (ANSI face-name variant).
///
/// # Arguments
/// * `height`: Requested font height, in logical units.
/// * `width`: Requested average character width, in logical units.
/// * `escapement`: Escapement angle in tenths of a degree.
/// * `orientation`: Character orientation angle in tenths of a degree.
/// * `weight`: Requested font weight (0..=1000).
/// * `italic`: Nonzero requests italic style.
/// * `underline`: Nonzero requests underline style.
/// * `strike_out`: Nonzero requests strikeout style.
/// * `char_set`: Character-set identifier.
/// * `out_precision`: Output precision hint.
/// * `clip_precision`: Clipping precision hint.
/// * `quality`: Output quality hint.
/// * `pitch_and_family`: Pitch/family flags.
/// * `face_name`: Optional ANSI face-name pointer. `NULL` means no preferred face.
///
/// # Returns
/// Returns a logical-font handle on success, or 0 on failure.
///
/// # Safety
/// The caller must ensure `face_name` is `NULL` or points to a valid null-terminated ANSI string.
/// The returned handle must be released with `DeleteObject` when no longer needed.
///
/// # Notes
/// This is a partial implementation. The runtime stores the requested attributes for compatibility,
/// but does not yet perform real font resolution or glyph rasterization from this metadata.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateFontA(
    height: i32,
    width: i32,
    escapement: i32,
    orientation: i32,
    weight: i32,
    italic: u32,
    underline: u32,
    strike_out: u32,
    char_set: u32,
    out_precision: u32,
    clip_precision: u32,
    quality: u32,
    pitch_and_family: u32,
    face_name: LPCSTR,
) -> usize {
    unsafe {
        common::create_font_a(
            height,
            width,
            escapement,
            orientation,
            weight,
            italic,
            underline,
            strike_out,
            char_set,
            out_precision,
            clip_precision,
            quality,
            pitch_and_family,
            face_name,
        )
    }
}

/// Creates a logical font with the specified characteristics (UTF-16 face-name variant).
///
/// # Arguments
/// * `height`: Requested font height, in logical units.
/// * `width`: Requested average character width, in logical units.
/// * `escapement`: Escapement angle in tenths of a degree.
/// * `orientation`: Character orientation angle in tenths of a degree.
/// * `weight`: Requested font weight (0..=1000).
/// * `italic`: Nonzero requests italic style.
/// * `underline`: Nonzero requests underline style.
/// * `strike_out`: Nonzero requests strikeout style.
/// * `char_set`: Character-set identifier.
/// * `out_precision`: Output precision hint.
/// * `clip_precision`: Clipping precision hint.
/// * `quality`: Output quality hint.
/// * `pitch_and_family`: Pitch/family flags.
/// * `face_name`: Optional UTF-16 face-name pointer. `NULL` means no preferred face.
///
/// # Returns
/// Returns a logical-font handle on success, or 0 on failure.
///
/// # Safety
/// The caller must ensure `face_name` is `NULL` or points to a valid null-terminated UTF-16 string.
/// The returned handle must be released with `DeleteObject` when no longer needed.
///
/// # Notes
/// This is a partial implementation. The runtime stores the requested attributes for compatibility,
/// but does not yet perform real font resolution or glyph rasterization from this metadata.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateFontW(
    height: i32,
    width: i32,
    escapement: i32,
    orientation: i32,
    weight: i32,
    italic: u32,
    underline: u32,
    strike_out: u32,
    char_set: u32,
    out_precision: u32,
    clip_precision: u32,
    quality: u32,
    pitch_and_family: u32,
    face_name: LPCWSTR,
) -> usize {
    unsafe {
        common::create_font_w(
            height,
            width,
            escapement,
            orientation,
            weight,
            italic,
            underline,
            strike_out,
            char_set,
            out_precision,
            clip_precision,
            quality,
            pitch_and_family,
            face_name,
        )
    }
}

/// Retrieves a handle to one of the predefined stock objects.
///
/// # Arguments
/// * `object`: The stock object index. This implementation answers every
///   entry of the stock pen, brush, and font table: `WHITE_BRUSH`,
///   `LTGRAY_BRUSH`, `GRAY_BRUSH`, `DKGRAY_BRUSH`, `BLACK_BRUSH`,
///   `NULL_BRUSH`/`HOLLOW_BRUSH`, `WHITE_PEN`, `BLACK_PEN`, `NULL_PEN`,
///   `DC_BRUSH`, `DC_PEN`, `OEM_FIXED_FONT`, `ANSI_FIXED_FONT`,
///   `ANSI_VAR_FONT`, `SYSTEM_FONT`, `SYSTEM_FIXED_FONT`,
///   `DEVICE_DEFAULT_FONT`, and `DEFAULT_GUI_FONT`.
///
/// # Safety
/// The caller must pass a valid stock object index according to the Win32 API contract.
/// Returned stock-object handles are owned by the runtime and must not be freed with `DeleteObject`.
///
/// # Returns
/// Returns the handle for the requested stock object — one index answers one
/// handle, named again by every later call — or 0 for an index the stock
/// table leaves out. The palette index (15) and the bitmap faces answer 0:
/// palettes and the metafile and printing categories are differential-lane
/// picks of their own (roadmap R14).
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetStockObject(object: i32) -> usize {
    unsafe { common::get_stock_object(object) }
}

/// Selects an object into the specified device context (DC). The new object replaces the previous object of the same type.
///
/// # Arguments
/// * `hdc`: A handle to the DC into which the object will be selected.
///   This handle must have been returned by a previous call to `create_compatible_dc`.
/// * `object`: A handle to the object to be selected.
///   This can be a bitmap, brush, or pen handle that was returned by a previous call to `create_compatible_bitmap`,
///   `create_solid_brush`, or `create_pen`, respectively.
///
/// # Safety
/// The caller must ensure that `hdc` is a valid device context handle that belongs to this runtime, and that `object`
/// is a valid handle to a GDI object of the appropriate type.
/// The returned handle is the handle to the object being replaced, or 0 if there was no previous object of the same type selected in the DC.
/// If the function fails (e.g., if the handles are invalid), the return value is also 0,
/// so the caller must check for errors before using the return value.
/// The caller is responsible for ensuring that the selected objects are not deleted while they are still selected
/// in any DC (including the one they are selected into) to avoid resource leaks and undefined behavior.
///
/// # Returns
/// The return value is a handle to the object being replaced, or 0 if there was no previous object of the same type selected in the DC.
/// If the function fails (e.g., if the handles are invalid), the return value is also 0.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SelectObject(hdc: usize, object: usize) -> usize {
    unsafe { common::select_object(hdc, object) }
}

/// Deletes a GDI object.
///
/// # Arguments
/// * `object`: A handle to the GDI object to be deleted.
///   This can be a bitmap, brush, or pen handle that was returned by a previous call to `create_compatible_bitmap`,
///   `create_solid_brush`, or `create_pen`, respectively.
///   This function will fail if the object is currently selected into any device context (DC),
///   including the one it was created with, to prevent resource leaks and undefined behavior.
///
/// # Safety
/// The caller must ensure that `object` is a valid handle to a GDI object that belongs to this runtime.
/// After this call, the handle must not be used, as it has been freed. This function will fail if the object is
/// currently selected into any device context (DC), including the one it was created with, to prevent resource leaks and undefined behavior.
/// The caller is responsible for ensuring that the object is not selected into any DC when this function is called
/// to avoid resource leaks and undefined behavior.
/// The caller is also responsible for ensuring that the object handle is not used after it has been deleted to avoid undefined behavior.
///
/// # Returns
/// The function will return `BOOL::FALSE` if the object is currently selected into any device context (DC), including the one it was
/// created with, to prevent resource leaks and undefined behavior.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DeleteObject(object: usize) -> BOOL {
    unsafe { common::delete_object(object) }
}

/// Performs a bit-block transfer of the color data corresponding to a rectangle of pixels from the specified
/// source device context into a destination device context.
///
/// Each side resolves through its DC kind: a memory DC gives or takes its
/// selected bitmap, and a window DC gives or takes the surface its window
/// owns. The classic double-buffering pattern (draw into a memory DC's
/// bitmap, then `BitBlt` it onto the window's surface) lands on the surface
/// the present path composites.
///
/// # Arguments
/// * `hdc_dest`: A handle to the destination DC.
/// * `x_dest`: The x-coordinate, in logical units, of the upper-left corner of the destination rectangle.
/// * `y_dest`: The y-coordinate, in logical units, of the upper-left corner of the destination rectangle.
/// * `width`: The width, in logical units, of the source and destination rectangles.
/// * `height`: The height, in logical units, of the source and destination rectangles.
/// * `hdc_src`: A handle to the source DC.
/// * `x_src`: The x-coordinate, in logical units, of the upper-left corner of the source rectangle.
/// * `y_src`: The y-coordinate, in logical units, of the upper-left corner of the source rectangle.
/// * `rop`: A raster-operation code that specifies the combinationn of source and destination colors. This parameter can be one of the following values:
///   - `SRCCOPY`: Copies the source rectangle directly to the destination rectangle.
///   - `SRCPAINT`: Combines the colors of the source and destination rectangles by using the Boolean OR operator.
///   - `SRCAND`: Combines the colors of the source and destination rectangles by using the Boolean AND operator.
///   - `SRCINVERT`: Combines the colors of the source and destination rectangles by using the Boolean XOR operator.
///   - `SRCERASE`: Combines the colors of the source rectangle with the inverted colors of the destination rectangle by using the Boolean AND operator.
///   - `NOTSRCCOPY`: Copies the inverted source rectangle to the destination rectangle.
///   - `NOTSRCERASE`: Combines the colors of the source rectangle with the colors of the destination rectangle by using the Boolean OR operator, and then inverts the result.
///   - `MERGECOPY`: Combines the colors of the source rectangle with the colors of the brush currently selected in the destination DC by using the Boolean AND operator, and then copies the result to the destination rectangle.
///   - `MERGEPAINT`: Combines the inverted colors of the source rectangle with the colors of the destination rectangle by using the Boolean OR operator, and then copies the result to the destination rectangle.
///   - `PATCOPY`: Copies the brush currently selected in the destination DC to the destination rectangle using the specified raster operation.
///   - `PATPAINT`: Combines the brush currently selected in the destination DC with the inverted colors of the destination rectangle by using the Boolean OR operator, and then copies the result to the destination rectangle using the specified raster operation.
///   - `PATINVERT`: Combines the brush currently selected in the destination DC with the colors of the destination rectangle by using the Boolean XOR operator, and then copies the result to the destination rectangle using the specified raster operation.
///   - `DSTINVERT`: Inverts the colors of the destination rectangle.
///   - `BLACKNESS`: Fills the destination rectangle with black.
///   - `WHITENESS`: Fills the destination rectangle with white.
///
/// # Safety
/// The caller must ensure that `hdc_dest` and `hdc_src` are valid device context handles that belong to this runtime, and that the specified rectangles are within the bounds of the respective device contexts.
/// The function will fail if the handles are invalid, if the rectangles are out of bounds, or if there are insufficient resources to perform the operation.
/// The caller is responsible for ensuring that the source and destination rectangles are properly defined to avoid unexpected results.
/// The caller is also responsible for ensuring that the raster operation code is valid to avoid unexpected results.
/// The caller must also ensure that the device contexts are not currently in an error state to avoid unexpected results.
/// The caller is responsible for checking the return value to determine if the operation succeeded or failed.
///
/// # Returns
/// The function returns `BOOL::TRUE` if the operation succeeded, or `BOOL::FALSE` if it failed.
///
/// # Notes
/// The brush operations (`MERGECOPY`, `PATCOPY`, `PATPAINT`, `PATINVERT`)
/// paint with the color of the brush selected into the destination DC; a DC
/// with no brush selected paints with the stock white brush Windows selects
/// into it. The pattern is the brush's color: no export this runtime answers
/// creates a hatch or pattern brush, so every brush a guest can select paints
/// one color. Every spelling of the operation above answers: the Windows SDK
/// value, the MinGW w32api spelling of the same operation, and the
/// `DitherBlend` spelling that carries the dither and ditherextend flag bits
/// on top of a stock operation. A runtime drawing 32-bit ARGB does not
/// dither, so the flagged spelling answers the operation the flags sit on.
/// Every other `rop` code fails the call, as GDI does for an unsupported
/// code (issue #119).
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn BitBlt(
    hdc_dest: usize,
    x_dest: i32,
    y_dest: i32,
    width: i32,
    height: i32,
    hdc_src: usize,
    x_src: i32,
    y_src: i32,
    rop: u32,
) -> BOOL {
    let dest_rect = Rect {
        left: x_dest,
        top: y_dest,
        right: x_dest.saturating_add(width),
        bottom: y_dest.saturating_add(height),
    };
    let src_rect = Rect {
        left: x_src,
        top: y_src,
        right: x_src.saturating_add(width),
        bottom: y_src.saturating_add(height),
    };

    unsafe { common::bit_blt(hdc_dest, dest_rect, hdc_src, src_rect, rop) }
}

/// Writes a character string at the specified location, using the currently selected font, text color, and background color.
///
/// # Arguments
/// * `hdc`: A handle to the device context.
/// * `x`: The x-coordinate of the reference point that the system uses to position the text.
///   The reference point is the upper-left corner of the first character.
/// * `y`: The y-coordinate of the reference point that the system uses to position the text.
///   The reference point is the upper-left corner of the first character.
/// * `text`: A pointer to a buffer that contains the ANSI string to be drawn.
///   The string is not null-terminated; the `count` parameter specifies the number of characters to draw.
/// * `count`: The number of characters in the string pointed to by `text`.
///
/// # Safety
/// The caller must ensure that `hdc` is a valid device context handle that belongs to this runtime,
/// and that `text` points to a valid buffer of at least `count` characters.
/// The function will fail if the buffer is invalid, or if a memory DC has no
/// bitmap selected into it. A window DC draws into the window's own surface.
///
/// # Returns
/// Returns `BOOL::TRUE` if the function succeeds, or `BOOL::FALSE` if it fails.
/// The ink is black glyph coverage from the host face matched to the DC's
/// selected logical font; the text and background colors are not applied.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn TextOutA(
    hdc: usize,
    x: i32,
    y: i32,
    text: LPCSTR,
    count: i32,
) -> BOOL {
    unsafe {
        let Some(text) = text.read_string_counted(count) else {
            return BOOL::FALSE;
        };

        common::text_out(hdc, x, y, &text)
    }
}

/// Writes a character string at the specified location, using the currently selected font, text color, and background color.
///
/// # Arguments
/// * `hdc`: A handle to the device context.
/// * `x`: The x-coordinate of the reference point that the system uses to position the text.
///   The reference point is the upper-left corner of the first character.
/// * `y`: The y-coordinate of the reference point that the system uses to position the text.
///   The reference point is the upper-left corner of the first character.
/// * `text`: A pointer to a buffer that contains the UTF-16LE string to be drawn.
///   The string is not null-terminated; the `count` parameter specifies the number of characters to draw.
/// * `count`: The number of characters in the string pointed to by `text`.
///
/// # Safety
/// The caller must ensure that `hdc` is a valid device context handle that belongs to this runtime,
/// and that `text` points to a valid buffer of at least `count` characters.
/// The function will fail if the buffer is invalid, or if a memory DC has no
/// bitmap selected into it. A window DC draws into the window's own surface.
///
/// # Returns
/// Returns `BOOL::TRUE` if the function succeeds, or `BOOL::FALSE` if it fails.
/// The ink is black glyph coverage from the host face matched to the DC's
/// selected logical font; the text and background colors are not applied.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn TextOutW(
    hdc: usize,
    x: i32,
    y: i32,
    text: LPCWSTR,
    count: i32,
) -> BOOL {
    unsafe {
        let Some(text) = text.read_string_counted(count) else {
            return BOOL::FALSE;
        };

        common::text_out(hdc, x, y, &text)
    }
}

/// Computes the width and height of an ANSI text string.
///
/// # Arguments
/// * `hdc`: A handle to the device context used for measurement.
/// * `text`: Pointer to an ANSI string buffer to measure.
/// * `count`: Number of ANSI characters to measure from `text`.
/// * `size`: Pointer to a `Size` structure that receives the measured extent.
///
/// # Returns
/// Returns `BOOL::TRUE` on success, or `BOOL::FALSE` if inputs are invalid.
///
/// # Safety
/// The caller must ensure `text` points to at least `count` readable bytes when `count > 0`.
/// The caller must ensure `size` is a valid writable pointer to a `Size` structure.
/// `hdc` must refer to a valid device context handle created by this runtime.
///
/// # Notes
/// Metrics come from the host face matched to the logical font request,
/// by the same renderer `TextOut` inks with — the inked glyphs sit inside
/// the reported extent. Windows GDI's exact font-mapper rounding, map-mode
/// scaling, and escapement rotation stay out (roadmap R14).
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetTextExtentPointA(
    hdc: usize,
    text: LPCSTR,
    count: i32,
    size: *mut Size,
) -> BOOL {
    unsafe {
        let Some(text) = text.read_string_counted(count) else {
            return BOOL::FALSE;
        };

        common::get_text_extent_point_a(hdc, &text, size)
    }
}

/// Computes the width and height of the specified UTF-16LE text string,
/// using the metrics of the font currently selected into the DC.
///
/// # Arguments
/// * `hdc`: A handle to the device context used for measurement.
/// * `text`: Pointer to a UTF-16LE string buffer to measure.
/// * `count`: Number of UTF-16 code units to measure from `text`.
/// * `size`: Pointer to a `Size` structure that receives the measured extent.
///
/// # Returns
/// Returns `BOOL::TRUE` on success, or `BOOL::FALSE` if inputs are invalid.
///
/// # Safety
/// The caller must ensure `text` points to at least `count` readable UTF-16 code units when `count > 0`.
/// The caller must ensure `size` is a valid writable pointer to a `Size` structure.
/// `hdc` must refer to a valid device context handle created by this runtime.
///
/// # Notes
/// Metrics come from the host face matched to the logical font request,
/// by the same renderer `TextOut` inks with — the inked glyphs sit inside
/// the reported extent. Windows GDI's exact font-mapper rounding, map-mode
/// scaling, and escapement rotation stay out (roadmap R14).
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetTextExtentPointW(
    hdc: usize,
    text: LPCWSTR,
    count: i32,
    size: *mut Size,
) -> BOOL {
    unsafe {
        let Some(text) = text.read_string_counted(count) else {
            return BOOL::FALSE;
        };

        common::get_text_extent_point32(hdc, &text, size)
    }
}

/// Computes the width and height of the specified ANSI text string, using
/// the metrics of the font currently selected into the DC.
///
/// # Arguments
/// * `hdc`: A handle to the device context used for measurement.
/// * `text`: Pointer to an ANSI string buffer to measure.
/// * `count`: Number of ANSI characters to measure from `text`.
/// * `size`: Pointer to a `Size` structure that receives the measured extent.
///
/// # Returns
/// Returns `BOOL::TRUE` on success, or `BOOL::FALSE` if inputs are invalid.
///
/// # Safety
/// The caller must ensure `text` points to at least `count` readable bytes when `count > 0`.
/// The caller must ensure `size` is a valid writable pointer to a `Size` structure.
/// `hdc` must refer to a valid device context handle created by this runtime.
///
/// # Notes
/// Metrics come from the host face matched to the logical font request,
/// by the same renderer `TextOut` inks with — the inked glyphs sit inside
/// the reported extent. Windows GDI's exact font-mapper rounding, map-mode
/// scaling, and escapement rotation stay out (roadmap R14).
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetTextExtentPoint32A(
    hdc: usize,
    text: LPCSTR,
    count: i32,
    size: *mut Size,
) -> BOOL {
    unsafe {
        let Some(text) = text.read_string_counted(count) else {
            return BOOL::FALSE;
        };

        common::get_text_extent_point32(hdc, &text, size)
    }
}

/// Computes the width and height of the specified UTF-16LE text string,
/// using the metrics of the font currently selected into the DC.
///
/// # Arguments
/// * `hdc`: A handle to the device context used for measurement.
/// * `text`: Pointer to a UTF-16LE string buffer to measure.
/// * `count`: Number of UTF-16 code units to measure from `text`.
/// * `size`: Pointer to a `Size` structure that receives the measured extent.
///
/// # Returns
/// Returns `BOOL::TRUE` on success, or `BOOL::FALSE` if inputs are invalid.
///
/// # Safety
/// The caller must ensure `text` points to at least `count` readable UTF-16 code units when `count > 0`.
/// The caller must ensure `size` is a valid writable pointer to a `Size` structure.
/// `hdc` must refer to a valid device context handle created by this runtime.
///
/// # Notes
/// Metrics come from the host face matched to the logical font request,
/// by the same renderer `TextOut` inks with — the inked glyphs sit inside
/// the reported extent. Windows GDI's exact font-mapper rounding, map-mode
/// scaling, and escapement rotation stay out (roadmap R14).
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetTextExtentPoint32W(
    hdc: usize,
    text: LPCWSTR,
    count: i32,
    size: *mut Size,
) -> BOOL {
    unsafe {
        let Some(text) = text.read_string_counted(count) else {
            return BOOL::FALSE;
        };

        common::get_text_extent_point32(hdc, &text, size)
    }
}

/// Starts a print job on the specified device context (ANSI variant).
///
/// # Arguments
/// * `_hdc`: A handle to the device context the job would start on.
/// * `_doc_info`: A pointer to a `DOCINFO` structure naming the document to spool.
///
/// # Returns
/// The print job number, greater than zero, on success;
/// `SP_ERROR` (0) on failure. This stub answers 0.
///
/// # Safety
/// The caller must pass a valid device context handle and a valid `DOCINFO`
/// pointer. The stub reads neither.
///
/// # Notes
/// Missing implementation features:
/// - The run mounts no print spool, so every `StartDoc` fails with 0: the
///   guest sees "cannot print", and `StartPage`, `EndPage`, and `EndDoc`
///   never meet a job to work on.
#[rine_dlls::stubbed]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn StartDocA(_hdc: usize, _doc_info: usize) -> i32 {
    common::start_doc(_hdc, _doc_info)
}

/// Starts a print job on the specified device context (Unicode variant).
///
/// # Arguments
/// * `_hdc`: A handle to the device context the job would start on.
/// * `_doc_info`: A pointer to a `DOCINFO` structure naming the document to spool.
///
/// # Returns
/// The print job number, greater than zero, on success;
/// `SP_ERROR` (0) on failure. This stub answers 0.
///
/// # Safety
/// The caller must pass a valid device context handle and a valid `DOCINFO`
/// pointer. The stub reads neither.
///
/// # Notes
/// Missing implementation features:
/// - See [`StartDocA`]: the run holds no print spool to start a job on.
#[rine_dlls::stubbed]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn StartDocW(_hdc: usize, _doc_info: usize) -> i32 {
    common::start_doc(_hdc, _doc_info)
}

/// Starts a page in the print job on the specified device context.
///
/// # Arguments
/// * `_hdc`: A handle to the device context holding the job.
///
/// # Returns
/// The page number, greater than zero, on success; `SP_ERROR` (0) on
/// failure. This stub answers 0.
///
/// # Safety
/// The caller must pass a device context handle that names a started job.
///
/// # Notes
/// Missing implementation features:
/// - `StartDoc` answers 0, so this entry never meets a job whose page it
///   could start.
#[rine_dlls::stubbed]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn StartPage(_hdc: usize) -> i32 {
    common::start_page(_hdc)
}

/// Ends a page in the print job on the specified device context.
///
/// # Arguments
/// * `_hdc`: A handle to the device context holding the job.
///
/// # Returns
/// The page number, greater than zero, on success; `SP_ERROR` (0) on
/// failure. This stub answers 0.
///
/// # Safety
/// The caller must pass a device context handle that names a started job.
///
/// # Notes
/// Missing implementation features:
/// - `StartDoc` answers 0, so this entry never meets a job whose page it
///   could end.
#[rine_dlls::stubbed]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EndPage(_hdc: usize) -> i32 {
    common::end_page(_hdc)
}

/// Ends the print job on the specified device context.
///
/// # Arguments
/// * `_hdc`: A handle to the device context holding the job.
///
/// # Returns
/// The print job number, greater than zero, on success; `SP_ERROR` (0) on
/// failure. This stub answers 0.
///
/// # Safety
/// The caller must pass a device context handle that names a started job.
///
/// # Notes
/// Missing implementation features:
/// - `StartDoc` answers 0, so this entry never meets a job it could close.
#[rine_dlls::stubbed]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EndDoc(_hdc: usize) -> i32 {
    common::end_doc(_hdc)
}

/// Stops the current print job and discards everything it spooled.
///
/// # Arguments
/// * `_hdc`: A handle to the device context holding the job.
///
/// # Returns
/// `SP_ABORTDOC` (2) when the abort succeeds; `SP_ERROR` (0) on failure.
/// This stub answers 0.
///
/// # Safety
/// The caller must pass a device context handle that names a started job.
///
/// # Notes
/// Missing implementation features:
/// - `StartDoc` answers 0, so this entry never meets a job it could abort.
#[rine_dlls::stubbed]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AbortDoc(_hdc: usize) -> i32 {
    common::abort_doc(_hdc)
}

/// Creates the device context named by a device driver.
///
/// # Arguments
/// * `_driver`: The driver to create the DC through; a print path names the spool driver.
/// * `_device`: The device the win.ini `device` value names.
/// * `_output`: The port or output file the driver would write to.
/// * `_dev_mode`: A pointer to a `DEVMODE` block picking the printer's settings.
///
/// # Returns
/// A handle to the created device context; `0` (NULL) on failure. The partial
/// answer carries a stub printer's handle with no device behind it.
///
/// # Safety
/// The caller must pass valid null-terminated strings and a valid `DEVMODE`
/// pointer. The partial answer reads none.
///
/// # Notes
/// Missing implementation features:
/// - No device driver is mounted, so the answered device context carries no
///   device behind it.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateDCA(
    _driver: LPCSTR,
    _device: LPCSTR,
    _output: LPCSTR,
    _dev_mode: *mut core::ffi::c_void,
) -> usize {
    common::create_dc_a(_driver, _device, _output, _dev_mode)
}

/// Reports a capability of the device behind a device context.
///
/// # Arguments
/// * `_hdc`: A handle to the device context to query.
/// * `_index`: The capability index to report.
///
/// # Returns
/// The capability value. Most indices answer `0` only as a value; this stub
/// answers 0.
///
/// # Safety
/// The caller must pass a device context handle of the run.
///
/// # Notes
/// Missing implementation features:
/// - The device context `CreateDCA` answers has no device behind it, so the
///   query never meets a printer whose capabilities it could report.
#[rine_dlls::stubbed]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetDeviceCaps(_hdc: usize, _index: i32) -> i32 {
    common::get_device_caps(_hdc, _index)
}

/// Reports the charset of the font a device context currently selects.
///
/// # Arguments
/// * `hdc`: A handle to the device context whose font to report.
///
/// # Returns
/// The charset the guest asked the selected font for, carried as the guest
/// passed it to `CreateFont*`. A device context with no font selected
/// answers 0, consistent with the default UI fallback the text entries
/// already use.
///
/// # Safety
/// The caller must pass a device context handle created by this runtime.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetTextCharset(hdc: usize) -> i32 {
    common::get_text_charset(hdc)
}

/// Writes the metrics of the font a device context currently selects.
///
/// # Arguments
/// * `hdc`: A handle to the device context whose font to measure.
/// * `text_metric`: A pointer to the caller's `TEXTMETRICA` block.
///
/// # Returns
/// `BOOL::TRUE` when the metrics block is written; `BOOL::FALSE` when
/// `hdc` is not a device context (`ERROR_INVALID_HANDLE`) or the block
/// pointer is null (`ERROR_INVALID_PARAMETER`).
///
/// # Safety
/// The caller must pass a device context handle of the run and, when
/// non-null, a writable `TEXTMETRICA` slot.
///
/// # Notes
/// The line metrics come from the face the run resolved the DC's logical
/// font onto — the same renderer `TextOut` and the extents ink with. The
/// average and widest glyph advances are measured from that face's own
/// advances at the requested height. The flag fields — weight, italic,
/// underlined, struck out, pitch and family, charset — echo the record
/// the guest passed to `CreateFont*` and selected into the device
/// context. A device context with no font selected answers their zero
/// values, so the block stays a consistent, fully written record, never
/// an uninitialized box.
#[rine_dlls::implemented]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetTextMetricsA(
    hdc: usize,
    text_metric: *mut core::ffi::c_void,
) -> BOOL {
    common::get_text_metrics_a(hdc, text_metric as *mut TextMetricA)
}

/// Converts a logical point to device coordinates.
///
/// # Arguments
/// * `_hdc`: A handle to the device context whose transform applies.
/// * `_point`: A pointer to the caller's `POINT`, converted in place.
///
/// # Returns
/// The conversion result. This stub answers 0, the Win32 failure value.
///
/// # Safety
/// The caller must pass a device context handle of the run and a readable
/// and writable `POINT`. The stub touches neither.
///
/// # Notes
/// Missing implementation features:
/// - The run draws one screen whose map modes it does not let a driver
///   change, so the entry has no device transform to apply.
#[rine_dlls::stubbed]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LPtoDP(_hdc: usize, _point: *mut core::ffi::c_void) -> i32 {
    common::lp_to_dp(_hdc)
}

/// Hands the print job its abort hook.
///
/// # Arguments
/// * `_hdc`: A handle to the print job's device context.
/// * `_abort_proc`: The procedure the spool would call between output records.
///
/// # Returns
/// `SP_ERROR` (0) or better on success. This stub answers 0.
///
/// # Safety
/// The caller must pass a device context handle naming a started job.
///
/// # Notes
/// Missing implementation features:
/// - `StartDoc` answers 0, so the abort entry has no job to hook, and no
///   print spool would call the hook back.
#[rine_dlls::stubbed]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetAbortProc(
    _hdc: usize,
    _abort_proc: *mut core::ffi::c_void,
) -> i32 {
    common::set_abort_proc(_hdc)
}

/// Sets the viewport extent, reporting the previous extent's size back.
///
/// # Arguments
/// * `_hdc`: A handle to the device context whose viewport is set.
/// * `_x`: The new viewport extent's width.
/// * `_y`: The new viewport extent's height.
/// * `_size`: A pointer that receives the previous extent, or NULL.
///
/// # Returns
/// `BOOL::TRUE` when the extent changes and the report is written;
/// `BOOL::FALSE` on failure. This stub answers `BOOL::FALSE`.
///
/// # Safety
/// The caller must pass a device context handle of the run and, for a
/// non-NULL report, a writable `SIZE`. The stub writes neither.
///
/// # Notes
/// Missing implementation features:
/// - The run draws one screen whose viewport extents no caller changes.
#[rine_dlls::stubbed]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetViewportExtEx(
    _hdc: usize,
    _x: i32,
    _y: i32,
    _size: *mut core::ffi::c_void,
) -> BOOL {
    let _ = (_x, _y, _size);
    common::set_viewport_ext_ex(_hdc)
}

/// Sets the window extent, reporting the previous extent's size back.
///
/// # Arguments
/// * `_hdc`: A handle to the device context whose window extent is set.
/// * `_x`: The new window extent's width.
/// * `_y`: The new window extent's height.
/// * `_size`: A pointer that receives the previous extent, or NULL.
///
/// # Returns
/// `BOOL::TRUE` when the extent changes and the report is written;
/// `BOOL::FALSE` on failure. This stub answers `BOOL::FALSE`.
///
/// # Safety
/// The caller must pass a device context handle of the run and, for a
/// non-NULL report, a writable `SIZE`. The stub writes neither.
///
/// # Notes
/// Missing implementation features:
/// - See `SetViewportExtEx`: no map-mode seam lets a caller widen the
///   window extent.
#[rine_dlls::stubbed]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetWindowExtEx(
    _hdc: usize,
    _x: i32,
    _y: i32,
    _size: *mut core::ffi::c_void,
) -> BOOL {
    let _ = (_x, _y, _size);
    common::set_window_ext_ex(_hdc)
}
