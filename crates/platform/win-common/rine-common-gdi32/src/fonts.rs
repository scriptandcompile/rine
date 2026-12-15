//! The one text renderer of the Device Context module: the font object
//! `CreateFont*` creates resolves to a real face on the host (via `fontdb` +
//! `fontdue`), and that one face answers both halves of every text call the
//! device context makes — the extents `GetTextExtentPoint32` reports and the
//! glyph coverage `TextOut` inks into a device context's surface.
//!
//! Because measurement ([`measure_text`]) and rasterization
//! ([`rasterize_text`]) share one face resolution and one advance layout,
//! the inked pixels of a string land inside the extent the DC reports for
//! it. There is no second renderer to disagree with.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use fontdb::{Database, Family, Query, Stretch, Style, Weight};
use fontdue::{Font, FontSettings};

use crate::objects::Font as GdiFont;
use rine_types::windows::Size;

/// The logical font a string renders with: the parameters this module
/// resolves to a host face, kept separate from the Win32 `CreateFont*`
/// record so the composition path (which reads a control's `WM_GETFONT`
/// font) can request the same renderer.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TextRender {
    /// The explicit face name requested by `CreateFont*`, `None` asking the
    /// host's default UI chain.
    pub face_name: Option<String>,
    /// The requested character height (a negative Win32 height is stored as
    /// its magnitude; 0 asks the font mapper's default, which this module
    /// resolves deterministically).
    pub height: i32,
    /// The Win32 `FW_*` weight (0 = don't care).
    pub weight: i32,
    /// Whether an italic face is requested.
    pub italic: bool,
}

impl TextRender {
    /// The renderer used when a DC has no font selected: the default UI face
    /// at this module's deterministic default height.
    pub fn default_ui() -> Self {
        Self {
            face_name: None,
            height: 0,
            weight: 0,
            italic: false,
        }
    }

    /// The renderer matching a `CreateFont*` record.
    pub(crate) fn from_gdi_font(font: &GdiFont) -> Self {
        Self {
            face_name: font
                .face_name
                .clone()
                .filter(|name| !name.trim().is_empty()),
            height: font.height.abs(),
            weight: font.weight,
            italic: font.italic != 0,
        }
    }

    fn pixel_height(&self) -> f32 {
        // Win32 heights are negative for character (em) height and positive
        // for cell height; rendering uses the magnitude either way. A zero
        // height asks Windows' font mapper for its default; 12px is this
        // module's deterministic stand-in for that default.
        if self.height == 0 {
            12.0
        } else {
            self.height.unsigned_abs() as f32
        }
    }
}

