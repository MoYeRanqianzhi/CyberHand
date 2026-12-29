//! Track damage only on persistent images. Acquiring a presentation
//! texture does not guarantee any previous pixels, so the glass pass
//! still composes the visible surface from complete inputs.
use winit::dpi::PhysicalSize;

/// Retained popup pixels have a different lifetime from the R8 mask.
/// Only the X11 staging image and the Wayland inline layer can preserve
/// the last presented colors. A native swap chain always paints in full.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum MenuDamage {
    #[default]
    Full,
    Unchanged,
    Rows([u32; 2]),
}

impl MenuDamage {
    /// The shader stores a negative center for the selected item. Include
    /// both the erased and the new highlight. At 44 DIPs from the center
    /// even the broadest shadow in highlight() is zero in f32
    /// (exp2(-((44 - 15.5 - 0.4) / 2.2)^2)). Round outwards at each edge.
    /// A jump across the menu is still just one draw and one transfer.
    pub fn highlight(old: f32, new: f32, scale: f32, height: u32) -> Self {
        if old == new {
            return Self::Unchanged;
        }
        if old >= 0. || new >= 0. {
            return Self::Full;
        }
        let top = ((-old.max(new) - 44.) * scale).floor().max(0.) as u32;
        let bottom = (((-old.min(new) + 44.) * scale).ceil() as u32).min(height);
        if top >= bottom {
            Self::Unchanged
        } else if top == 0 && bottom == height {
            Self::Full
        } else {
            Self::Rows([top, bottom])
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Damage {
    pub at: [u32; 2],
    pub width: u32,
    pub height: u32,
}

impl Damage {
    /// One bounding box trades a few unchanged pixels between glyphs
    /// for a single queue write. Split over rows first so large blank
    /// margins compare in bulk. Once an edge is known, only search
    /// outside it on subsequent lines.
    pub fn between(size: PhysicalSize<u32>, old: &[u8], new: &[u8]) -> Option<Self> {
        let stride = size.width as usize;
        debug_assert_eq!(new.len(), stride * size.height as usize);
        if old.len() < new.len() {
            // The texture may have grown or been replaced. No texel in
            // a new allocation is certified by the previous mask.
            return Some(Self {
                at: [0, 0],
                width: size.width,
                height: size.height,
            });
        }
        let mut left = stride;
        let mut right = 0;
        let mut top = size.height;
        let mut bottom = 0;
        let rows = old.chunks_exact(stride).zip(new.chunks_exact(stride));
        for (y, (a, b)) in rows.enumerate() {
            if a == b {
                continue;
            }
            top = top.min(y as u32);
            bottom = y as u32 + 1;
            if let Some(i) = a[..left].iter().zip(&b[..left]).position(|(p, q)| p != q) {
                left = i;
            }
            if let Some(i) = a[right..]
                .iter()
                .zip(&b[right..])
                .rposition(|(p, q)| p != q)
            {
                right += i + 1;
            }
        }
        (top < bottom).then(|| Self {
            at: [left as u32, top],
            width: (right - left) as u32,
            height: bottom - top,
        })
    }

    pub fn offset(&self, stride: u32) -> usize {
        (self.at[1] * stride + self.at[0]) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_damage_handles_fractional_dpi_wrap_and_clipping() {
        use MenuDamage::*;
        let area = MenuDamage::highlight;
        assert_eq!(area(-61., -61., 1., 432), Unchanged);
        assert_eq!(area(-61., -95., 1.25, 540), Rows([21, 174]));
        assert_eq!(area(-95., -61., 1.25, 540), Rows([21, 174]));
        assert_eq!(area(-31., -371., 1., 413), Full);
        assert_eq!(area(-31., -65., 1., 432), Rows([0, 109]));
        assert_eq!(area(-401., -435., 1., 432), Rows([357, 432]));
        assert_eq!(area(-600., -700., 1., 432), Unchanged);
        assert_eq!(area(-61., 0., 1., 432), Full);
    }

    #[test]
    fn changed_bounds_include_deleted_and_disconnected_marks() {
        let size = PhysicalSize::new(17, 9);
        let mut old = vec![0; 17 * 9];
        let mut new = old.clone();
        assert_eq!(Damage::between(size, &old, &new), None);
        old[4 * 17 + 2] = 127;
        new[2 * 17 + 8] = 255;
        new[6 * 17 + 15] = 1;
        let patch = Damage::between(size, &old, &new).unwrap();
        assert_eq!(patch.at, [2, 2]);
        assert_eq!((patch.width, patch.height), (14, 5));
        assert_eq!(patch.offset(size.width), 36);
        // Emulate the original row pitch. Packing just the first dirty
        // row would corrupt the second one on the GPU.
        for y in 0..patch.height {
            let start = patch.offset(size.width) + (y * size.width) as usize;
            let span = start..start + patch.width as usize;
            old[span.clone()].copy_from_slice(&new[span]);
        }
        assert_eq!(old, new);
        new[0] = 1;
        new[17 * 9 - 1] = 2;
        assert_eq!(
            Damage::between(size, &old, &new),
            Damage::between(size, &[], &new)
        );
        assert_eq!(Damage::between(size, &new[..17], &new).unwrap().height, 9);
        assert_eq!(
            Damage::between(PhysicalSize::new(17, 1), &new, &new[..17]),
            None
        );
    }
}
