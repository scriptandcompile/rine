//! Windows GDI types (gdi32.dll).
//!
//! This module defines structures and constants for GDI graphics operations.

use core::fmt;

/// A Windows device context handle (HDC).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct HDC(usize);

impl HDC {
    pub const NULL: Self = Self(0);

    #[inline]
    pub const fn from_raw(value: usize) -> Self {
        Self(value)
    }

    #[inline]
    pub const fn as_raw(self) -> usize {
        self.0
    }

    #[inline]
    pub const fn is_null(self) -> bool {
        self.0 == 0
    }
}

impl fmt::Debug for HDC {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "HDC({:#x})", self.0)
    }
}

/// The Windows `TEXTMETRICA` structure written by `GetTextMetricsA`.
///
/// The layout is the Win95-era record — eleven `LONG`s, then nine `BYTE`s,
/// `pshpack4` — 56 bytes on the wire. It keeps `tmDescent` and `tmLastChar`
/// the modern MSDN page omits, because notepad sizes its character grid and
/// caret from them.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextMetricA {
    pub tm_height: i32,
    pub tm_ascent: i32,
    pub tm_descent: i32,
    pub tm_internal_leading: i32,
    pub tm_external_leading: i32,
    pub tm_ave_char_width: i32,
    pub tm_max_char_width: i32,
    pub tm_weight: i32,
    pub tm_overhang: i32,
    pub tm_digitized_aspect_x: i32,
    pub tm_digitized_aspect_y: i32,
    pub tm_first_char: u8,
    pub tm_last_char: u8,
    pub tm_default_char: u8,
    pub tm_break_char: u8,
    pub tm_italic: u8,
    pub tm_underlined: u8,
    pub tm_struck_out: u8,
    pub tm_pitch_and_family: u8,
    pub tm_char_set: u8,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_metric_a_pins_the_win95_era_layout() {
        // Eleven LONGs (44 bytes) then nine BYTEs (9), `pshpack4` aligning
        // the record to 56 bytes. A guest's `TEXTMETRICA` reads the same
        // box the run writes, on both arches.
        assert_eq!(core::mem::size_of::<TextMetricA>(), 56);
        assert_eq!(core::mem::align_of::<TextMetricA>(), 4);
    }
}
