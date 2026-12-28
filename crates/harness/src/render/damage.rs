//! Damage belongs to the persistent R8 coverage texture. Acquiring a
//! presentation image does not guarantee any previous pixels, so the
//! glass pass still composes the visible surface from complete inputs.
use winit::dpi::PhysicalSize;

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
