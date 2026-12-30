//! Software composition of a top-level window's client area.
//!
//! The pixels live in the Device Context module: every window has a surface
//! sized from its client rectangle, and its device contexts (`GetDC`,
//! `BeginPaint`) draw into it. This module only adds what the window did not
//! draw itself — the chrome of its child controls — by calling the drawing
//! interface of `rine_common_gdi32` (fill, frame, text) rather than
//! rasterizing anything privately. The present path composites the result.

use rine_common_gdi32::fonts::{self, TextRender};
use rine_common_gdi32::{
    blit_window_surface, ensure_window_surface, fill_window_surface, frame_window_surface,
    get_logical_font_info, get_stock_object, ops::DEFAULT_GUI_FONT, text_on_window_surface,
    window_surface_pixels,
};
use rine_types::windows::window_message;
use rine_types::windows::{HWND, Rect, WindowManager, WindowState, window_manager};

pub(crate) struct ComposedFrame {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) pixels_argb: Vec<u32>,
}

/// Composite the top-level window's client surface: the guest's own drawing
/// (`TextOut` through its window DCs) already sits in the surface, so this
/// draws the chrome of the visible child controls on top of it and returns
/// the surface for the present path.
pub(crate) fn compose_top_level_frame(hwnd: HWND) -> Option<ComposedFrame> {
    compose_top_level_frame_on(window_manager(), hwnd)
}

/// `ComposeTopLevelFrame` against the window manager it was handed: the
/// entry above reads the run's manager from its session state bundle,
/// and this seam lets a moved-family test compose its own bundle's
/// window (story 17 of the per-session spec).
pub(crate) fn compose_top_level_frame_on(
    manager: &WindowManager,
    hwnd: HWND,
) -> Option<ComposedFrame> {
    let top_level = manager.get_window(hwnd)?;
    // The surface is the client area the window's device contexts drew into,
    // so it is sized from the client rectangle — as `get_dc` and `begin_paint`
    // size it — never the window rectangle.
    let client = top_level.client_rect;
    let width = client.right.saturating_sub(client.left);
    let height = client.bottom.saturating_sub(client.top);

    if width <= 0 || height <= 0 {
        return None;
    }

    // A window never drawn by its guest still composes: the surface starts
    // at the COLOR_WINDOW background.
    ensure_window_surface(hwnd.as_raw(), width, height);

    for child in manager.child_windows(hwnd) {
        if !child.visible {
            continue;
        }

        // A child whose window owns a surface — a device context was acquired
        // for it, and the guest drew (a `BitBlt`, say) into it — contributes
        // its own pixels to the frame at its child rectangle before its
        // built-in control chrome is drawn (issue #4).
        blit_window_surface(
            child.hwnd.as_raw(),
            hwnd.as_raw(),
            child.rect.left,
            child.rect.top,
        );

        draw_control(hwnd.as_raw(), &child);
    }

    let (width, height, pixels_argb) = window_surface_pixels(hwnd.as_raw())?;
    Some(ComposedFrame {
        width,
        height,
        pixels_argb,
    })
}

/// Draw one child control's chrome into the top-level's surface through the
/// Device Context module's drawing interface.
fn draw_control(top_level_hwnd: usize, child: &WindowState) {
    let left = child.rect.left.max(0);
    let top = child.rect.top.max(0);
    let right = child.rect.right.max(left);
    let bottom = child.rect.bottom.max(top);
    if right - left <= 0 || bottom - top <= 0 {
        return;
    }

    let area = Rect {
        left,
        top,
        right,
        bottom,
    };

    let class_name = child.class_name.as_str();
    if class_name.eq_ignore_ascii_case("BUTTON") {
        fill_window_surface(top_level_hwnd, &area, 0xFFDC_DCDC);
        frame_window_surface(top_level_hwnd, &area, 0xFF00_0000);
    } else if class_name.eq_ignore_ascii_case("EDIT") {
        fill_window_surface(top_level_hwnd, &area, 0xFFFF_FFFF);
        frame_window_surface(top_level_hwnd, &area, 0xFF60_6060);
    }

    if !child.title.is_empty() {
        let render = control_text_render(child.hwnd);
        let (text_x, text_y) =
            control_text_position(&child.class_name, child.style, &area, &render, &child.title);
        text_on_window_surface(top_level_hwnd, text_x, text_y, &child.title, &render);
    }
}

/// The static-type bits of a `STATIC` style: which of the static types
/// the control carries.
const SS_TYPE_MASK: u32 = 0x001F;
/// The static type whose text rows center inside the rectangle.
const SS_CENTER: u32 = 0x0001;
/// The `ES_CENTER` style of an `EDIT`: centered text, not left.
const ES_CENTER: u32 = 0x0001;

