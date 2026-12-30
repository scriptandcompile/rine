//! The process-global adapter over the Device Context module.
//!
//! Every operation in [`crate::ops`] takes the [`crate::state::GdiState`]
//! as a received dependency. This module is the thin compatibility layer
//! that keeps today's call sites — the win64/win32 wrapper crates and
//! rine-common-user32 — compiling against a single process-wide state
//! until per-session state (roadmap R10) owns one `GdiState` per guest run.

use rine_types::errors::BOOL;
use rine_types::strings::{LPCSTR, LPCWSTR};
use rine_types::windows::{Rect, Size, TextMetricA};

use crate::ops::{self, LogicalFontInfo};
use crate::state::with_gdi_state;

pub fn get_logical_font_info(font_handle: usize) -> Option<LogicalFontInfo> {
    with_gdi_state(|state| ops::get_logical_font_info(state, font_handle))
}

/// # Safety
/// See [`ops::get_stock_object`].
pub unsafe fn get_stock_object(object: i32) -> usize {
    with_gdi_state(|state| ops::get_stock_object(state, object))
}

/// Reports the charset of the font a device context currently selects.
pub fn get_text_charset(hdc: usize) -> i32 {
    with_gdi_state(|state| ops::get_text_charset(state, hdc))
}

/// # Safety
/// See [`ops::create_compatible_dc`].
pub unsafe fn create_compatible_dc(hdc: usize) -> usize {
    with_gdi_state(|state| ops::create_compatible_dc(state, hdc))
}

pub fn acquire_window_dc(hwnd: usize, width: i32, height: i32) -> usize {
    with_gdi_state(|state| ops::acquire_window_dc(state, hwnd, width, height))
}

pub fn ensure_window_surface(hwnd: usize, width: i32, height: i32) -> bool {
    with_gdi_state(|state| ops::ensure_window_surface(state, hwnd, width, height))
}

pub fn release_window_surface(hwnd: usize) {
    with_gdi_state(|state| ops::release_window_surface(state, hwnd))
}

pub fn release_window_device_contexts(hwnd: usize) {
    with_gdi_state(|state| ops::release_window_device_contexts(state, hwnd))
}

pub fn window_surface_pixels(hwnd: usize) -> Option<(u32, u32, Vec<u32>)> {
    with_gdi_state(|state| ops::window_surface_pixels(state, hwnd))
}

pub fn fill_window_surface(hwnd: usize, rect: &Rect, color: u32) -> bool {
    with_gdi_state(|state| ops::fill_window_surface(state, hwnd, rect, color))
}

pub fn frame_window_surface(hwnd: usize, rect: &Rect, color: u32) -> bool {
    with_gdi_state(|state| ops::frame_window_surface(state, hwnd, rect, color))
}

pub fn text_on_window_surface(
    hwnd: usize,
    x: i32,
    y: i32,
    text: &str,
    render: &crate::fonts::TextRender,
) -> bool {
    with_gdi_state(|state| ops::text_on_window_surface(state, hwnd, x, y, text, render))
}

pub fn blit_window_surface(src_hwnd: usize, dst_hwnd: usize, left: i32, top: i32) -> bool {
    with_gdi_state(|state| ops::blit_window_surface(state, src_hwnd, dst_hwnd, left, top))
}

pub fn release_window_dc(hdc: usize, hwnd: usize) -> bool {
    with_gdi_state(|state| ops::release_window_dc(state, hdc, hwnd))
}

/// # Safety
/// See [`ops::delete_dc`].
pub unsafe fn delete_dc(hdc: usize) -> BOOL {
    with_gdi_state(|state| ops::delete_dc(state, hdc))
}

/// # Safety
/// See [`ops::set_bk_mode`].
pub unsafe fn set_bk_mode(hdc: usize, mode: i32) -> i32 {
    with_gdi_state(|state| ops::set_bk_mode(state, hdc, mode))
}

/// # Safety
/// See [`ops::set_map_mode`].
pub unsafe fn set_map_mode(hdc: usize, mode: i32) -> i32 {
    with_gdi_state(|state| ops::set_map_mode(state, hdc, mode))
}

/// # Safety
/// See [`ops::create_compatible_bitmap`].
pub unsafe fn create_compatible_bitmap(hdc: usize, width: i32, height: i32) -> usize {
    with_gdi_state(|state| ops::create_compatible_bitmap(state, hdc, width, height))
}

/// # Safety
/// See [`ops::create_solid_brush`].
pub unsafe fn create_solid_brush(color: u32) -> usize {
    with_gdi_state(|state| ops::create_solid_brush(state, color))
}

/// # Safety
/// See [`ops::create_pen`].
pub unsafe fn create_pen(style: i32, width: i32, color: u32) -> usize {
    with_gdi_state(|state| ops::create_pen(state, style, width, color))
}

/// # Safety
/// See [`ops::create_font_a`]: `face_name` must be null or a valid
/// null-terminated ANSI string.
#[allow(clippy::too_many_arguments)]
pub unsafe fn create_font_a(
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
    with_gdi_state(|state| {
        ops::create_font_a(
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
    })
}

/// # Safety
/// See [`ops::create_font_w`]: `face_name` must be null or a valid
/// null-terminated UTF-16 string.
#[allow(clippy::too_many_arguments)]
pub unsafe fn create_font_w(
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
    with_gdi_state(|state| {
        ops::create_font_w(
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
    })
}

/// # Safety
/// See [`ops::select_object`].
pub unsafe fn select_object(hdc: usize, object: usize) -> usize {
    with_gdi_state(|state| ops::select_object(state, hdc, object))
}

/// # Safety
/// See [`ops::delete_object`].
pub unsafe fn delete_object(object: usize) -> BOOL {
    with_gdi_state(|state| ops::delete_object(state, object))
}

/// # Safety
/// See [`ops::bit_blt`].
pub unsafe fn bit_blt(
    hdc_dest: usize,
    dest_rect: Rect,
    hdc_src: usize,
    src_rect: Rect,
    rop: u32,
) -> BOOL {
    with_gdi_state(|state| ops::bit_blt(state, hdc_dest, dest_rect, hdc_src, src_rect, rop))
}

pub fn text_out(hdc: usize, x: i32, y: i32, text: &str) -> BOOL {
    with_gdi_state(|state| ops::text_out(state, hdc, x, y, text))
}

/// # Safety
/// See [`ops::write_text_extent_point32`]: `size` must be null or writable.
pub unsafe fn get_text_extent_point32(hdc: usize, text: &str, size: *mut Size) -> BOOL {
    with_gdi_state(|state| ops::write_text_extent_point32(state, hdc, text, size))
}

/// # Safety
/// See [`ops::get_text_extent_point_a`]: `size` must be null or writable.
pub unsafe fn get_text_extent_point_a(hdc: usize, text: &str, size: *mut Size) -> BOOL {
    with_gdi_state(|state| ops::get_text_extent_point_a(state, hdc, text, size))
}

/// # Safety
/// See [`ops::write_text_metrics`]: `text_metric` must be null or writable.
pub unsafe fn get_text_metrics_a(hdc: usize, text_metric: *mut TextMetricA) -> BOOL {
    with_gdi_state(|state| ops::write_text_metrics(state, hdc, text_metric))
}
