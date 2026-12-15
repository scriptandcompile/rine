//! The pixel surface a device context draws into.
//!
//! A [`Surface`] is the drawing target half of a window device context: the
//! record `GetDC`/`BeginPaint` acquire hands out, `TextOut` renders glyph
//! coverage into, and the present path composites onto the screen. Pixels are
//! 32-bit premultiplied ARGB, the format the native present path uploads.
//!
//! [`PixelSurface`] is the shared shape every drawing operation in
//! [`crate::ops`] writes through: surfaces and the bitmaps selected into
//! memory DCs alike go through it, so an operation reaches either target
//! without a second implementation.

use crate::objects::Bitmap;

/// A pixel surface sized by the window it belongs to.
#[derive(Clone)]
pub struct Surface {
    width: usize,
    height: usize,
    pixels: Vec<u32>,
}

impl Surface {
    /// Creates a surface of `width` by `height` pixels, cleared to
    /// transparent black.
    ///
    /// Returns `None` when the dimensions are not usable: non-positive, or
    /// past the ceiling a Windows window can reach. The ceiling keeps a
    /// bogus client rectangle from making this runtime allocate gigabytes
    /// that the present path could not upload anyway.
    pub fn new(width: i32, height: i32) -> Option<Self> {
        if width <= 0 || height <= 0 || width > 32_768 || height > 32_768 {
            return None;
        }

        let width = width as usize;
        let height = height as usize;
        if width * height > 64 * 1024 * 1024 {
            return None;
        }
        Some(Self {
            width,
            height,
            pixels: vec![0; width * height],
        })
    }

    /// The surface width in pixels.
    pub fn width(&self) -> usize {
        self.width
    }

    /// The surface height in pixels.
    pub fn height(&self) -> usize {
        self.height
    }

    /// The pixels, in row-major premultiplied ARGB order.
    pub fn pixels(&self) -> &[u32] {
        &self.pixels
    }

    /// Overwrites every pixel with `color`. The surface background `GetDC`
    /// starts a window DC with is opaque white, matching the `COLOR_WINDOW`
    /// system color the native path clears to.
    pub fn fill(&mut self, color: u32) {
        self.pixels.fill(color);
    }
}

impl PixelSurface for Surface {
    fn surface_width(&self) -> usize {
        self.width
    }

    fn surface_height(&self) -> usize {
        self.height
    }

    fn surface_pixels(&mut self) -> &mut Vec<u32> {
        &mut self.pixels
    }
}

impl PixelSurface for Bitmap {
    fn surface_width(&self) -> usize {
        self.width
    }

    fn surface_height(&self) -> usize {
        self.height
    }

    fn surface_pixels(&mut self) -> &mut Vec<u32> {
        &mut self.pixels
    }
}

/// The shared drawing shape: a width, a height, and writable ARGB pixels.
/// Both [`Surface`] and [`Bitmap`] implement it, so the drawing operations in
/// [`crate::ops`] write a window's surface and a memory DC's bitmap through
/// the same code.
pub(crate) trait PixelSurface {
    fn surface_width(&self) -> usize;
    fn surface_height(&self) -> usize;
    fn surface_pixels(&mut self) -> &mut Vec<u32>;

    /// The pixel index at (`x`, `y`), or `None` when the point lies outside
    /// the surface.
    fn surface_index(&self, x: i32, y: i32) -> Option<usize> {
        if x < 0 || y < 0 {
            return None;
        }
        let x = x as usize;
        let y = y as usize;
        if x >= self.surface_width() || y >= self.surface_height() {
            return None;
        }
        Some(y * self.surface_width() + x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surface_new_valid_dimensions() {
        let surface = Surface::new(3, 2).expect("valid dimensions should create a surface");
        assert_eq!(surface.width(), 3);
        assert_eq!(surface.height(), 2);
        assert_eq!(surface.pixels().len(), 6);
    }

    #[test]
    fn surface_new_rejects_empty_dimensions() {
        assert!(Surface::new(0, 4).is_none());
        assert!(Surface::new(4, 0).is_none());
        assert!(Surface::new(-1, 4).is_none());
    }

    #[test]
    fn fill_sets_every_pixel() {
        let mut surface = Surface::new(2, 2).unwrap();
        surface.fill(0xFF00_00_FF);
        assert!(surface.pixels().iter().all(|&p| p == 0xFF00_00_FF));
    }

    #[test]
    fn index_maps_and_clips() {
        let surface = Surface::new(4, 4).unwrap();
        assert_eq!(surface.surface_index(0, 0), Some(0));
        assert_eq!(surface.surface_index(3, 1), Some(7));
        assert_eq!(surface.surface_index(-1, 0), None);
        assert_eq!(surface.surface_index(4, 0), None);
    }
}
