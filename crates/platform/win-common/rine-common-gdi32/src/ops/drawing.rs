use super::*;

use crate::fonts::{TextRender, rasterize_text};
use crate::surface::PixelSurface;
use rine_types::errors::ERROR_INVALID_HANDLE;
use rine_types::last_error::set_last_error;

/// Inks the glyph coverage laid out by the module's one text renderer
/// ([`rasterize_text`]) onto a drawing target: a [`Surface`] for the
/// window-DC path, a [`Bitmap`] for the memory-DC path. The reference
/// point (`x`, `y`) is the top-left of the first character. Returns `false`
/// when the renderer had no face to ink, so the caller can report the failure
/// instead of an empty success.
pub(crate) fn draw_glyphs_on<S: PixelSurface + ?Sized>(
    target: &mut S,
    x: i32,
    y: i32,
    text: &str,
    render: &TextRender,
) -> bool {
    let Some(glyphs) = rasterize_text(render, x, y, text) else {
        return false;
    };
    for glyph in glyphs {
        for row in 0..glyph.height {
            let py = glyph.y + row as i32;
            for col in 0..glyph.width {
                let coverage = glyph.coverage[row * glyph.width + col] as u32;
                if coverage == 0 {
                    continue;
                }
                let px = glyph.x + col as i32;
                let Some(index) = target.surface_index(px, py) else {
                    continue;
                };

                // `TextOut` inks premultiplied black at the glyph's
                // coverage, alpha-composited over what the target holds.
                let dest = target.surface_pixels()[index];
                let dest_alpha = dest >> 24;
                let alpha = coverage + dest_alpha * (255 - coverage) / 255;
                let fade = 255 - coverage;
                let red = ((dest >> 16) & 0xFF) * fade / 255;
                let green = ((dest >> 8) & 0xFF) * fade / 255;
                let blue = (dest & 0xFF) * fade / 255;
                target.surface_pixels()[index] = (alpha << 24) | (red << 16) | (green << 8) | blue;
            }
        }
    }
    true
}

/// Fills the rectangle with `color`, clipped to the target.
pub(crate) fn fill_rect<S: PixelSurface + ?Sized>(
    target: &mut S,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    color: u32,
) {
    for y in top..bottom {
        for x in left..right {
            let Some(index) = target.surface_index(x, y) else {
                continue;
            };
            target.surface_pixels()[index] = color;
        }
    }
}

/// Draws the one-pixel border of the rectangle with `color`.
pub(crate) fn frame_rect<S: PixelSurface + ?Sized>(
    target: &mut S,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    color: u32,
) {
    if right - left <= 0 || bottom - top <= 0 {
        return;
    }
    for x in left..right {
        for y in top..bottom {
            let edge = x == left || x == right - 1 || y == top || y == bottom - 1;
            if !edge {
                continue;
            }
            let Some(index) = target.surface_index(x, y) else {
                continue;
            };
            target.surface_pixels()[index] = color;
        }
    }
}

// ---------------------------------------------------------------------------
// The window-surface half of the drawing interface.
//
// The composition path (`rine-common-user32`) draws control chrome through
// these operations, into the same [`Surface`] the window's device contexts
// draw into — so a guest's `TextOut` and the chrome of its controls land on
// one surface, and the present path has a single thing to composite.
// ---------------------------------------------------------------------------

/// Makes sure the window has a client-area surface of `width` x `height`
/// (the caller — user32 — owns the window geometry). Returns `false` when
/// the dimensions cannot name a surface.
pub fn ensure_window_surface(state: &mut GdiState, hwnd: usize, width: i32, height: i32) -> bool {
    state.ensure_window_surface(hwnd, width, height)
}

/// Discards the window's surface; called when the window is destroyed.
pub fn release_window_surface(state: &mut GdiState, hwnd: usize) {
    state.release_window_surface(hwnd);
}

/// The pixels of the window's surface as (width, height, ARGB32), for the
/// present path to composite.
pub fn window_surface_pixels(state: &GdiState, hwnd: usize) -> Option<(u32, u32, Vec<u32>)> {
    let surface = state.window_surface(hwnd)?;
    Some((
        surface.width() as u32,
        surface.height() as u32,
        surface.pixels().to_vec(),
    ))
}

