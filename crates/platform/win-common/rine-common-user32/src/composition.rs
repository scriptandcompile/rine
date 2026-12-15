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
    ensure_window_surface, fill_window_surface, frame_window_surface, get_logical_font_info,
    text_on_window_surface, window_surface_pixels,
};
use rine_types::windows::window_message;
use rine_types::windows::{HWND, Rect, WINDOW_MANAGER, WindowState};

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
    let top_level = WINDOW_MANAGER.get_window(hwnd)?;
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

    for child in WINDOW_MANAGER.child_windows(hwnd) {
        if !child.visible {
            continue;
        }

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
