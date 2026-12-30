use super::text::selected_font;
use super::*;
use rine_types::errors::ERROR_INVALID_HANDLE;
use rine_types::last_error::set_last_error;

#[derive(Debug, Clone)]
pub struct LogicalFontInfo {
    pub height: i32,
    pub width: i32,
    pub weight: i32,
    pub italic: bool,
    pub face_name: Option<String>,
    /// The record's `lfPitchAndFamily`, so font linking resolves the
    /// pitch bits onto a host face alongside the face name and weight.
    pub pitch_and_family: u32,
}

pub fn get_logical_font_info(state: &GdiState, font_handle: usize) -> Option<LogicalFontInfo> {
    match state.objects.get(&font_handle) {
        Some(GdiObject::Font(font)) => Some(LogicalFontInfo {
            height: font.height,
            width: font.width,
            weight: font.weight,
            italic: font.italic != 0,
            face_name: font.face_name.clone(),
            pitch_and_family: font.pitch_and_family,
        }),
        _ => None,
    }
}

/// Retrieves a handle to one of the predefined stock objects.
///
/// # Arguments
/// * `object`: The stock object index. This implementation answers every entry of
///   the stock pen, brush, and font table: `WHITE_BRUSH`, `LTGRAY_BRUSH`,
///   `GRAY_BRUSH`, `DKGRAY_BRUSH`, `BLACK_BRUSH`, `NULL_BRUSH`/`HOLLOW_BRUSH`,
///   `WHITE_PEN`, `BLACK_PEN`, `NULL_PEN`, `DC_BRUSH`, `DC_PEN`, `OEM_FIXED_FONT`,
///   `ANSI_FIXED_FONT`, `ANSI_VAR_FONT`, `SYSTEM_FONT`, `SYSTEM_FIXED_FONT`,
///   `DEVICE_DEFAULT_FONT`, and `DEFAULT_GUI_FONT`.
///
/// # Safety
/// The caller must pass a valid stock object index expected by the Win32 API contract.
/// Returned handles are owned by the runtime and must not be freed with `delete_object`.
///
/// # Returns
/// Returns the handle for the requested stock object — one index answers one handle,
/// named again by every later call — or 0 for an index the stock table leaves out.
/// The palette index (15) and the bitmap faces answer 0: palettes and the metafile
/// and printing categories are differential-lane picks of their own (roadmap R14).
pub unsafe fn get_stock_object(state: &mut GdiState, object: i32) -> usize {
    if let Some(existing) = state.stock_objects.get(&object) {
        return *existing;
    }

    let Some(gdi_object) = stock_object_for_index(object) else {
        return 0;
    };

    let handle = state.alloc_handle();
    state.objects.insert(handle, gdi_object);
    state.stock_objects.insert(object, handle);

    let detail = format!(r#"{{"handle":{},"stock_index":{}}}"#, handle, object);
    rine_types::dev_notify!(on_handle_created(handle as i64, "GdiStockObject", &detail));

    handle
}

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
pub unsafe fn create_compatible_dc(state: &mut GdiState, _hdc: usize) -> usize {
    let dc_handle = state.alloc_handle();

    let mut dc = DeviceContext::default();

    let default_bitmap_handle = state.alloc_handle();
    dc.selected_bitmap = Some(default_bitmap_handle);
    dc.owned_objects.push(default_bitmap_handle);
    let default_bitmap = Bitmap::new(1, 1).unwrap();
    notify_bitmap_alloc(default_bitmap_handle, &default_bitmap);
    state
        .objects
        .insert(default_bitmap_handle, GdiObject::Bitmap(default_bitmap));
    // The new memory DC selects its default bitmap: the selection traffic
    // lets the state provider name the DC on the bitmap's object row
    // (issue #79, roadmap R8h).
    rine_types::dev_notify!(on_object_selected(
        dc_handle as i64,
        default_bitmap_handle as i64
    ));

    // Windows selects a stock pen and a stock brush into a new memory DC, so
    // a guest's first `SelectObject` of either answers the object it replaced.
    // The stock handles stay out of `owned_objects`: the runtime owns them, and
    // `delete_dc` must not free them (issue #119).
    let stock_pen = get_stock_object(state, BLACK_PEN);
    let stock_brush = get_stock_object(state, WHITE_BRUSH);
    dc.selected_pen = Some(stock_pen);
    dc.selected_brush = Some(stock_brush);

    state.dcs.insert(dc_handle, dc);

    let detail = format!(r#"{{"hdc":{}}}"#, dc_handle);
    rine_types::dev_notify!(on_handle_created(dc_handle as i64, "GdiDc", &detail));

    dc_handle
}

/// Registers a window device context for `hwnd` in the one DC table and
/// returns its handle from the one allocator.
///
/// This is the seam `GetDC`/`GetWindowDC`/`BeginPaint` in user32 acquire
/// through, so every DC — window, paint, and memory — is a member of the
/// same table. The window's surface — sized from its client rectangle — is
/// created on first acquire, and every DC acquired for the window draws
/// into it (see [`GdiState::window_surface`]).
///
/// # Arguments
/// * `hwnd`: The raw window handle the DC is acquired for. The caller owns
///   window validation; this module only records the binding.
/// * `width` / `height`: The window's client-rectangle size. The caller
///   (user32) owns window geometry; this module sizes the surface from it.
///   A window with no usable client area (zero or negative) has no surface
///   and its DCs can only report metrics, not ink.
///
/// # Notes
/// `hwnd` is recorded without validation; window lifetime is the caller's
/// (user32's) contract, not this module's.
///
/// # Returns
/// The new window DC handle.
pub fn acquire_window_dc(state: &mut GdiState, hwnd: usize, width: i32, height: i32) -> usize {
    let dc_handle = state.alloc_handle();

    state.ensure_window_surface(hwnd, width, height);
    state.dcs.insert(
        dc_handle,
        DeviceContext {
            kind: DcKind::Window { hwnd },
            ..Default::default()
        },
    );

    let detail = format!(r#"{{"hdc":{},"hwnd":{}}}"#, dc_handle, hwnd);
    rine_types::dev_notify!(on_handle_created(dc_handle as i64, "WindowDc", &detail));

    dc_handle
}

/// Releases a window DC from the one DC table.
///
/// # Arguments
/// * `hdc`: The DC handle to release.
/// * `hwnd`: The window the DC must have been acquired for.
///
/// # Returns
/// `true` when the handle was a window DC of that window and was removed;
/// `false` for unknown handles, already-released DCs, memory DCs, and DCs
/// acquired for a different window.
pub fn release_window_dc(state: &mut GdiState, hdc: usize, hwnd: usize) -> bool {
    match state.dcs.get(&hdc) {
        Some(dc) if dc.owner_hwnd() == Some(hwnd) => {}
        _ => {
            set_last_error(ERROR_INVALID_HANDLE);
            return false;
        }
    }

    state.dcs.remove(&hdc);
    rine_types::dev_notify!(on_handle_closed(hdc as i64));
    true
}

/// Releases the device contexts and the surface owned by a window.
///
/// Window destroy calls this: every record bound to `hwnd` leaves the one DC
/// table and the surface those DCs drew into goes with them. A recycled HWND
/// number therefore never inherits a destroyed window's records: the freed
/// handle answers with the documented failure.
///
/// # Arguments
/// * `hwnd`: The raw window handle whose records are released.
pub fn release_window_device_contexts(state: &mut GdiState, hwnd: usize) {
    let closed: Vec<usize> = state
        .dcs
        .iter()
        .filter(|(_, dc)| dc.owner_hwnd() == Some(hwnd))
        .map(|(handle, _)| *handle)
        .collect();

    for handle in closed {
        state.dcs.remove(&handle);
        rine_types::dev_notify!(on_handle_closed(handle as i64));
    }
    state.release_window_surface(hwnd);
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
/// or `BOOL::FALSE` if the handle was invalid, if the DC is a window DC
/// (those are released with `release_window_dc`, matching Win32 where
/// `DeleteDC` fails for `GetDC` handles), or if any selected objects are
/// still in use.
pub unsafe fn delete_dc(state: &mut GdiState, hdc: usize) -> BOOL {
    let Some(dc) = state.dcs.get(&hdc) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return BOOL::FALSE;
    };
    if dc.owner_hwnd().is_some() {
        // A window DC is released with `ReleaseDC`, never deleted: the
        // handle is valid but not deletable, which Win32 reports as a
        // failure of the handle argument.
        set_last_error(ERROR_INVALID_HANDLE);
        return BOOL::FALSE;
    }
    let Some(dc) = state.dcs.remove(&hdc) else {
        return BOOL::FALSE;
    };

    for object in dc.owned_objects {
        if let Some(gdi_object) = state.objects.remove(&object) {
            if let GdiObject::Bitmap(bitmap) = &gdi_object {
                notify_bitmap_free(bitmap);
            }
            rine_types::dev_notify!(on_handle_closed(object as i64));
        }
    }

    rine_types::dev_notify!(on_handle_closed(hdc as i64));
    BOOL::TRUE
}

/// Sets the background mix mode for text, hatched brushes, and pen styles in the specified device context.
///
/// # Arguments
/// * `hdc`: A handle to the device context whose background mode will be updated.
/// * `mode`: The requested background mode. Supported values are `TRANSPARENT` and `OPAQUE`.
///
/// # Safety
/// The caller must ensure that `hdc` is a valid device context handle that belongs to this runtime.
/// Passing an invalid handle or unsupported `mode` value causes this function to fail and return 0.
///
/// # Returns
/// Returns the previous background mode on success, or 0 if `hdc` is invalid or `mode` is unsupported.
pub unsafe fn set_bk_mode(state: &mut GdiState, hdc: usize, mode: i32) -> i32 {
    if !is_valid_bk_mode(mode) {
        return 0;
    }

    let Some(dc) = state.dcs.get_mut(&hdc) else {
        return 0;
    };

    let previous = dc.bk_mode;
    dc.bk_mode = mode;
    previous
}

/// Sets the mapping mode for the specified device context.
///
/// # Arguments
/// * `hdc`: A handle to the device context whose mapping mode will be updated.
/// * `mode`: The requested mapping mode. Supported values are `MM_TEXT`, `MM_LOMETRIC`, `MM_HIMETRIC`,
///   `MM_LOENGLISH`, `MM_HIENGLISH`, `MM_TWIPS`, `MM_ISOTROPIC`, and `MM_ANISOTROPIC`.
///
/// # Safety
/// The caller must ensure that `hdc` is a valid device context handle that belongs to this runtime.
/// Passing an invalid handle or unsupported `mode` value causes this function to fail and return 0.
///
/// # Returns
/// Returns the previous mapping mode on success, or 0 if `hdc` is invalid or `mode` is unsupported.
pub unsafe fn set_map_mode(state: &mut GdiState, hdc: usize, mode: i32) -> i32 {
    if !is_valid_map_mode(mode) {
        return 0;
    }

    let Some(dc) = state.dcs.get_mut(&hdc) else {
        return 0;
    };

    let previous = dc.map_mode;
    dc.map_mode = mode;
    previous
}

/// Creates a bitmap compatible with the device that is associated with the specified device context (DC).
///
/// # Arguments
/// * `_hdc`: A handle to a DC. The bitmap created will be compatible with the device associated with this DC.
///   If this handle is NULL, the bitmap will be compatible with the application's current screen.
///   Currently, this parameter is ignored and the created bitmap is always compatible with the application's current screen.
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
pub unsafe fn create_compatible_bitmap(
    state: &mut GdiState,
    _hdc: usize,
    width: i32,
    height: i32,
) -> usize {
    let Some(bitmap) = Bitmap::new(width, height) else {
        return 0;
    };

    let handle = state.alloc_handle();
    notify_bitmap_alloc(handle, &bitmap);
    state.objects.insert(handle, GdiObject::Bitmap(bitmap));
    handle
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
pub unsafe fn create_solid_brush(state: &mut GdiState, color: u32) -> usize {
    let handle = state.alloc_handle();
    let detail = format!(
        r##"{{"handle":{},"color":"#{:06X}"}}"##,
        handle,
        color & 0x00FF_FFFF
    );
    rine_types::dev_notify!(on_handle_created(handle as i64, "GdiBrush", &detail));
    state
        .objects
        .insert(handle, GdiObject::Brush(Brush { color }));
    handle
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
pub unsafe fn create_pen(state: &mut GdiState, style: i32, width: i32, color: u32) -> usize {
    let handle = state.alloc_handle();
    let detail = format!(
        r##"{{"handle":{},"style":{},"width":{},"color":"#{:06X}"}}"##,
        handle,
        style,
        width,
        color & 0x00FF_FFFF
    );
    rine_types::dev_notify!(on_handle_created(handle as i64, "GdiPen", &detail));
    // The style and width travel with the record, not as metadata: the width
    // Windows names (zero, negative, or positive) sizes the band a drawing
    // path paints, and `PS_NULL` draws no pixels.
    state.objects.insert(
        handle,
        GdiObject::Pen(Pen {
            style,
            width: width.saturating_abs().max(1),
            color,
        }),
    );
    handle
}

fn sanitize_face_name(face_name: Option<String>) -> Option<String> {
    face_name.and_then(|name| {
        let trimmed = name.trim_matches(char::from(0)).trim().to_string();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    })
}

#[allow(clippy::too_many_arguments)]
fn create_font_internal(
    state: &mut GdiState,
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
    face_name: Option<String>,
) -> usize {
    let handle = state.alloc_handle();
    let face_name = sanitize_face_name(face_name);

    let detail = format!(
        r#"{{"handle":{},"height":{},"width":{},"weight":{},"italic":{},"underline":{},"strike_out":{},"char_set":{},"quality":{},"face_name":{:?}}}"#,
        handle, height, width, weight, italic, underline, strike_out, char_set, quality, face_name
    );
    rine_types::dev_notify!(on_handle_created(handle as i64, "GdiFont", &detail));

    state.objects.insert(
        handle,
        GdiObject::Font(Font {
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
        }),
    );

    handle
}

/// Creates a logical font from already-decoded parameters.
#[allow(clippy::too_many_arguments)]
pub fn create_font(
    state: &mut GdiState,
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
    face_name: Option<String>,
) -> usize {
    create_font_internal(
        state,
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

/// Creates a logical font from ANSI input parameters.
///
/// # Arguments
/// * `height` - Requested font height, in logical units.
/// * `width` - Requested average character width, in logical units.
/// * `escapement` - Angle between the escapement vector and the x-axis, in tenths of a degree.
/// * `orientation` - Angle between each character's baseline and the x-axis, in tenths of a degree.
/// * `weight` - Requested font weight from 0 through 1000.
/// * `italic` - Nonzero to request an italic font.
/// * `underline` - Nonzero to request an underlined font.
/// * `strike_out` - Nonzero to request a strikeout font.
/// * `char_set` - Character-set identifier.
/// * `out_precision` - Output-precision hint.
/// * `clip_precision` - Clipping-precision hint.
/// * `quality` - Output quality hint.
/// * `pitch_and_family` - Pitch and family flags.
/// * `face_name` - Optional ANSI face-name pointer. Null means no preferred face name.
///
/// # Safety
/// The caller must ensure that `face_name` is null or points to a valid null-terminated ANSI string.
/// The returned handle must be released with `delete_object` when no longer needed.
///
/// # Returns
/// Returns a handle to a logical font object, or 0 if creation fails.
///
/// # Notes
/// This is a partial implementation. Font matching and glyph rasterization are not implemented yet;
/// stored font attributes are currently metadata for API compatibility and future rendering work.
#[allow(clippy::too_many_arguments)]
pub unsafe fn create_font_a(
    state: &mut GdiState,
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
    let face_name = unsafe { face_name.read_string() };
    create_font_internal(
        state,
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

/// Creates a logical font from UTF-16 input parameters.
///
/// # Arguments
/// * `height` - Requested font height, in logical units.
/// * `width` - Requested average character width, in logical units.
/// * `escapement` - Angle between the escapement vector and the x-axis, in tenths of a degree.
/// * `orientation` - Angle between each character's baseline and the x-axis, in tenths of a degree.
/// * `weight` - Requested font weight from 0 through 1000.
/// * `italic` - Nonzero to request an italic font.
/// * `underline` - Nonzero to request an underlined font.
/// * `strike_out` - Nonzero to request a strikeout font.
/// * `char_set` - Character-set identifier.
/// * `out_precision` - Output-precision hint.
/// * `clip_precision` - Clipping-precision hint.
/// * `quality` - Output quality hint.
/// * `pitch_and_family` - Pitch and family flags.
/// * `face_name` - Optional UTF-16 face-name pointer. Null means no preferred face name.
///
/// # Safety
/// The caller must ensure that `face_name` is null or points to a valid null-terminated UTF-16 string.
/// The returned handle must be released with `delete_object` when no longer needed.
///
/// # Returns
/// Returns a handle to a logical font object, or 0 if creation fails.
///
/// # Notes
/// This is a partial implementation. Font matching and glyph rasterization are not implemented yet;
/// stored font attributes are currently metadata for API compatibility and future rendering work.
#[allow(clippy::too_many_arguments)]
pub unsafe fn create_font_w(
    state: &mut GdiState,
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
    let face_name = unsafe { face_name.read_string() };
    create_font_internal(
        state,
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

/// Selects an object into the specified device context (DC). The new object replaces the previous object of the same type.
///
/// # Arguments
/// * `hdc`: A handle to the DC into which the object will be selected.
///   This accepts any DC in the one table: a memory DC from `create_compatible_dc` or a
///   window/paint DC from `acquire_window_dc`.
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
pub unsafe fn select_object(state: &mut GdiState, hdc: usize, object: usize) -> usize {
    enum SelectedObjectKind {
        Bitmap,
        Brush,
        Pen,
        Font,
    }

    let object_kind = match state.objects.get(&object) {
        Some(GdiObject::Bitmap(_)) => SelectedObjectKind::Bitmap,
        Some(GdiObject::Brush(_)) => SelectedObjectKind::Brush,
        Some(GdiObject::Pen(_)) => SelectedObjectKind::Pen,
        Some(GdiObject::Font(_)) => SelectedObjectKind::Font,
        None => {
            set_last_error(ERROR_INVALID_HANDLE);
            return 0;
        }
    };

    let Some(dc) = state.dcs.get_mut(&hdc) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return 0;
    };

    let previous = match object_kind {
        SelectedObjectKind::Bitmap => dc.selected_bitmap.replace(object).unwrap_or(0),
        SelectedObjectKind::Brush => dc.selected_brush.replace(object).unwrap_or(0),
        SelectedObjectKind::Pen => dc.selected_pen.replace(object).unwrap_or(0),
        SelectedObjectKind::Font => dc.selected_font.replace(object).unwrap_or(0),
    };
    // The selection crossed the plugin boundary as a row the state provider
    // folds onto the object's GDI row (issue #79, roadmap R8h).
    rine_types::dev_notify!(on_object_selected(hdc as i64, object as i64));
    previous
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
pub unsafe fn delete_object(state: &mut GdiState, object: usize) -> BOOL {
    if state
        .stock_objects
        .values()
        .any(|stock_handle| *stock_handle == object)
    {
        return BOOL::FALSE;
    }

    if object_selected_by_any_dc(state, object) {
        return BOOL::FALSE;
    }

    if let Some(gdi_object) = state.objects.remove(&object) {
        if let GdiObject::Bitmap(bitmap) = &gdi_object {
            notify_bitmap_free(bitmap);
        }
        rine_types::dev_notify!(on_handle_closed(object as i64));
        BOOL::TRUE
    } else {
        BOOL::FALSE
    }
}

/// Reports the charset of the font a device context currently selects
/// (`GetTextCharset`).
///
/// # Arguments
/// * `hdc` - A handle to the device context whose font to report.
///
/// # Returns
/// The charset the guest asked the selected font for, carried as the guest
/// passed it to `CreateFont*`. A device context with no font selected
/// answers 0, consistent with the default UI fallback the text entries
/// already use.
pub fn get_text_charset(state: &GdiState, hdc: usize) -> i32 {
    selected_font(state, hdc).map_or(0, |font| font.char_set as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::GdiObject;
    use crate::ops::{get_text_extent_point, text_out};
    use crate::state::{GDI_HANDLE_BASE, GdiState};
    use std::ffi::CString;

    fn lpcstr_from_ptr(ptr: *const u8) -> LPCSTR {
        unsafe { std::mem::transmute(ptr) }
    }

    fn lpcwstr_from_ptr(ptr: *const u16) -> LPCWSTR {
        unsafe { std::mem::transmute(ptr) }
    }

    fn font(state: &mut GdiState, height: i32, face_name: Option<String>) -> usize {
        create_font(
            state, height, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, face_name,
        )
    }

    // ---------------------------------------------------------------------
    // One device-context table, one handle allocator.
    // ---------------------------------------------------------------------

    #[test]
    fn every_gdi_handle_comes_from_the_one_allocator() {
        let mut state = GdiState::default();

        let dc = unsafe { create_compatible_dc(&mut state, 0) };
        let bitmap = unsafe { create_compatible_bitmap(&mut state, dc, 4, 4) };
        let window_dc = acquire_window_dc(&mut state, 0x4242, 20, 10);

        for handle in [dc, bitmap, window_dc] {
            assert!(handle >= GDI_HANDLE_BASE, "handle {handle} below base");
        }
        // Allocation is monotonic in call order, and no kind shares another's value.
        assert!(dc < bitmap && bitmap < window_dc);
    }

    #[test]
    fn window_dc_is_a_member_of_the_one_table() {
        let mut state = GdiState::default();
        let hdc = acquire_window_dc(&mut state, 0x111, 20, 10);

        let brush1 = unsafe { create_solid_brush(&mut state, 0x002040) };
        let brush2 = unsafe { create_solid_brush(&mut state, 0x004060) };

        // The DC is in the table: selects against it succeed, and the second
        // select hands back the first brush — the object it replaced.
        assert_eq!(unsafe { select_object(&mut state, hdc, brush1) }, 0);
        assert_eq!(unsafe { select_object(&mut state, hdc, brush2) }, brush1);
    }

    #[test]
    fn window_dc_accepts_select_object_and_returns_previous_of_same_kind() {
        let mut state = GdiState::default();
        let hdc = acquire_window_dc(&mut state, 0x111, 20, 10);

        let font1 = font(&mut state, -12, Some("Consolas".into()));
        let font2 = font(&mut state, -30, None);
        assert_ne!(font1, 0);
        assert_ne!(font2, 0);

        // Nothing was selected for that kind yet, so the first select returns 0.
        assert_eq!(unsafe { select_object(&mut state, hdc, font1) }, 0);
        // The second select hands back exactly the object it replaced.
        assert_eq!(unsafe { select_object(&mut state, hdc, font2) }, font1);
    }

    #[test]
    fn select_object_rejects_foreign_handles_against_a_window_dc() {
        let mut state = GdiState::default();
        let hdc = acquire_window_dc(&mut state, 0x111, 20, 10);
        let other_dc = unsafe { create_compatible_dc(&mut state, 0) };

        assert_eq!(unsafe { select_object(&mut state, hdc, 0xDEAD) }, 0);
        assert_eq!(unsafe { select_object(&mut state, hdc, other_dc) }, 0);
        assert_eq!(unsafe { select_object(&mut state, 0xDEAD, 0xDEAD) }, 0);
    }

    #[test]
    fn delete_dc_fails_for_window_dcs_and_succeeds_for_memory_dcs() {
        let mut state = GdiState::default();
        let window_dc = acquire_window_dc(&mut state, 0x111, 20, 10);
        let memory_dc = unsafe { create_compatible_dc(&mut state, 0) };

        assert_eq!(unsafe { delete_dc(&mut state, window_dc) }, BOOL::FALSE);
        assert_eq!(unsafe { delete_dc(&mut state, memory_dc) }, BOOL::TRUE);
    }

    #[test]
    fn release_window_dc_requires_the_acquiring_hwnd() {
        let mut state = GdiState::default();
        let hdc = acquire_window_dc(&mut state, 0x111, 20, 10);
        let memory_dc = unsafe { create_compatible_dc(&mut state, 0) };

        assert!(!release_window_dc(&mut state, hdc, 0x999));
        assert!(!release_window_dc(&mut state, memory_dc, 0x111));
        assert!(release_window_dc(&mut state, hdc, 0x111));
        // A released DC is gone from the table: double release fails.
        assert!(!release_window_dc(&mut state, hdc, 0x111));
        assert_eq!(unsafe { select_object(&mut state, hdc, 1) }, 0);
    }

    #[test]
    fn destroying_a_window_drops_its_dcs_and_surface_from_the_table() {
        let mut state = GdiState::default();
        let first = acquire_window_dc(&mut state, 0x111, 20, 10);
        let second = acquire_window_dc(&mut state, 0x111, 20, 10);
        let other = acquire_window_dc(&mut state, 0x222, 20, 10);
        let memory = unsafe { create_compatible_dc(&mut state, 0) };

        // The window was destroyed without releasing its DCs: the records go
        // with it, so a recycled HWND can never inherit them.
        release_window_device_contexts(&mut state, 0x111);

        // The released records reject every drawing and object call…
        assert_eq!(text_out(&mut state, first, 0, 0, "x"), BOOL::FALSE);
        assert_eq!(text_out(&mut state, second, 0, 0, "x"), BOOL::FALSE);
        assert_eq!(unsafe { select_object(&mut state, first, 1) }, 0);
        assert!(get_text_extent_point(&state, first, "x").is_none());
        // …and the surface the window owned is gone, too.
        assert!(state.window_surface(0x111).is_none());

        // Other windows' and memory DCs stay usable.
        assert!(get_text_extent_point(&state, other, "x").is_some());
        let brush = unsafe { create_solid_brush(&mut state, 0x002040) };
        // The memory DC answers the stock white brush Windows selects into it.
        assert_ne!(unsafe { select_object(&mut state, memory, brush) }, 0);
    }

    #[test]
    fn released_records_report_the_documented_failure_with_last_error() {
        let mut state = GdiState::default();
        let window_dc = acquire_window_dc(&mut state, 0x111, 20, 10);
        release_window_device_contexts(&mut state, 0x111);

        rine_types::last_error::set_last_error(rine_types::errors::ERROR_SUCCESS);

        assert_eq!(unsafe { select_object(&mut state, window_dc, 1) }, 0);
        assert_eq!(
            rine_types::last_error::get_last_error(),
            rine_types::errors::ERROR_INVALID_HANDLE
        );

        // DeleteDC of a destroyed window's DC — and of the window DC while
        // still bound — both fail as invalid-handle for the guest.
        assert_eq!(unsafe { delete_dc(&mut state, window_dc) }, BOOL::FALSE);
        assert_eq!(
            rine_types::last_error::get_last_error(),
            rine_types::errors::ERROR_INVALID_HANDLE
        );
        let live_dc = acquire_window_dc(&mut state, 0x222, 20, 10);
        assert_eq!(unsafe { delete_dc(&mut state, live_dc) }, BOOL::FALSE);
        assert_eq!(
            rine_types::last_error::get_last_error(),
            rine_types::errors::ERROR_INVALID_HANDLE
        );

        // Wrong-owner release fails the same documented way.
        assert!(!release_window_dc(&mut state, live_dc, 0x333));
        assert_eq!(
            rine_types::last_error::get_last_error(),
            rine_types::errors::ERROR_INVALID_HANDLE
        );
    }

    #[test]
    fn delete_object_fails_while_selected() {
        let mut state = GdiState::default();
        unsafe {
            let dc = create_compatible_dc(&mut state, 0);
            let bitmap = create_compatible_bitmap(&mut state, dc, 4, 4);
            assert_ne!(select_object(&mut state, dc, bitmap), 0);
            assert_eq!(delete_object(&mut state, bitmap), BOOL::FALSE);
            assert_eq!(delete_dc(&mut state, dc), BOOL::TRUE);
            assert_eq!(delete_object(&mut state, bitmap), BOOL::TRUE);
        }
    }

    #[test]
    fn set_bk_mode_updates_state_and_returns_previous_mode() {
        let mut state = GdiState::default();
        unsafe {
            let dc = create_compatible_dc(&mut state, 0);
            assert_eq!(set_bk_mode(&mut state, dc, TRANSPARENT), OPAQUE);
            assert_eq!(set_bk_mode(&mut state, dc, OPAQUE), TRANSPARENT);
            assert_eq!(delete_dc(&mut state, dc), BOOL::TRUE);
        }
    }

    #[test]
    fn set_bk_mode_rejects_invalid_mode_and_invalid_dc() {
        let mut state = GdiState::default();
        unsafe {
            let dc = create_compatible_dc(&mut state, 0);
            assert_eq!(set_bk_mode(&mut state, dc, 99), 0);
            assert_eq!(set_bk_mode(&mut state, 0xDEADBEEF, OPAQUE), 0);
            assert_eq!(delete_dc(&mut state, dc), BOOL::TRUE);
        }
    }

    #[test]
    fn set_map_mode_updates_state_and_returns_previous_mode() {
        let mut state = GdiState::default();
        unsafe {
            let dc = create_compatible_dc(&mut state, 0);
            assert_eq!(set_map_mode(&mut state, dc, MM_ISOTROPIC), MM_TEXT);
            assert_eq!(set_map_mode(&mut state, dc, MM_ANISOTROPIC), MM_ISOTROPIC);
            assert_eq!(delete_dc(&mut state, dc), BOOL::TRUE);
        }
    }

    #[test]
    fn set_map_mode_rejects_invalid_mode_and_invalid_dc() {
        let mut state = GdiState::default();
        unsafe {
            let dc = create_compatible_dc(&mut state, 0);
            assert_eq!(set_map_mode(&mut state, dc, 0), 0);
            assert_eq!(set_map_mode(&mut state, 0xDEADBEEF, MM_TEXT), 0);
            assert_eq!(delete_dc(&mut state, dc), BOOL::TRUE);
        }
    }

    #[test]
    fn get_stock_object_returns_stable_handle_for_supported_index() {
        let mut state = GdiState::default();
        unsafe {
            let first = get_stock_object(&mut state, WHITE_BRUSH);
            let second = get_stock_object(&mut state, WHITE_BRUSH);
            assert_ne!(first, 0);
            assert_eq!(first, second);
        }
    }

    #[test]
    fn get_stock_object_returns_zero_for_index_outside_the_table() {
        // The gap at 9, the default palette at 15, the bitmap face at 20,
        // the bitmap faces the track names by hand, and an index past the
        // whole table: the pen, brush, and font entries answer, and nothing
        // else does. Palettes and the metafile and printing categories are
        // differential-lane picks (roadmap R14).
        let mut state = GdiState::default();
        unsafe {
            for index in [9, 15, 20, 21, 32759, 32767, 100] {
                assert_eq!(get_stock_object(&mut state, index), 0, "index {index}");
            }
        }
    }

    #[test]
    fn every_stock_font_index_answers_a_logical_font_object() {
        let mut state = GdiState::default();
        for index in [
            OEM_FIXED_FONT,
            ANSI_FIXED_FONT,
            ANSI_VAR_FONT,
            SYSTEM_FONT,
            SYSTEM_FIXED_FONT,
            DEVICE_DEFAULT_FONT,
            DEFAULT_GUI_FONT,
        ] {
            let handle = unsafe { get_stock_object(&mut state, index) };
            assert_ne!(handle, 0, "stock font index {index} answers an object");
            match state.objects.get(&handle) {
                Some(GdiObject::Font(_)) => {}
                _ => panic!("stock font index {index} answers a font object"),
            }
        }
    }

    #[test]
    fn one_stock_font_index_answers_one_handle_re_read_as_the_same_object() {
        let mut state = GdiState::default();
        let first = unsafe { get_stock_object(&mut state, ANSI_FIXED_FONT) };
        let second = unsafe { get_stock_object(&mut state, ANSI_FIXED_FONT) };
        assert_ne!(first, 0);
        assert_eq!(first, second);

        // Neighbouring indexes answer their own objects, not the answer the
        // first index already gave.
        let neighbour = unsafe { get_stock_object(&mut state, OEM_FIXED_FONT) };
        assert_ne!(neighbour, 0);
        assert_ne!(first, neighbour);
    }

    #[test]
    fn stock_font_records_carry_the_face_and_metrics_the_reference_engine_names() {
        // The reference engine's own answers for the stock fonts, so that a
        // later fixture reading the object back sees the record on both
        // engines (issue #118, roadmap R14).
        let mut state = GdiState::default();
        for (index, (height, width, weight, face_name)) in [
            (OEM_FIXED_FONT, (12, 0, 400, "")),
            (ANSI_FIXED_FONT, (12, 0, 400, "Courier")),
            (ANSI_VAR_FONT, (12, 0, 400, "MS Sans Serif")),
            (SYSTEM_FONT, (16, 7, 700, "System")),
            (SYSTEM_FIXED_FONT, (16, 0, 400, "Courier")),
            (DEVICE_DEFAULT_FONT, (16, 0, 700, "System")),
            (DEFAULT_GUI_FONT, (-11, 0, 400, "MS Shell Dlg")),
        ] {
            let handle = unsafe { get_stock_object(&mut state, index) };
            let font = match state.objects.get(&handle) {
                Some(GdiObject::Font(font)) => font,
                _ => panic!("stock font index {index} answers a font object"),
            };
            assert_eq!(font.height, height, "height for index {index}");
            assert_eq!(font.width, width, "width for index {index}");
            assert_eq!(font.weight, weight, "weight for index {index}");
            assert_eq!(
                font.face_name.as_deref().unwrap_or_default(),
                face_name,
                "face name for index {index}"
            );
        }
    }

    #[test]
    fn get_text_charset_answers_the_selected_font_record_charset() {
        // The charset comes from the record the guest selected, not a
        // guess: the entry carries the record's own charset. With no font
        // selected the entry answers 0, the default UI fallback's value.
        let mut state = GdiState::default();
        unsafe {
            let dc = acquire_window_dc(&mut state, 0x111, 60, 40);
            assert_eq!(get_text_charset(&state, dc), 0, "default UI fallback");

            let font = create_font(
                &mut state, -16, 0, 0, 0, 700, 0, 0, 0, 0x004E, 0, 0, 0, 0, None,
            );
            select_object(&mut state, dc, font);
            assert_eq!(get_text_charset(&state, dc), 0x4E);
        }
    }

    #[test]
    fn a_stock_font_selects_and_deletes_like_a_create_font_object() {
        let mut state = GdiState::default();
        unsafe {
            let dc = create_compatible_dc(&mut state, 0);
            let font = get_stock_object(&mut state, DEFAULT_GUI_FONT);
            assert_eq!(select_object(&mut state, dc, font), 0);
            // The runtime owns the stock handle: deleting it is refused
            // while it is selected, and refused afterwards as well.
            assert_eq!(delete_object(&mut state, font), BOOL::FALSE);
            assert_eq!(delete_dc(&mut state, dc), BOOL::TRUE);
            assert_eq!(delete_object(&mut state, font), BOOL::FALSE);
        }
    }

    #[test]
    fn delete_object_rejects_stock_object_handles() {
        let mut state = GdiState::default();
        unsafe {
            let stock = get_stock_object(&mut state, BLACK_PEN);
            assert_ne!(stock, 0);
            assert_eq!(delete_object(&mut state, stock), BOOL::FALSE);
        }
    }

    #[test]
    fn a_new_memory_dc_comes_with_a_stock_pen_and_brush_selected() {
        // Windows selects a stock pen and a stock brush into a new memory DC,
        // so the first `SelectObject` of either answers the object it replaced
        // (issue #119, roadmap R14).
        let mut state = GdiState::default();
        unsafe {
            let dc = create_compatible_dc(&mut state, 0);

            let brush = create_solid_brush(&mut state, 0x002040);
            let previous_brush = select_object(&mut state, dc, brush);
            assert_ne!(previous_brush, 0, "the DC names its stock brush");
            // The runtime owns the stock handle it handed back.
            assert_eq!(delete_object(&mut state, previous_brush), BOOL::FALSE);

            let pen = create_pen(&mut state, PS_SOLID, 1, 0x0000_00FF);
            let previous_pen = select_object(&mut state, dc, pen);
            assert_ne!(previous_pen, 0, "the DC names its stock pen");
            assert_eq!(delete_object(&mut state, previous_pen), BOOL::FALSE);

            // A later select answers the object the guest created itself.
            let other_pen = create_pen(&mut state, PS_SOLID, 2, 0x0000_00FF);
            assert_eq!(select_object(&mut state, dc, other_pen), pen);

            // The DC still frees its own bitmap and leaves the stock objects.
            assert_eq!(delete_dc(&mut state, dc), BOOL::TRUE);
        }
    }

    #[test]
    fn create_font_a_creates_font_object_with_face_name() {
        let mut state = GdiState::default();
        unsafe {
            let face = CString::new("Arial").unwrap();
            let font = create_font_a(
                &mut state,
                18,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                1,
                0,
                0,
                0,
                0,
                lpcstr_from_ptr(face.as_ptr() as *const u8),
            );
            assert_ne!(font, 0);

            match state.objects.get(&font) {
                Some(GdiObject::Font(f)) => {
                    assert_eq!(f.height, 18);
                    assert_eq!(f.weight, 400);
                    assert_eq!(f.face_name.as_deref(), Some("Arial"));
                }
                _ => panic!("font object missing"),
            }

            assert_eq!(delete_object(&mut state, font), BOOL::TRUE);
        }
    }

    #[test]
    fn create_font_w_allows_select_and_delete_lifecycle() {
        let mut state = GdiState::default();
        unsafe {
            let dc = create_compatible_dc(&mut state, 0);

            let face1: Vec<u16> = "Consolas".encode_utf16().chain([0]).collect();
            let face2: Vec<u16> = "Tahoma".encode_utf16().chain([0]).collect();

            let font_a = create_font_w(
                &mut state,
                16,
                0,
                0,
                0,
                500,
                1,
                0,
                0,
                1,
                0,
                0,
                0,
                0,
                lpcwstr_from_ptr(face1.as_ptr()),
            );
            let font_b = create_font_w(
                &mut state,
                14,
                0,
                0,
                0,
                300,
                0,
                0,
                0,
                1,
                0,
                0,
                0,
                0,
                lpcwstr_from_ptr(face2.as_ptr()),
            );
            assert_ne!(font_a, 0);
            assert_ne!(font_b, 0);

            assert_eq!(select_object(&mut state, dc, font_a), 0);
            assert_eq!(delete_object(&mut state, font_a), BOOL::FALSE);
            assert_eq!(select_object(&mut state, dc, font_b), font_a);
            assert_eq!(delete_object(&mut state, font_a), BOOL::TRUE);

            assert_eq!(delete_dc(&mut state, dc), BOOL::TRUE);
            assert_eq!(delete_object(&mut state, font_b), BOOL::TRUE);
        }
    }
}