/// Fills the window's surface inside `rect` with `color`.
pub fn fill_window_surface(state: &mut GdiState, hwnd: usize, rect: &Rect, color: u32) -> bool {
    let Some(surface) = state.window_surfaces.get_mut(&hwnd) else {
        return false;
    };
    fill_rect(surface, rect.left, rect.top, rect.right, rect.bottom, color);
    true
}

/// Draws the one-pixel border of `rect` on the window's surface.
pub fn frame_window_surface(state: &mut GdiState, hwnd: usize, rect: &Rect, color: u32) -> bool {
    let Some(surface) = state.window_surfaces.get_mut(&hwnd) else {
        return false;
    };
    frame_rect(surface, rect.left, rect.top, rect.right, rect.bottom, color);
    true
}

/// Inks `text` at (`x`, `y`) on the window's surface with the renderer the
/// composition path resolved from the control's `WM_GETFONT` font.
pub fn text_on_window_surface(
    state: &mut GdiState,
    hwnd: usize,
    x: i32,
    y: i32,
    text: &str,
    render: &TextRender,
) -> bool {
    let Some(surface) = state.window_surfaces.get_mut(&hwnd) else {
        return false;
    };
    draw_glyphs_on(surface, x, y, text, render)
}

/// Copies the whole surface of the window `src_hwnd` onto the surface of
/// `dst_hwnd` at (`left`, `top`) — the composition step that shows a child's
/// own drawing (a `BitBlt` onto its DC) inside the top-level frame (issue #4).
///
/// Returns `false` when either window has no surface yet; pixels outside the
/// destination are clipped.
pub fn blit_window_surface(
    state: &mut GdiState,
    src_hwnd: usize,
    dst_hwnd: usize,
    left: i32,
    top: i32,
) -> bool {
    // Snapshot the source pixels: a window can be blitted onto itself, which
    // a split borrow of the surface table could not express.
    let Some(source) = state.window_surfaces.get(&src_hwnd) else {
        return false;
    };
    let (source_width, source_height) = (source.width(), source.height());
    let source_pixels = source.pixels().to_vec();

    let Some(surface) = state.window_surfaces.get_mut(&dst_hwnd) else {
        return false;
    };
    for y in 0..source_height {
        for x in 0..source_width {
            let Some(index) = surface.surface_index(x as i32 + left, y as i32 + top) else {
                continue;
            };
            surface.surface_pixels()[index] = source_pixels[y * source_width + x];
        }
    }
    true
}

/// The drawing target a `BitBlt` side resolves to: the selected bitmap for a
/// memory DC, the window's own surface for a window DC.
enum BlitTarget {
    Surface(usize),
    Bitmap(usize),
}

/// Resolves one `BitBlt` side through its [`DcKind`], exactly like [`text_out`]
/// dispatches: a memory DC draws through its selected bitmap, a window DC
/// through the surface its window owns. A window DC whose window has no usable
/// client area has no surface, so it cannot take (or give) pixels.
fn resolve_blit_target(state: &GdiState, hdc: usize) -> Option<BlitTarget> {
    let dc = state.dcs.get(&hdc)?;
    match dc.kind {
        DcKind::Memory => Some(BlitTarget::Bitmap(dc.selected_bitmap?)),
        DcKind::Window { hwnd } if state.window_surfaces.contains_key(&hwnd) => {
            Some(BlitTarget::Surface(hwnd))
        }
        DcKind::Window { .. } => None,
    }
}

/// The pixel index of (`x`, `y`) in a `width` x `height` surface, or `None`
/// when the point lies outside it.
fn blit_pixel_index(width: usize, height: usize, x: i32, y: i32) -> Option<usize> {
    let Ok(x) = usize::try_from(x) else {
        return None;
    };
    let Ok(y) = usize::try_from(y) else {
        return None;
    };
    if x >= width || y >= height {
        return None;
    }
    Some(y * width + x)
}

/// Applies one stock raster operation to one ARGB pixel. `SRCCOPY` copies the
/// source pixel verbatim; every other operation combines whole ARGB words and
/// forces the result opaque, since a Windows surface holds no alpha.
fn apply_raster_op(rop: u32, src: u32, dst: u32, pattern: u32) -> Option<u32> {
    let combined = match rop {
        r if r == SRCCOPY => return Some(src),
        r if r == SRCPAINT => src | dst,
        r if r == SRCAND => src & dst,
        r if r == SRCINVERT => src ^ dst,
        r if r == SRCERASE => src & !dst,
        r if r == NOTSRCCOPY => !src,
        r if r == NOTSRCERASE => !(src | dst),
        r if r == MERGECOPY => pattern & src,
        r if r == MERGEPAINT => dst | !src,
        r if r == PATCOPY => pattern,
        r if r == PATPAINT => pattern | !dst,
        r if r == PATINVERT => dst ^ pattern,
        r if r == DSTINVERT => !dst,
        r if r == BLACKNESS => 0,
        r if r == WHITENESS => u32::MAX,
        _ => return None,
    };
    Some(combined | 0xFF00_0000)
}