/// Where the control draws one text row: a position read from the matched
/// host face's metrics and the extent of the row itself — the control
/// centers text it fits with the shared measurement seam, never one it
/// guesses. `EDIT` text sits at the client margin and centers vertically
/// on the line height the face answers; `SS_CENTER` rows center in both
/// axes; everything else keeps the top-left margin.
fn control_text_position(
    class_name: &str,
    style: u32,
    area: &Rect,
    render: &TextRender,
    text: &str,
) -> (i32, i32) {
    let width = area.right - area.left;
    let metrics = fonts::text_metrics(render);
    let vertical_center = area.top + (area.bottom - area.top - metrics.height) / 2;
    // The left where a row of the measured extent centers in the area.
    let center_x = |row_cx: i32| area.left + (width - row_cx) / 2;
    let row_cx = || fonts::measure_text(render, text).cx;

    if class_name.eq_ignore_ascii_case("EDIT") {
        let x = if style & ES_CENTER != 0 {
            center_x(row_cx())
        } else {
            area.left + 3
        };
        return (x, vertical_center);
    }

    if class_name.eq_ignore_ascii_case("STATIC") {
        if style & SS_TYPE_MASK == SS_CENTER {
            return (center_x(row_cx()), vertical_center);
        }
        return (area.left + 3, area.top + 2);
    }

    if class_name.eq_ignore_ascii_case("BUTTON") {
        return (center_x(row_cx()), vertical_center);
    }

    (area.left + 6, area.top + 4)
}

