use super::*;

pub const SRCCOPY: u32 = 0x00CC00CC;
pub const BLACKNESS: u32 = 0x0000_0000;
pub const DSTINVERT: u32 = 0x00550009;
pub const MERGECOPY: u32 = 0x00C000CA;
pub const MERGEPAINT: u32 = 0x00BB0228;
pub const NOTSRCCOPY: u32 = 0x00330008;
pub const NOTSRCERASE: u32 = 0x001100A6;
pub const PATCOPY: u32 = 0x00F00021;
pub const PATINVERT: u32 = 0x005A0049;
pub const PATPAINT: u32 = 0x00FB0A09;
pub const SRCAND: u32 = 0x008800C6;
pub const SRCERASE: u32 = 0x004400F6;
pub const SRCINVERT: u32 = 0x00660046;
pub const SRCPAINT: u32 = 0x00EE0086;
pub const WHITENESS: u32 = 0x00FF0062;

// MinGW's w32api wingdi.h spells four of the stock ternary operations with
// values other than the Windows SDK uses: it kept the Win16-era GDI values.
// A guest built with MinGW sends these codes in `BitBlt`; a guest built with
// MSVC sends the SDK values. `BitBlt` honors both spellings (issue #4).
pub const SRCCOPY_W32API: u32 = 0x00CC0020;
pub const SRCERASE_W32API: u32 = 0x00440328;
pub const MERGEPAINT_W32API: u32 = 0x00BB0226;
pub const BLACKNESS_W32API: u32 = 0x00000042;
pub const TRANSPARENT: i32 = 1;
pub const OPAQUE: i32 = 2;

pub const MM_TEXT: i32 = 1;
pub const MM_LOMETRIC: i32 = 2;
pub const MM_HIMETRIC: i32 = 3;
pub const MM_LOENGLISH: i32 = 4;
pub const MM_HIENGLISH: i32 = 5;
pub const MM_TWIPS: i32 = 6;
pub const MM_ISOTROPIC: i32 = 7;
pub const MM_ANISOTROPIC: i32 = 8;

pub const WHITE_BRUSH: i32 = 0;
pub const LTGRAY_BRUSH: i32 = 1;
pub const GRAY_BRUSH: i32 = 2;
pub const DKGRAY_BRUSH: i32 = 3;
pub const BLACK_BRUSH: i32 = 4;
pub const NULL_BRUSH: i32 = 5;
pub const HOLLOW_BRUSH: i32 = NULL_BRUSH;
pub const WHITE_PEN: i32 = 6;
pub const BLACK_PEN: i32 = 7;
pub const NULL_PEN: i32 = 8;
pub const DC_BRUSH: i32 = 18;
pub const DC_PEN: i32 = 19;

pub(crate) fn bitmap_bytes(bitmap: &Bitmap) -> u64 {
    (bitmap.pixels.len() * std::mem::size_of::<u32>()) as u64
}

pub(super) fn is_valid_bk_mode(mode: i32) -> bool {
    mode == TRANSPARENT || mode == OPAQUE
}

pub(super) fn is_valid_map_mode(mode: i32) -> bool {
    matches!(
        mode,
        MM_TEXT
            | MM_LOMETRIC
            | MM_HIMETRIC
            | MM_LOENGLISH
            | MM_HIENGLISH
            | MM_TWIPS
            | MM_ISOTROPIC
            | MM_ANISOTROPIC
    )
}

pub(super) fn stock_object_for_index(object: i32) -> Option<GdiObject> {
    match object {
        WHITE_BRUSH => Some(GdiObject::Brush(Brush { color: 0x00FF_FFFF })),
        LTGRAY_BRUSH => Some(GdiObject::Brush(Brush { color: 0x00C0_C0C0 })),
        GRAY_BRUSH => Some(GdiObject::Brush(Brush { color: 0x0080_8080 })),
        DKGRAY_BRUSH => Some(GdiObject::Brush(Brush { color: 0x0040_4040 })),
        BLACK_BRUSH => Some(GdiObject::Brush(Brush { color: 0x0000_0000 })),
        NULL_BRUSH => Some(GdiObject::Brush(Brush { color: 0x0000_0000 })),
        WHITE_PEN => Some(GdiObject::Pen(Pen { color: 0x00FF_FFFF })),
        BLACK_PEN => Some(GdiObject::Pen(Pen { color: 0x0000_0000 })),
        NULL_PEN => Some(GdiObject::Pen(Pen { color: 0x0000_0000 })),
        // Current renderer does not support dynamic DC pen/brush colors yet.
        DC_BRUSH => Some(GdiObject::Brush(Brush { color: 0x0000_0000 })),
        DC_PEN => Some(GdiObject::Pen(Pen { color: 0x0000_0000 })),
        _ => None,
    }
}