/// Maps a `BitBlt` rop code to one canonical stock operation. Windows
/// documents one spelling; the MinGW w32api header spells four of these
/// operations with different values. A guest built with either toolchain has
/// to see one behavior (issue #4).
fn canonical_raster_op(rop: u32) -> Option<u32> {
    Some(match rop {
        SRCCOPY | SRCCOPY_W32API => SRCCOPY,
        SRCPAINT => SRCPAINT,
        SRCAND => SRCAND,
        SRCINVERT => SRCINVERT,
        SRCERASE | SRCERASE_W32API => SRCERASE,
        NOTSRCCOPY => NOTSRCCOPY,
        NOTSRCERASE => NOTSRCERASE,
        MERGECOPY => MERGECOPY,
        MERGEPAINT | MERGEPAINT_W32API => MERGEPAINT,
        PATCOPY => PATCOPY,
        PATPAINT => PATPAINT,
        PATINVERT => PATINVERT,
        DSTINVERT => DSTINVERT,
        BLACKNESS | BLACKNESS_W32API => BLACKNESS,
        WHITENESS => WHITENESS,
        _ => return None,
    })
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
/// Missing implementation features:
/// - The brush operations (`MERGECOPY`, `PATCOPY`, `PATPAINT`, `PATINVERT`)
///   use the brush selected into the destination DC as their pattern. They
///   ignore the brush's halftone pattern. With no brush selected, the
///   pattern is the stock white brush.
/// - Only the stock operations listed above are honored. Every other `rop`
///   code fails the call, as GDI does for an unsupported code. GDI's
///   DitherBlend `SRC_*` variants are missing from the table.
pub unsafe fn bit_blt(
    state: &mut GdiState,
    hdc_dest: usize,
    dest_rect: Rect,
    hdc_src: usize,
    src_rect: Rect,
    rop: u32,
) -> BOOL {
    let Some(rop) = canonical_raster_op(rop) else {
        return BOOL::FALSE;
    };

    let width = dest_rect.right.saturating_sub(dest_rect.left);
    let height = dest_rect.bottom.saturating_sub(dest_rect.top);
    let src_width = src_rect.right.saturating_sub(src_rect.left);
    let src_height = src_rect.bottom.saturating_sub(src_rect.top);

    if width <= 0 || height <= 0 {
        return BOOL::FALSE;
    }

    if src_width != width || src_height != height {
        return BOOL::FALSE;
    }

    // If either handle names no live DC in the one table — released,
    // foreign, or never created — the call fails with the last error set.
    let dest_target = match resolve_blit_target(state, hdc_dest) {
        Some(target) => target,
        None => {
            set_last_error(ERROR_INVALID_HANDLE);
            return BOOL::FALSE;
        }
    };
    let src_target = match resolve_blit_target(state, hdc_src) {
        Some(target) => target,
        None => {
            set_last_error(ERROR_INVALID_HANDLE);
            return BOOL::FALSE;
        }
    };

    // Snapshot the source pixels: destination and source can name the same
    // bitmap (a DC blotted onto itself), which a split borrow could not express.
    let source = match &src_target {
        BlitTarget::Surface(hwnd) => state
            .window_surfaces
            .get(hwnd)
            .map(|surface| (surface.width(), surface.height(), surface.pixels().to_vec())),
        BlitTarget::Bitmap(handle) => state.objects.get(handle).and_then(|object| match object {
            GdiObject::Bitmap(bitmap) => Some((bitmap.width, bitmap.height, bitmap.pixels.clone())),
            _ => None,
        }),
    };
    let Some((src_width, src_height, src_pixels)) = source else {
        return BOOL::FALSE;
    };

    // The pattern for the brush operations is the brush color selected into
    // the destination DC — opaque white, the stock brush, when none is.
    let pattern = state
        .dcs
        .get(&hdc_dest)
        .and_then(|dc| dc.selected_brush)
        .and_then(|brush| match state.objects.get(&brush) {
            Some(GdiObject::Brush(brush)) => Some((brush.color & 0x00FF_FFFF) | 0xFF00_0000),
            _ => None,
        })
        .unwrap_or(0xFFFF_FFFF);

    let (dest_width, dest_height, dest_pixels) = match &dest_target {
        BlitTarget::Surface(hwnd) => {
            let Some(surface) = state.window_surfaces.get_mut(hwnd) else {
                return BOOL::FALSE;
            };
            (surface.width(), surface.height(), surface.surface_pixels())
        }
        BlitTarget::Bitmap(handle) => {
            let Some(GdiObject::Bitmap(bitmap)) = state.objects.get_mut(handle) else {
                return BOOL::FALSE;
            };
            (bitmap.width, bitmap.height, &mut bitmap.pixels)
        }
    };

    for dy in 0..height {
        for dx in 0..width {
            let Some(dest_index) = blit_pixel_index(
                dest_width,
                dest_height,
                dest_rect.left + dx,
                dest_rect.top + dy,
            ) else {
                continue;
            };
            let src = match blit_pixel_index(
                src_width,
                src_height,
                src_rect.left + dx,
                src_rect.top + dy,
            ) {
                Some(index) => src_pixels[index],
                None => 0,
            };
            let current = dest_pixels[dest_index];
            let Some(combined) = apply_raster_op(rop, src, current, pattern) else {
                return BOOL::FALSE;
            };
            dest_pixels[dest_index] = combined;
        }
    }

    BOOL::TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::GdiObject;
    use crate::ops::constants::{
        BLACKNESS, BLACKNESS_W32API, DSTINVERT, MERGEPAINT_W32API, NOTSRCCOPY, PATCOPY, SRCAND,
        SRCCOPY_W32API, SRCERASE, SRCERASE_W32API, SRCINVERT, SRCPAINT, WHITENESS,
    };
    use crate::ops::text_out;
    use crate::state::COLOR_WINDOW;
    use crate::state::GdiState;

    #[test]
    fn bitblt_copies_surface_pixels() {
        let mut state = GdiState::default();
        unsafe {
            let src_dc = create_compatible_dc(&mut state, 0);
            let dst_dc = create_compatible_dc(&mut state, 0);

            let src_bitmap = create_compatible_bitmap(&mut state, src_dc, 32, 32);
            let dst_bitmap = create_compatible_bitmap(&mut state, dst_dc, 32, 32);
            assert_ne!(src_bitmap, 0);
            assert_ne!(dst_bitmap, 0);

            assert_ne!(select_object(&mut state, src_dc, src_bitmap), 0);
            assert_ne!(select_object(&mut state, dst_dc, dst_bitmap), 0);

            let hello = "Hello";
            assert_eq!(text_out(&mut state, src_dc, 0, 0, hello), BOOL::TRUE);
            assert_eq!(
                bit_blt(
                    &mut state,
                    dst_dc,
                    Rect {
                        left: 0,
                        top: 0,
                        right: 32,
                        bottom: 32,
                    },
                    src_dc,
                    Rect {
                        left: 0,
                        top: 0,
                        right: 32,
                        bottom: 32,
                    },
                    SRCCOPY,
                ),
                BOOL::TRUE
            );

            let src_pixels = match state.objects.get(&src_bitmap) {
                Some(GdiObject::Bitmap(bitmap)) => bitmap.pixels.clone(),
                _ => panic!("source bitmap missing"),
            };
            let dst_pixels = match state.objects.get(&dst_bitmap) {
                Some(GdiObject::Bitmap(bitmap)) => bitmap.pixels.clone(),
                _ => panic!("dest bitmap missing"),
            };

            assert_eq!(src_pixels, dst_pixels);
            assert_eq!(delete_dc(&mut state, src_dc), BOOL::TRUE);
            assert_eq!(delete_dc(&mut state, dst_dc), BOOL::TRUE);
        }
    }

    /// A memory DC with a 16x16 bitmap whose pixels are all `color`.
    unsafe fn mem_dc_with_bitmap(state: &mut GdiState, color: u32) -> usize {
        let dc = create_compatible_dc(state, 0);
        let bitmap = create_compatible_bitmap(state, dc, 16, 16);
        select_object(state, dc, bitmap);
        with_selected_bitmap_mut(state, dc, |bm| bm.pixels.fill(color));
        dc
    }

    fn window_pixel(state: &GdiState, hwnd: usize, x: usize, y: usize) -> u32 {
        let surface = state.window_surface(hwnd).expect("window surface exists");
        surface.pixels()[y * surface.width() + x]
    }

    #[test]
    fn srccopy_copies_the_memory_bitmap_onto_the_window_surface() {
        // Issue #4 seam: the guest draws into a memory DC's bitmap, and
        // BitBlt lands those pixels on the window DC's own surface.
        let mut state = GdiState::default();
        unsafe {
            let mem = mem_dc_with_bitmap(&mut state, 0xFF00_00_FF);
            let win = acquire_window_dc(&mut state, 0x5500, 32, 32);

            assert_eq!(
                bit_blt(
                    &mut state,
                    win,
                    Rect {
                        left: 4,
                        top: 6,
                        right: 20,
                        bottom: 22
                    },
                    mem,
                    Rect {
                        left: 0,
                        top: 0,
                        right: 16,
                        bottom: 16
                    },
                    SRCCOPY,
                ),
                BOOL::TRUE
            );

            // Destination pixels: the blit landed at the destination offset.
            for y in 6..22 {
                for x in 4..20 {
                    assert_eq!(
                        window_pixel(&state, 0x5500, x, y),
                        0xFF00_00_FF,
                        "pixel ({x},{y}) missed the blit"
                    );
                }
            }
            // Outside the destination rectangle, the surface keeps the COLOR_WINDOW
            // background the window started with.
            assert_eq!(window_pixel(&state, 0x5500, 3, 3), COLOR_WINDOW);
            assert_eq!(window_pixel(&state, 0x5500, 25, 27), COLOR_WINDOW);
        }
    }

    #[test]
    fn blackness_fills_the_destination_rectangle_black_on_a_window_surface() {
        // Windows BLACKNESS: fill the destination rectangle with black.
        let mut state = GdiState::default();
        unsafe {
            let mem = mem_dc_with_bitmap(&mut state, 0xFFFF_FFFF);
            let win = acquire_window_dc(&mut state, 0x5510, 16, 16);

            assert_eq!(
                bit_blt(
                    &mut state,
                    win,
                    Rect {
                        left: 0,
                        top: 0,
                        right: 8,
                        bottom: 8
                    },
                    mem,
                    Rect {
                        left: 0,
                        top: 0,
                        right: 8,
                        bottom: 8
                    },
                    BLACKNESS,
                ),
                BOOL::TRUE
            );

            for y in 0..16 {
                for x in 0..16 {
                    let expected = if x < 8 && y < 8 {
                        0xFF00_0000
                    } else {
                        COLOR_WINDOW
                    };
                    assert_eq!(window_pixel(&state, 0x5510, x, y), expected);
                }
            }
        }
    }

    #[test]
    fn stock_raster_ops_behave_per_windows() {
        // The stock operations the docs enumerate, asserted pixel by pixel
        // over a COLOR_WINDOW white destination (issue #4).
        let cases: [(u32, u32); 8] = [
            (SRCCOPY, 0xFFCC_0000),     // the source pixel lands as-is
            (SRCAND, 0xFFCC_0000),      // green & white = green
            (SRCINVERT, 0xFF33_FF_FF),  // green ^ white
            (SRCPAINT, 0xFFFF_FFFF),    // green | white = white
            (SRCERASE, 0xFF00_0000),    // green & !white = black
            (NOTSRCCOPY, 0xFF33_FF_FF), // !0x00CC00 = 0x33FFFF
            (NOTSRCERASE, 0xFF00_0000), // !(green | white) = black
            (DSTINVERT, 0xFF00_0000),   // !white = black
        ];

        let mut state = GdiState::default();
        for (rop, expected) in cases {
            unsafe {
                let mem = mem_dc_with_bitmap(&mut state, 0xFFCC_0000);
                let win = acquire_window_dc(&mut state, 0x5520 + rop as usize, 16, 16);

                assert_eq!(
                    bit_blt(
                        &mut state,
                        win,
                        Rect {
                            left: 0,
                            top: 0,
                            right: 16,
                            bottom: 16
                        },
                        mem,
                        Rect {
                            left: 0,
                            top: 0,
                            right: 16,
                            bottom: 16
                        },
                        rop,
                    ),
                    BOOL::TRUE,
                    "BitBlt(rop {rop:#010X}) should succeed"
                );
                assert_eq!(
                    window_pixel(&state, 0x5520 + rop as usize, 3, 3),
                    expected,
                    "rop {rop:#010X}"
                );
            }
        }
    }

    #[test]
    fn the_w32api_spellings_of_the_stock_operations_behave_the_same() {
        // MinGW's w32api wingdi.h spells some stock operations with different
        // values than the Windows SDK does; a guest built with either tool-
        // chain must see one BitBlt behavior (issue #4).
        for spellings in [
            vec![BLACKNESS, BLACKNESS_W32API],
            vec![SRCCOPY, SRCCOPY_W32API],
            vec![SRCERASE, SRCERASE_W32API],
            vec![MERGEPAINT, MERGEPAINT_W32API],
        ] {
            for rop in spellings {
                let mut state = GdiState::default();
                let expected = match rop {
                    rop if rop == BLACKNESS
                        || rop == BLACKNESS_W32API
                        || rop == SRCERASE
                        || rop == SRCERASE_W32API =>
                    {
                        0xFF00_0000
                    }
                    rop if rop == SRCCOPY || rop == SRCCOPY_W32API => 0xFFCC_0000,
                    _ => 0xFFFF_FFFF, // MERGEPAINT over the COLOR_WINDOW white
                };

                unsafe {
                    let mem = mem_dc_with_bitmap(&mut state, 0xFFCC_0000);
                    let win = acquire_window_dc(&mut state, 0x5540 + rop as usize, 16, 16);

                    assert_eq!(
                        bit_blt(
                            &mut state,
                            win,
                            Rect {
                                left: 0,
                                top: 0,
                                right: 16,
                                bottom: 16
                            },
                            mem,
                            Rect {
                                left: 0,
                                top: 0,
                                right: 16,
                                bottom: 16
                            },
                            rop,
                        ),
                        BOOL::TRUE,
                        "BitBlt(rop {rop:#010X}) should succeed"
                    );
                    assert_eq!(
                        window_pixel(&state, 0x5540 + rop as usize, 3, 3),
                        expected,
                        "rop {rop:#010X}"
                    );
                }
            }
        }
    }

    #[test]
    fn whiteness_patcopy_and_patpaint_use_the_brush_color_as_the_pattern() {
        // Windows: PATCOPY copies the destination DC's selected brush over
        // the rectangle; WHITENESS fills white; PATPAINT combines the brush
        // with the inverted destination.
        let mut state = GdiState::default();
        unsafe {
            let mem = mem_dc_with_bitmap(&mut state, 0xFF00_00_CC);
            let win = acquire_window_dc(&mut state, 0x5530, 16, 16);
            let brush = create_solid_brush(&mut state, 0x0000_BB_00); // COLORREF green
            select_object(&mut state, win, brush);

            assert_eq!(
                bit_blt(
                    &mut state,
                    win,
                    Rect {
                        left: 0,
                        top: 0,
                        right: 16,
                        bottom: 16
                    },
                    mem,
                    Rect {
                        left: 0,
                        top: 0,
                        right: 16,
                        bottom: 16
                    },
                    PATCOPY,
                ),
                BOOL::TRUE
            );
            // The COLORREF green brush is the pattern: opaque green.
            assert_eq!(window_pixel(&state, 0x5530, 0, 0), 0xFF00_BB_00);

            assert_eq!(
                bit_blt(
                    &mut state,
                    win,
                    Rect {
                        left: 0,
                        top: 0,
                        right: 16,
                        bottom: 16
                    },
                    mem,
                    Rect {
                        left: 0,
                        top: 0,
                        right: 16,
                        bottom: 16
                    },
                    PATINVERT,
                ),
                BOOL::TRUE
            );
            // Green ^ green = black.
            assert_eq!(window_pixel(&state, 0x5530, 0, 0), 0xFF00_0000);

            assert_eq!(
                bit_blt(
                    &mut state,
                    win,
                    Rect {
                        left: 0,
                        top: 0,
                        right: 16,
                        bottom: 16
                    },
                    mem,
                    Rect {
                        left: 0,
                        top: 0,
                        right: 16,
                        bottom: 16
                    },
                    WHITENESS,
                ),
                BOOL::TRUE
            );
            assert_eq!(window_pixel(&state, 0x5530, 0, 0), 0xFFFF_FFFF);

            assert_eq!(
                bit_blt(
                    &mut state,
                    win,
                    Rect {
                        left: 0,
                        top: 0,
                        right: 16,
                        bottom: 16
                    },
                    mem,
                    Rect {
                        left: 0,
                        top: 0,
                        right: 16,
                        bottom: 16
                    },
                    PATPAINT,
                ),
                BOOL::TRUE
            );
            // brush | !white = the brush color.
            assert_eq!(window_pixel(&state, 0x5530, 0, 0), 0xFF00_BB_00);
        }
    }

    #[test]
    fn an_offscreen_buffer_accumulates_and_reblits_through_the_seam() {
        // Issue #4: create bitmap → select → draw → blit → draw again. The
        // surface's destination rectangle equals the off-screen buffer row by
        // row, so the drawing — not the test — is asserted pixel by pixel.
        let mut state = GdiState::default();
        unsafe {
            let mem = create_compatible_dc(&mut state, 0);
            let bitmap = create_compatible_bitmap(&mut state, mem, 24, 24);
            select_object(&mut state, mem, bitmap);
            assert_eq!(text_out(&mut state, mem, 1, 1, "First"), BOOL::TRUE);

            let win = acquire_window_dc(&mut state, 0x5540, 40, 40);
            let rect = Rect {
                left: 0,
                top: 0,
                right: 24,
                bottom: 24,
            };
            assert_eq!(
                bit_blt(&mut state, win, rect, mem, rect, SRCCOPY),
                BOOL::TRUE
            );

            let first_surface: Vec<u32> = state.window_surface(0x5540).unwrap().pixels().to_vec();
            let first_buffer = bitmap_pixels(&state, bitmap);
            assert!(
                first_buffer.iter().any(|&p| p != 0x0000_0000),
                "TextOut left the bitmap as an empty buffer"
            );
            for y in 0..24usize {
                assert_eq!(
                    &first_surface[y * 40..y * 40 + 24],
                    &first_buffer[y * 24..(y + 1) * 24],
                    "the buffer row {y} missed the window surface"
                );
            }
            // Outside the blit, the surface keeps its COLOR_WINDOW background.
            assert_eq!(first_surface[2 * 40 + 30], COLOR_WINDOW);

            assert_eq!(text_out(&mut state, mem, 1, 9, "Second"), BOOL::TRUE);
            assert_eq!(
                bit_blt(&mut state, win, rect, mem, rect, SRCCOPY),
                BOOL::TRUE
            );

            let second_surface: Vec<u32> = state.window_surface(0x5540).unwrap().pixels().to_vec();
            let second_buffer = bitmap_pixels(&state, bitmap);
            assert_ne!(first_buffer, second_buffer, "the redraw missed the buffer");
            assert_ne!(
                first_surface, second_surface,
                "the reblit missed the surface"
            );
            for y in 0..24usize {
                assert_eq!(
                    &second_surface[y * 40..y * 40 + 24],
                    &second_buffer[y * 24..(y + 1) * 24],
                    "the redrawn buffer row {y} missed the window surface"
                );
            }
        }
    }

    fn bitmap_pixels(state: &GdiState, handle: usize) -> Vec<u32> {
        match state.objects.get(&handle) {
            Some(GdiObject::Bitmap(bitmap)) => bitmap.pixels.clone(),
            _ => panic!("the selected bitmap is gone"),
        }
    }

    #[test]
    fn bitblt_rejects_an_unsupported_rop_and_bad_handles() {
        let mut state = GdiState::default();
        unsafe {
            let mem = mem_dc_with_bitmap(&mut state, 0xFFFF_FFFF);
            let win = acquire_window_dc(&mut state, 0x5550, 16, 16);
            let rect = Rect {
                left: 0,
                top: 0,
                right: 16,
                bottom: 16,
            };

            assert_eq!(
                bit_blt(&mut state, win, rect, mem, rect, 0x00FF_00FF),
                BOOL::FALSE
            );
            assert_eq!(
                bit_blt(&mut state, 0xDEAD, rect, mem, rect, SRCCOPY),
                BOOL::FALSE
            );
            assert_eq!(
                rine_types::last_error::get_last_error(),
                rine_types::errors::ERROR_INVALID_HANDLE
            );
            assert_eq!(
                bit_blt(&mut state, win, rect, 0xDEAD, rect, SRCCOPY),
                BOOL::FALSE
            );
            assert_eq!(
                rine_types::last_error::get_last_error(),
                rine_types::errors::ERROR_INVALID_HANDLE
            );
        }
    }
}
