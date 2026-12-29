#[derive(Clone)]
pub(crate) struct Bitmap {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) pixels: Vec<u32>,
}

impl Bitmap {
    pub(crate) fn new(width: i32, height: i32) -> Option<Self> {
        if width <= 0 || height <= 0 {
            return None;
        }

        let width = width as usize;
        let height = height as usize;
        Some(Self {
            width,
            height,
            pixels: vec![0; width.saturating_mul(height)],
        })
    }

    #[allow(dead_code)]
    pub(crate) fn index(&self, x: i32, y: i32) -> Option<usize> {
        if x < 0 || y < 0 {
            return None;
        }

        let x = x as usize;
        let y = y as usize;
        if x >= self.width || y >= self.height {
            return None;
        }

        Some(y * self.width + x)
    }
}

#[derive(Clone, Copy)]
#[allow(dead_code)]
pub(crate) struct Brush {
    pub(crate) color: u32,
}

#[derive(Clone, Copy)]
pub(crate) struct Pen {
    /// The style `CreatePen` was asked for: one of the `PS_*` styles, which
    /// decides whether the pen inks at all and how a line repeats its dashes.
    pub(crate) style: i32,
    /// The width `CreatePen` was asked for, in logical units. A zero or
    /// negative width asks for the one-pixel cosmetic line.
    pub(crate) width: i32,
    pub(crate) color: u32,
}

#[derive(Clone)]
#[allow(dead_code)]
pub(crate) struct Font {
    pub(crate) height: i32,
    pub(crate) width: i32,
    pub(crate) escapement: i32,
    pub(crate) orientation: i32,
    pub(crate) weight: i32,
    pub(crate) italic: u32,
    pub(crate) underline: u32,
    pub(crate) strike_out: u32,
    pub(crate) char_set: u32,
    pub(crate) out_precision: u32,
    pub(crate) clip_precision: u32,
    pub(crate) quality: u32,
    pub(crate) pitch_and_family: u32,
    pub(crate) face_name: Option<String>,
}

#[allow(dead_code)]
pub(crate) enum GdiObject {
    Bitmap(Bitmap),
    Brush(Brush),
    Pen(Pen),
    Font(Font),
}

/// Which kind of device context a table entry is, and — for window DCs —
/// which window it was acquired for. Both kinds live in the one DC table
/// and take handles from the one allocator (see [`crate::state`]).
#[derive(Clone, Copy, Default)]
pub(crate) enum DcKind {
    /// Created by `create_compatible_dc`; draws into its selected bitmap.
    #[default]
    Memory,
    /// Acquired by `acquire_window_dc` for a window (GetDC/GetWindowDC/
    /// BeginPaint). `hwnd` is the raw window handle from the window registry.
    Window { hwnd: usize },
}

pub(crate) struct DeviceContext {
    pub(crate) kind: DcKind,
    pub(crate) selected_bitmap: Option<usize>,
    pub(crate) selected_brush: Option<usize>,
    pub(crate) selected_pen: Option<usize>,
    pub(crate) selected_font: Option<usize>,
    pub(crate) bk_mode: i32,
    pub(crate) map_mode: i32,
    pub(crate) owned_objects: Vec<usize>,
}

impl DeviceContext {
    /// The window this DC was acquired for, if it is a window DC.
    pub(crate) fn owner_hwnd(&self) -> Option<usize> {
        match self.kind {
            DcKind::Memory => None,
            DcKind::Window { hwnd } => Some(hwnd),
        }
    }
}

impl Default for DeviceContext {
    fn default() -> Self {
        Self {
            kind: DcKind::Memory,
            selected_bitmap: None,
            selected_brush: None,
            selected_pen: None,
            selected_font: None,
            // Windows defaults for a newly created memory DC.
            bk_mode: crate::ops::OPAQUE,
            map_mode: crate::ops::MM_TEXT,
            owned_objects: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitmap_new_valid_dimensions() {
        let bm = Bitmap::new(32, 16).expect("valid dimensions should create bitmap");
        assert_eq!(bm.width, 32);
        assert_eq!(bm.height, 16);
        assert_eq!(bm.pixels.len(), 32 * 16);
        assert!(bm.pixels.iter().all(|&p| p == 0));
    }

    #[test]
    fn bitmap_new_zero_width() {
        assert!(Bitmap::new(0, 16).is_none());
    }

    #[test]
    fn bitmap_new_zero_height() {
        assert!(Bitmap::new(32, 0).is_none());
    }

    #[test]
    fn bitmap_new_negative_width() {
        assert!(Bitmap::new(-1, 16).is_none());
    }

    #[test]
    fn bitmap_new_negative_height() {
        assert!(Bitmap::new(32, -8).is_none());
    }

    #[test]
    fn bitmap_new_one_by_one() {
        let bm = Bitmap::new(1, 1).expect("1x1 is valid");
        assert_eq!(bm.width, 1);
        assert_eq!(bm.height, 1);
        assert_eq!(bm.pixels.len(), 1);
    }

    #[test]
    fn bitmap_index_valid() {
        let bm = Bitmap::new(10, 10).unwrap();
        assert_eq!(bm.index(0, 0), Some(0));
        assert_eq!(bm.index(5, 3), Some(3 * 10 + 5));
        assert_eq!(bm.index(9, 9), Some(9 * 10 + 9));
    }

    #[test]
    fn bitmap_index_negative_x() {
        let bm = Bitmap::new(10, 10).unwrap();
        assert!(bm.index(-1, 0).is_none());
    }

    #[test]
    fn bitmap_index_negative_y() {
        let bm = Bitmap::new(10, 10).unwrap();
        assert!(bm.index(0, -5).is_none());
    }

    #[test]
    fn bitmap_index_out_of_bounds_x() {
        let bm = Bitmap::new(10, 10).unwrap();
        assert!(bm.index(10, 0).is_none());
        assert!(bm.index(15, 0).is_none());
    }

    #[test]
    fn bitmap_index_out_of_bounds_y() {
        let bm = Bitmap::new(10, 10).unwrap();
        assert!(bm.index(0, 10).is_none());
        assert!(bm.index(0, 20).is_none());
    }

    #[test]
    fn bitmap_index_out_of_bounds_both() {
        let bm = Bitmap::new(10, 10).unwrap();
        assert!(bm.index(10, 10).is_none());
        assert!(bm.index(100, 100).is_none());
    }
}
