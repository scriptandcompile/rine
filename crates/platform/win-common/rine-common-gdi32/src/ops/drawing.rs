use super::*;

use crate::fonts::{TextRender, rasterize_text};
use crate::surface::PixelSurface;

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

/// Performs a bit-block transfer of the color data corresponding to a rectangle of pixels from the specified
/// source device context into a destination device context.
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
///   - `SRCERASE`: Combines the inverted colors of the source rectangle with the colors of the destination rectangle by using the Boolean AND operator.
///   - `NOTSRCCOPY`: Copies the inverted source rectangle to the destination rectangle.
///   - `NOTSRCERASE`: Combines the colors of the source rectangle with the inverted colors of the destination rectangle by using the Boolean OR operator.
///   - `MERGECOPY`: Combines the colors of the source rectangle with the colors of the destination rectangle by using the Boolean AND operator, and then copies the result to the destination rectangle.
///   - `MERGEPAINT`: Combines the inverted colors of the source rectangle with the colors of the destination rectangle by using the Boolean OR operator, and then copies the result to the destination rectangle.
///   - `PATCOPY`: Copies the brush currently selected in the destination DC to the destination rectangle using the specified raster operation.
///   - `PATPAINT`: Combines the brush currently selected in the destination DC with the colors of the source rectangle by using the Boolean OR operator, and then copies the result to the destination rectangle using the specified raster operation.
///   - `PATINVERT`: Combines the brush currently selected in the destination DC with the colors of the source rectangle by using the Boolean XOR operator, and then copies the result to the destination rectangle using the specified raster operation.
///   - `DSTINVERT`: Inverts the colors of the destination rectangle.
///   - `BLACKNESS`: Fills the destination rectangle with black.
///   - `WHITENESS`: Fills the destination rectangle with white.
///     Currently, only `SRCCOPY` is supported, and the function will ignore the `rop` parameter if it is set to any other value.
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
pub unsafe fn bit_blt(
    state: &mut GdiState,
    hdc_dest: usize,
    dest_rect: Rect,
    hdc_src: usize,
    src_rect: Rect,
    rop: u32,
) -> BOOL {
    let width = dest_rect.right.saturating_sub(dest_rect.left);
    let height = dest_rect.bottom.saturating_sub(dest_rect.top);
    let src_width = src_rect.right.saturating_sub(src_rect.left);
    let src_height = src_rect.bottom.saturating_sub(src_rect.top);

    if width <= 0 || height <= 0 || rop != SRCCOPY {
        return BOOL::FALSE;
    }

    if src_width != width || src_height != height {
        return BOOL::FALSE;
    }

    let src_bitmap = match with_selected_bitmap_mut(state, hdc_src, |bmp| bmp.clone()) {
        Some(bitmap) => bitmap,
        None => return BOOL::FALSE,
    };

    let Some(result) = with_selected_bitmap_mut(state, hdc_dest, |dest| {
        for dy in 0..height {
            for dx in 0..width {
                let src_x = src_rect.left + dx;
                let src_y = src_rect.top + dy;
                let dest_x = dest_rect.left + dx;
                let dest_y = dest_rect.top + dy;

                let Some(src_idx) = src_bitmap.index(src_x, src_y) else {
                    continue;
                };
                let Some(dest_idx) = dest.index(dest_x, dest_y) else {
                    continue;
                };

                dest.pixels[dest_idx] = src_bitmap.pixels[src_idx];
            }
        }

        BOOL::TRUE
    }) else {
        return BOOL::FALSE;
    };

    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::GdiObject;
    use crate::ops::text_out;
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
}
