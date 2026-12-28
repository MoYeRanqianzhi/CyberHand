//! Coverage is the only glyph channel the glass shader consumes. Clip
//! once per bitmap, then blend rows into the R8 texture's CPU image.
//! This keeps offscreen glyphs in a long draft out of the pixel loop
//! and never assigns a fixed foreground color to the finished text.
use cosmic_text::{Color, FontSystem, PhysicalGlyph, Renderer, SwashCache, SwashContent};
use std::ops::Range;

pub(super) struct Ink<'a> {
    pub fonts: &'a mut FontSystem,
    pub cache: &'a mut SwashCache,
    pub mask: &'a mut [u8],
    pub width: usize,
    pub origin: [i32; 2],
    pub clip: Range<i32>,
}

impl Ink<'_> {
    // Return destination and source spans together. Glyph bearings can
    // be negative, an attachment can start off the left edge, and the
    // last row of a mark can extend below the nominal line height.
    fn span(at: i32, size: u32, clip: Range<i32>) -> Option<(Range<usize>, usize)> {
        let start = at.max(clip.start).max(0);
        let end = (at + size as i32).min(clip.end);
        (end > start).then(|| (start as usize..end as usize, (start - at) as usize))
    }
}

impl Renderer for Ink<'_> {
    fn rectangle(&mut self, x: i32, y: i32, w: u32, h: u32, color: Color) {
        let Some((columns, _)) = Self::span(self.origin[0] + x, w, self.clip.clone()) else {
            return;
        };
        let height = (self.mask.len() / self.width) as i32;
        if let Some((rows, _)) = Self::span(self.origin[1] + y, h, 0..height) {
            for row in rows {
                let start = row * self.width + columns.start;
                for alpha in &mut self.mask[start..start + columns.len()] {
                    *alpha = (*alpha).max(color.a());
                }
            }
        }
    }

    fn glyph(&mut self, glyph: PhysicalGlyph, _: Color) {
        let Some(image) = self.cache.get_image(self.fonts, glyph.cache_key) else {
            return;
        };
        let p = image.placement;
        let x = self.origin[0] + glyph.x + p.left;
        let y = self.origin[1] + glyph.y - p.top;
        let Some((columns, left)) = Self::span(x, p.width, self.clip.clone()) else {
            return;
        };
        let height = (self.mask.len() / self.width) as i32;
        let Some((rows, top)) = Self::span(y, p.height, 0..height) else {
            return;
        };
        for (i, row) in rows.enumerate() {
            let src = (top + i) * p.width as usize + left;
            let dst = row * self.width + columns.start;
            let pixels = &mut self.mask[dst..dst + columns.len()];
            // Preserve the strongest coverage where marks overlap. Color
            // emoji contribute alpha, just as in the contrast brush.
            match image.content {
                SwashContent::Mask => {
                    let coverage = &image.data[src..src + columns.len()];
                    for (a, &b) in pixels.iter_mut().zip(coverage) {
                        *a = (*a).max(b);
                    }
                }
                SwashContent::Color => {
                    let rgba = &image.data[4 * src..4 * (src + columns.len())];
                    for (a, p) in pixels.iter_mut().zip(rgba.as_chunks::<4>().0) {
                        *a = (*a).max(p[3]);
                    }
                }
                // The shaper uses grayscale masks for this surface. LCD
                // subpixels have no single-channel coverage contract.
                SwashContent::SubpixelMask => return,
            }
        }
    }
}