/// Measures `text` as it would be laid out with `render`, returning the
/// `SIZE` `GetTextExtentPoint32` reports: the summed advance widths of the
/// glyphs (with kerning) for `cx`, and the font's line height for `cy`.
///
/// When the host has no usable font file, deterministic height-based
/// metrics are returned instead, so extents still track the requested
/// font height.
pub(crate) fn measure_text(render: &TextRender, text: &str) -> Size {
    let px = render.pixel_height();
    let face = match face_for(render.face_name.clone(), render.weight, render.italic) {
        Some(face) => face,
        None => return fallback_metrics(px as i32, text),
    };

    let advance = layout_advances(&face, px, text);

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

/// A glyph laid out and rasterized by the one renderer: coverage rows for a
/// `width` x `height` cell, positioned relative to the text reference point.
pub(crate) struct RasterizedGlyph {
    /// Offset from the reference point to the glyph's left edge.
    pub x: i32,
    /// Offset from the reference point to the glyph's top edge.
    pub y: i32,
    pub width: usize,
    pub height: usize,
    /// Row-major coverage, one byte per pixel (0 = transparent).
    pub coverage: Vec<u8>,
}

/// Lays `text` out in a single line starting at the reference point
/// (`x`, `y` — the top-left of the text, as `TextOut` treats it) and
/// rasterizes every visible glyph from the same face measurement reports.
///
/// Returns `None` when the host has no face matching `render`, so there is
/// nothing to ink: the caller reports failure rather than the empty success
/// that would pretend the text was drawn.
pub(crate) fn rasterize_text(
    render: &TextRender,
    x: i32,
    y: i32,
    text: &str,
) -> Option<Vec<RasterizedGlyph>> {
    let px = render.pixel_height();
    let face = face_for(render.face_name.clone(), render.weight, render.italic)?;

    // First pass: the same advance walk `measure_text` sums, recording each
    // glyph's pen position.
    struct Placed {
        pen_x: f32,
        ch: char,
    }
    let mut placed = Vec::new();
    let mut pen_x = 0.0f32;
    let mut previous: Option<char> = None;
    for ch in text.chars() {
        if let Some(previous) = previous {
            pen_x += face.horizontal_kern(previous, ch, px).unwrap_or(0.0);
        }
        placed.push(Placed { pen_x, ch });
        pen_x += face.metrics(ch, px).advance_width;
        previous = Some(ch);
    }

    // Second pass: rasterize, then translate so the run's topmost inked
    // pixel sits on the reference point — Windows anchors TextOut's (x, y)
    // at the top-left of the first character, not its baseline.
    let mut glyphs: Vec<(f32, fontdue::Metrics, Vec<u8>)> = placed
        .iter()
        .map(|placed| {
            let (metrics, coverage) = face.rasterize(placed.ch, px);
            (placed.pen_x, metrics, coverage)
        })
        .collect();

    let run_top = glyphs
        .iter()
        .filter(|(_, metrics, _)| metrics.width > 0 && metrics.height > 0)
        .map(|(_, metrics, _)| -(metrics.height as f32) - metrics.ymin as f32)
        .fold(f32::MAX, f32::min);

    // `run_top` holds the highest (most negative) top offset; f32::MAX
    // sentinel when nothing is inked.
    let top_shift = if run_top == f32::MAX { 0.0 } else { -run_top };

    let inked = glyphs
        .drain(..)
        .filter_map(|(pen_x, metrics, coverage)| {
            if metrics.width == 0 || metrics.height == 0 {
                return None;
            }
            let glyph_x = (x as f32 + pen_x + metrics.xmin as f32).round() as i32;
            let top_offset = -(metrics.height as f32) - metrics.ymin as f32;
            let glyph_y = (y as f32 + top_offset + top_shift).round() as i32;
            Some(RasterizedGlyph {
                x: glyph_x,
                y: glyph_y,
                width: metrics.width,
                height: metrics.height,
                coverage,
            })
        })
        .collect();

    Some(inked)
}

/// Sums the advance widths (with kerning) `text` walks in `px` size with
/// `face`. The shared layout walk: `measure_text` and `rasterize_text`
/// agree by construction.
fn layout_advances(face: &Font, px: f32, text: &str) -> f32 {
    let mut advance = 0.0f32;
    let mut previous: Option<char> = None;
    for ch in text.chars() {
        if let Some(previous) = previous {
            advance += face.horizontal_kern(previous, ch, px).unwrap_or(0.0);
        }
        advance += face.metrics(ch, px).advance_width;
        previous = Some(ch);
    }
    advance
}

type FaceCacheKey = (Option<String>, i32, bool);

fn face_for(face_name: Option<String>, weight: i32, italic: bool) -> Option<Font> {
    // Process-wide face cache owned by the Device Context module's text
    // renderer. It holds host font faces only — nothing from the GDI handle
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

    fn render(height: i32) -> TextRender {
        TextRender {
            face_name: None,
            height,
            weight: 400,
            italic: false,
        }
    }

    #[test]
    fn extents_scale_with_font_height() {
        let small = measure_text(&render(12), "Hello world");
        let large = measure_text(&render(36), "Hello world");

        assert!(large.cx > small.cx);
        assert!(large.cy > small.cy);
    }

    #[test]
    fn empty_text_measures_zero_width() {
        let extent = measure_text(&render(12), "");
        assert_eq!(extent.cx, 0);
        assert!(extent.cy > 0);
    }

    #[test]
    fn glyphs_land_inside_the_measured_extent() {
        // Extents and rendered glyphs come from one renderer, so the inked
        // bounds sit inside the reported extent.
        let render = render(24);
        let text = "Hi";
        let extent = measure_text(&render, text);
        let glyphs = rasterize_text(&render, 10, 20, text).expect("host face rasterizes glyphs");
        assert!(!glyphs.is_empty(), "host face rasterizes glyphs");

        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        let mut inked = 0usize;
        for glyph in &glyphs {
            min_x = min_x.min(glyph.x);
            min_y = min_y.min(glyph.y);
            max_x = max_x.max(glyph.x + glyph.width as i32);
            max_y = max_y.max(glyph.y + glyph.height as i32);
            inked += glyph.coverage.iter().filter(|&&c| c > 0).count();
        }
        assert!(inked > 0);

        // Slack of one em accounts for advance-vs-ink side bearings and the
        // line-height descent below the inked run.
        let em = 24;
        assert!(min_x >= 10 - em / 2, "ink starts at {min_x}");
        assert!(max_x <= 10 + extent.cx + em / 2, "ink ends at {max_x}");
        assert!(min_y >= 20 - em / 2, "ink top at {min_y}");
        assert!(
            max_y <= 20 + extent.cy + em,
            "ink bottom {max_y} exceeds extent {extent:?} at y 20"
        );
        // The extent width tracks the inked run's width.
        let ink_width = max_x - min_x;
        assert!(
            (extent.cx - em..=extent.cx + em).contains(&ink_width),
            "extent cx {} far from ink width {ink_width}",
            extent.cx
        );
    }
}
