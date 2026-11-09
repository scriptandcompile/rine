//! Font metrics behind `GetTextExtentPoint32`: the text metrics a DC reports
//! come from the metrics half of the font objects `CreateFont*` creates.
//!
//! A [`crate::objects::GdiObject::Font`] carries the Win32 `CreateFont*`
//! request; this module resolves that request to a real face on the host
//! (via `fontdb` + `fontdue`, the same pairing `DrawTextW` uses in user32)
//! and measures strings against it. `GetTextExtentPoint32` reports the
//! result, so changing the face height, weight, or italic selection
//! changes what it measures.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use fontdb::{Database, Family, Query, Stretch, Style, Weight};
use fontdue::{Font, FontSettings};

use crate::objects::Font as GdiFont;
use rine_types::windows::Size;

/// Measures `text` as it would be laid out with `font` (the default UI face
/// when `None`), returning the `SIZE` `GetTextExtentPoint32` reports: the
/// summed advance widths of the glyphs (with kerning) for `cx`, and the
/// font's line height for `cy`.
///
/// When the host has no usable font file, deterministic height-based
/// metrics are returned instead, so extents still track the requested
/// font height.
pub(crate) fn measure_text(font: Option<&GdiFont>, text: &str) -> Size {
    // Win32 heights are negative for character (em) height and positive for
    // cell height; measurement uses the magnitude either way. A zero height
    // asks Windows' font mapper for its default; 12px is this module's
    // deterministic stand-in for that default.
    let requested = font.map_or(0, |f| f.height.abs());
    let height = if requested == 0 { 12 } else { requested };
    let face = face_for(
        font.and_then(|f| f.face_name.clone()),
        font.map_or(0, |f| f.weight),
        font.is_some_and(|f| f.italic != 0),
    );

    let Some(face) = face else {
        return fallback_metrics(height, text);
    };

    let px = height as f32;

    let mut advance = 0.0f32;
    let mut previous: Option<char> = None;
    for ch in text.chars() {
        if let Some(previous) = previous {
            advance += face.horizontal_kern(previous, ch, px).unwrap_or(0.0);
        }
        advance += face.metrics(ch, px).advance_width;
        previous = Some(ch);
    }

    let line_height = face
        .horizontal_line_metrics(px)
        .map_or(px, |metrics| metrics.new_line_size);

    Size {
        cx: advance.round().max(0.0) as i32,
        cy: line_height.round().max(1.0) as i32,
    }
}

/// Builds deterministic metrics for hosts without usable font files: each
/// glyph occupies half the font height and the extent height is the font
/// height, so metrics still follow `CreateFont*` parameters.
fn fallback_metrics(height: i32, text: &str) -> Size {
    Size {
        cx: text.chars().count() as i32 * height / 2,
        cy: height,
    }
}

type FaceCacheKey = (Option<String>, i32, bool);

fn face_for(face_name: Option<String>, weight: i32, italic: bool) -> Option<Font> {
    // Process-wide face cache owned by the Device Context module's font
    // metrics. It holds host font faces only — nothing from the GDI handle
    // space lives here.
    static CACHE: OnceLock<Mutex<HashMap<FaceCacheKey, Option<Font>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));

    let key = (face_name.clone(), weight, italic);
    {
        let cache_guard = cache.lock().unwrap();
        if let Some(face) = cache_guard.get(&key) {
            return face.clone();
        }
    }

    let loaded = load_face(face_name.as_deref(), weight, italic);

    let mut cache_guard = cache.lock().unwrap();
    cache_guard.insert(key, loaded.clone());
    loaded
}

fn load_face(face_name: Option<&str>, weight: i32, italic: bool) -> Option<Font> {
    let mut db = Database::new();
    db.load_system_fonts();

    let mut families = Vec::new();
    if let Some(face_name) = face_name {
        families.push(Family::Name(face_name));
    }
    families.push(Family::Name("Segoe UI"));
    families.push(Family::Name("Noto Sans"));
    families.push(Family::SansSerif);

    let query = Query {
        families: &families,
        weight: db_weight(weight),
        stretch: Stretch::Normal,
        style: if italic { Style::Italic } else { Style::Normal },
    };

    let id = db
        .query(&query)
        .or_else(|| db.faces().next().map(|f| f.id))?;
    db.with_face_data(id, |data, face_index| {
        Font::from_bytes(
            data,
            FontSettings {
                collection_index: face_index,
                ..FontSettings::default()
            },
        )
        .ok()
    })?
}

/// Maps the Win32 `FW_*` weight from `CreateFont*` onto a `fontdb` weight;
/// `FW_DONTNEED` (0) means "don't care".
fn db_weight(weight: i32) -> Weight {
    if (1..=1000).contains(&weight) {
        Weight(weight as u16)
    } else {
        Weight::NORMAL
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn font(height: i32) -> GdiFont {
        GdiFont {
            height,
            width: 0,
            escapement: 0,
            orientation: 0,
            weight: 400,
            italic: 0,
            underline: 0,
            strike_out: 0,
            char_set: 0,
            out_precision: 0,
            clip_precision: 0,
            quality: 0,
            pitch_and_family: 0,
            face_name: None,
        }
    }

    #[test]
    fn extents_scale_with_font_height() {
        let small = measure_text(Some(&font(-12)), "Hello world");
        let large = measure_text(Some(&font(-36)), "Hello world");

        assert!(large.cx > small.cx);
        assert!(large.cy > small.cy);
    }

    #[test]
    fn empty_text_measures_zero_width() {
        let extent = measure_text(Some(&font(-12)), "");
        assert_eq!(extent.cx, 0);
        assert!(extent.cy > 0);
    }
}
