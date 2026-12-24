//! Software composition of a top-level window's client area.
//!
//! The pixels live in the Device Context module: every window has a surface
//! sized from its client rectangle, and its device contexts (`GetDC`,
//! `BeginPaint`) draw into it. This module only adds what the window did not
//! draw itself — the chrome of its child controls — by calling the drawing
//! interface of `rine_common_gdi32` (fill, frame, text) rather than
//! rasterizing anything privately. The present path composites the result.

use rine_common_gdi32::fonts::TextRender;
use rine_common_gdi32::{
    blit_window_surface, ensure_window_surface, fill_window_surface, frame_window_surface,
    get_logical_font_info, text_on_window_surface, window_surface_pixels,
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
        let text_x = left.saturating_add(6);
        let text_y = top.saturating_add(4);
        text_on_window_surface(
            top_level_hwnd,
            text_x,
            text_y,
            &child.title,
            &control_text_render(child.hwnd),
        );
    }
}

/// The renderer for a control's text: the logical font it answers
/// `WM_GETFONT` with, or the default UI renderer.
fn control_text_render(hwnd: HWND) -> TextRender {
    let font_handle = crate::message_queue::def_window_proc(hwnd, window_message::WM_GETFONT, 0, 0);
    let Ok(font_handle) = usize::try_from(font_handle) else {
        return TextRender::default_ui();
    };
    if font_handle == 0 {
        return TextRender::default_ui();
    }

    let Some(info) = get_logical_font_info(font_handle) else {
        return TextRender::default_ui();
    };

    // Preserve explicit face names from CreateFont* while ignoring empty strings.
    let face_name = info.face_name.and_then(|name| {
        let trimmed = name.trim().to_owned();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    });

    TextRender {
        face_name,
        height: info.height.abs(),
        weight: info.weight,
        italic: info.italic,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rine_types::errors::BOOL;
    use rine_types::windows::{window_style, WindowManager};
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
            let frame =
                compose_top_level_frame_on(&run, top_level).expect("top-level composes");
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
}