/// The renderer for a control's text. A control answers `WM_GETFONT`
/// with the logical font it holds, and font linking rides that record
/// onto a host face. With no `WM_SETFONT` answer behind it, the stock
/// `DEFAULT_GUI_FONT` record of issue #118 feeds the draw instead, the
/// way Windows draws control text with the default GUI font.
fn control_text_render(hwnd: HWND) -> TextRender {
    let font_handle = crate::message_queue::def_window_proc(hwnd, window_message::WM_GETFONT, 0, 0);
    let Ok(font_handle) = usize::try_from(font_handle) else {
        return TextRender::default_ui();
    };
    let font_handle = if font_handle == 0 {
        // SAFETY: the stock table lookup reads no guest memory; the
        // DEFAULT_GUI_FONT index is one of the stock table's own entries.
        unsafe { get_stock_object(DEFAULT_GUI_FONT) }
    } else {
        font_handle
    };

    let Some(info) = get_logical_font_info(font_handle) else {
        return TextRender::default_ui();
    };

    TextRender::from_logical_font(&info)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rine_types::errors::BOOL;
    use rine_types::windows::{WindowManager, window_style};
    use std::sync::atomic::{AtomicUsize, Ordering};

    // The moved-family lane (story 17 of the per-session spec): the test
    // drives its own window manager directly, so it needs no shared-static
    // guard. The window-handle base comes from a bump counter because the
    // gdi32 surface store is keyed by the raw window handle process-wide —
    // two bundles must not hand out the same handle, or their surface
    // records collide.

    fn test_bundle() -> WindowManager {
        static NEXT_BASE: AtomicUsize = AtomicUsize::new(0x2000_0000);
        WindowManager::new_at(NEXT_BASE.fetch_add(0x1_0000, Ordering::Relaxed))
    }

    fn top_level_state() -> WindowState {
        WindowState {
            hwnd: HWND::NULL,
            class_name: "test-top".to_owned(),
            title: "Top".to_owned(),
            style: 0,
            ex_style: 0,
            rect: Rect {
                left: 0,
                top: 0,
                right: 50,
                bottom: 30,
            },
            client_rect: Rect {
                left: 0,
                top: 0,
                right: 40,
                bottom: 20,
            },
            parent: HWND::NULL,
            visible: true,
            enabled: true,
            wnd_proc: 0,
            user_data: 0,
            menu: None,
            system_menu: None,
        }
    }

    fn child_state(parent: HWND) -> WindowState {
        WindowState {
            hwnd: HWND::NULL,
            class_name: "test-child".to_owned(),
            title: "".to_owned(),
            style: window_style::WS_CHILD,
            ex_style: 0,
            rect: Rect {
                left: 10,
                top: 5,
                right: 26,
                bottom: 17,
            },
            client_rect: Rect {
                left: 0,
                top: 0,
                right: 16,
                bottom: 12,
            },
            parent,
            visible: true,
            enabled: true,
            wnd_proc: 0,
            user_data: 0,
            menu: None,
            system_menu: None,
        }
    }

    #[test]
    fn a_blit_onto_the_child_window_dc_shows_up_in_the_composed_frame() {
        // Issue #4 seam: a guest draws an off-screen buffer and blits it
        // through a child window's DC — the pixels land on the child's own
        // surface, and the present composition shows them inside the
        // top-level frame.
        let run = test_bundle();
        let top_level = run.create_window(top_level_state());
        let child = run.create_window(child_state(top_level));

        unsafe {
            // Off-screen buffer: a memory DC with a selected bitmap, inked by
            // the WHITENESS fill (its destination resolves to the bitmap).
            let mem = rine_common_gdi32::create_compatible_dc(0);
            let bitmap = rine_common_gdi32::create_compatible_bitmap(mem, 16, 12);
            assert_ne!(
                rine_common_gdi32::select_object(mem, bitmap),
                0,
                "the bitmap selects into the memory DC"
            );
            let buffer_rect = Rect {
                left: 0,
                top: 0,
                right: 16,
                bottom: 12,
            };
            assert_eq!(
                rine_common_gdi32::bit_blt(
                    mem,
                    buffer_rect,
                    mem,
                    buffer_rect,
                    rine_common_gdi32::ops::WHITENESS
                ),
                BOOL::TRUE,
                "WHITENESS fills the memory DC's bitmap"
            );

            // The blit onto the child window's DC: SRCINVERT of a white
            // buffer onto the child's COLOR_WINDOW white lands black.
            let child_hwnd = child.as_raw();
            let child_dc = rine_common_gdi32::acquire_window_dc(child_hwnd, 16, 12);
            assert_eq!(
                rine_common_gdi32::bit_blt(
                    child_dc,
                    buffer_rect,
                    mem,
                    buffer_rect,
                    rine_common_gdi32::ops::SRCINVERT
                ),
                BOOL::TRUE
            );

            let (width, height, pixels) =
                window_surface_pixels(child_hwnd).expect("child DC created its surface");
            assert_eq!((width, height), (16, 12), "the child surface bounds");
            assert!(
                pixels.iter().all(|&p| p == 0xFF00_0000),
                "the blit missed the child's own surface"
            );

            // The composed top-level frame shows the child's blit inside the
            // child rect and the untouched background outside it.
            let frame = compose_top_level_frame_on(&run, top_level).expect("top-level composes");
            let inside_child = frame.pixels_argb[(frame.width * 10 + 12) as usize];
            assert_eq!(
                inside_child, 0xFF00_0000,
                "the child's blit did not reach the composed frame"
            );
            // Row 1, column 0 of the frame: the row just under the top.
            let top_level_background = frame.pixels_argb[frame.width as usize];
            assert_eq!(
                top_level_background, 0xFFFF_FFFF,
                "the top-level's own background changed"
            );

            assert_eq!(
                rine_common_gdi32::delete_dc(mem),
                BOOL::TRUE,
                "the memory DC deletes"
            );
        }
    }

    fn static_child_state(parent: HWND, style: u32, title: &str) -> WindowState {
        let mut state = child_state(parent);
        state.class_name = "STATIC".to_owned();
        state.title = title.to_owned();
        state.style = window_style::WS_CHILD | style;
        state.rect = Rect {
            left: 10,
            top: 5,
            right: 26,
            bottom: 25,
        };
        state
    }

    fn ink_bounds(frame: &ComposedFrame, area: (i32, i32, i32, i32)) -> (i32, i32, i32, i32) {
        let (left, top, right, bottom) = area;
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        for y in top.max(0)..bottom {
            for x in left.max(0)..right {
                let row = y as usize;
                let col = x as usize;
                if frame.pixels_argb[frame.width as usize * row + col] != 0xFFFF_FFFF {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
            }
        }
        assert!(min_x <= max_x, "no text inked inside the child rect");
        (min_x, min_y, max_x, max_y)
    }

    #[test]
    fn stock_default_gui_font_feeds_the_control_default_text_render() {
        // A control that never answers WM_SETFONT: the stock font answers
        // from issue #118 feed its default text render, face name, height,
        // weight, and pitch riding font linking.
        let render = control_text_render(HWND::from_raw(0xDEAD));
        assert_eq!(render.face_name.as_deref(), Some("MS Shell Dlg"));
        assert_eq!(render.height, 11);
        assert_eq!(render.weight, 400);
        assert_eq!(
            render.pitch, 0x22,
            "FF_SWISS | VARIABLE_PITCH from the stock record"
        );
    }

    #[test]
    fn ss_center_static_text_centers_on_the_metrics_of_the_matched_face() {
        let run = test_bundle();
        let mut top = top_level_state();
        top.rect = Rect {
            left: 0,
            top: 0,
            right: 60,
            bottom: 40,
        };
        top.client_rect = Rect {
            left: 0,
            top: 0,
            right: 60,
            bottom: 40,
        };
        let top_level = run.create_window(top);
        run.create_window(static_child_state(top_level, SS_CENTER, "Hi"));

        let frame = compose_top_level_frame_on(&run, top_level).expect("top-level composes");
        let (min_x, min_y, max_x, max_y) = ink_bounds(&frame, (10, 5, 26, 25));

        // The row centers on the child center (18, 15): the horizontal
        // center comes from the extent the seam measures, the vertical
        // center from the matched face's line metrics — never a guess.
        // One em of slack covers the advance-vs-ink side bearings.
        let ink_center_x = (min_x + max_x) / 2;
        let ink_center_y = (min_y + max_y) / 2;
        assert!(
            (ink_center_x - 18).abs() <= 4,
            "ink x centered at {ink_center_x}, ink x span {min_x}..{max_x}"
        );
        assert!(
            (ink_center_y - 15).abs() <= 4,
            "ink y centered at {ink_center_y}, ink y span {min_y}..{max_y}"
        );
        assert!(
            min_x >= 10 && max_x <= 26 && min_y >= 5 && max_y <= 25,
            "text row left the child rect: {min_x},{min_y} .. {max_x},{max_y}"
        );
    }
}
