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
// The pen styles `CreatePen` names, and the drawing rule each one carries.
// A cosmetic style strokes the line with its dash pattern; `PS_NULL` inks no
// pixel at all.
pub const PS_SOLID: i32 = 0x0000_0000;
pub const PS_DASH: i32 = 0x0000_0001;
pub const PS_DOT: i32 = 0x0000_0002;
pub const PS_DASHDOT: i32 = 0x0000_0003;
pub const PS_DASHDOTDOT: i32 = 0x0000_0004;
pub const PS_NULL: i32 = 0x0000_0005;

// The flag bits GDI's `DitherBlend` spells on top of a stock ternary
// operation. A guest sends these in `BitBlt`'s `rop` as well, and GDI answers
// the operation underneath the flags: dithering is a color-reduction stage
// the ternary combination happens before, so a renderer that does not dither
// reads the same operation the bare spelling names.
pub const DITHER: u32 = 0x0000_0080;
pub const DITHER_EXTEND: u32 = 0x0100_0000;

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
pub const OEM_FIXED_FONT: i32 = 10;
pub const ANSI_FIXED_FONT: i32 = 11;
pub const ANSI_VAR_FONT: i32 = 12;
pub const SYSTEM_FONT: i32 = 13;
pub const DEVICE_DEFAULT_FONT: i32 = 14;
pub const SYSTEM_FIXED_FONT: i32 = 16;
pub const DEFAULT_GUI_FONT: i32 = 17;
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

// The font parameters a stock font record carries, spelled as `CreateFont*`
// names them.
const FW_NORMAL: i32 = 400;
const FW_BOLD: i32 = 700;
const ANSI_CHARSET: u32 = 0;
const OEM_CHARSET: u32 = 255;
const VARIABLE_PITCH: u32 = 0x02;
const FIXED_PITCH: u32 = 0x01;
const FF_SWISS: u32 = 0x20;
const FF_MODERN: u32 = 0x30;

/// One entry of the stock font table: the `CreateFont*` parameters
/// `GetStockObject` stores for the index, before the object lands in the
/// Device Context module's one object table.
struct StockFont {
    height: i32,
    width: i32,
    weight: i32,
    char_set: u32,
    pitch_and_family: u32,
    face_name: Option<&'static str>,
}

impl StockFont {
    /// The logical-font record the stock object carries: the same
    /// parameters, with the fields `GetStockObject` never answers left at
    /// the plain defaults.
    fn record(&self) -> Font {
        Font {
            height: self.height,
            width: self.width,
            escapement: 0,
            orientation: 0,
            weight: self.weight,
            italic: 0,
            underline: 0,
            strike_out: 0,
            char_set: self.char_set,
            out_precision: 0,
            clip_precision: 0,
            quality: 0,
            pitch_and_family: self.pitch_and_family,
            face_name: self.face_name.map(str::to_owned),
        }
    }
}

/// The stock font an index answers, as its `LOGFONT` record.
///
/// The records below are the ones the differential lane's reference engine
/// reports for these indexes (issue #118, roadmap R14): the face name,
/// character height, weight, character set, and pitch flags a guest reads
/// back out of the object with `GetObject`. The default palette (index 15)
/// and the bitmap faces are not this module's to answer — palettes and the
/// metafile and printing categories stay differential-lane picks.
fn stock_font_for_index(object: i32) -> Option<GdiObject> {
    let stock_font = match object {
        OEM_FIXED_FONT => StockFont {
            height: 12,
            width: 0,
            weight: FW_NORMAL,
            char_set: OEM_CHARSET,
            pitch_and_family: FF_MODERN | FIXED_PITCH,
            face_name: None,
        },
        ANSI_FIXED_FONT => StockFont {
            height: 12,
            width: 0,
            weight: FW_NORMAL,
            char_set: ANSI_CHARSET,
            pitch_and_family: FF_MODERN | FIXED_PITCH,
            face_name: Some("Courier"),
        },
        ANSI_VAR_FONT => StockFont {
            height: 12,
            width: 0,
            weight: FW_NORMAL,
            char_set: ANSI_CHARSET,
            pitch_and_family: FF_SWISS | VARIABLE_PITCH,
            face_name: Some("MS Sans Serif"),
        },
        SYSTEM_FONT => StockFont {
            height: 16,
            width: 7,
            weight: FW_BOLD,
            char_set: ANSI_CHARSET,
            pitch_and_family: FF_SWISS | VARIABLE_PITCH,
            face_name: Some("System"),
        },
        DEVICE_DEFAULT_FONT => StockFont {
            height: 16,
            width: 0,
            weight: FW_BOLD,
            char_set: ANSI_CHARSET,
            pitch_and_family: FF_SWISS | VARIABLE_PITCH,
            face_name: Some("System"),
        },
        SYSTEM_FIXED_FONT => StockFont {
            height: 16,
            width: 0,
            weight: FW_NORMAL,
            char_set: ANSI_CHARSET,
            pitch_and_family: FF_MODERN | FIXED_PITCH,
            face_name: Some("Courier"),
        },
        DEFAULT_GUI_FONT => StockFont {
            height: -11,
            width: 0,
            weight: FW_NORMAL,
            char_set: ANSI_CHARSET,
            pitch_and_family: FF_SWISS | VARIABLE_PITCH,
            face_name: Some("MS Shell Dlg"),
        },
        _ => return None,
    };

    Some(GdiObject::Font(stock_font.record()))
}

/// The stock pen, brush, or font an index answers: the pens and brushes
/// with the colors a guest drawing with them sees, and the stock fonts with
/// their logical-font records.
pub(super) fn stock_object_for_index(object: i32) -> Option<GdiObject> {
    if let Some(stock_font) = stock_font_for_index(object) {
        return Some(stock_font);
    }

    match object {
        WHITE_BRUSH => Some(GdiObject::Brush(Brush { color: 0x00FF_FFFF })),
        LTGRAY_BRUSH => Some(GdiObject::Brush(Brush { color: 0x00C0_C0C0 })),
        GRAY_BRUSH => Some(GdiObject::Brush(Brush { color: 0x0080_8080 })),
        DKGRAY_BRUSH => Some(GdiObject::Brush(Brush { color: 0x0040_4040 })),
        BLACK_BRUSH => Some(GdiObject::Brush(Brush { color: 0x0000_0000 })),
        NULL_BRUSH => Some(GdiObject::Brush(Brush { color: 0x0000_0000 })),
        WHITE_PEN => Some(GdiObject::Pen(Pen {
            style: PS_SOLID,
            width: 1,
            color: 0x00FF_FFFF,
        })),
        BLACK_PEN => Some(GdiObject::Pen(Pen {
            style: PS_SOLID,
            width: 1,
            color: 0x0000_0000,
        })),
        // The stock null pen inks no pixel at all.
        NULL_PEN => Some(GdiObject::Pen(Pen {
            style: PS_NULL,
            width: 1,
            color: 0x0000_0000,
        })),
        // Current renderer does not support dynamic DC pen/brush colors yet.
        DC_BRUSH => Some(GdiObject::Brush(Brush { color: 0x0000_0000 })),
        DC_PEN => Some(GdiObject::Pen(Pen {
            style: PS_SOLID,
            width: 1,
            color: 0x0000_0000,
        })),
        _ => None,
    }
}
