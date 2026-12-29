//! Window controls for undecorated Harness surfaces. The existing window
//! actions retain their semantics, while the same pass as the host glass
//! paints each lens. All positions are relative to the card, below any
//! detached history or stack toolbar.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Light {
    Close = 1,
    Minimize,
    Zoom,
}

/// A card only offers actions it can perform. In particular, a history
/// entry has no unread state to preserve, and a fixed-size popup cannot
/// zoom. The last visible light also determines the end of the hit area.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Lights {
    origin: [f32; 2],
    last: Light,
    pub hover: Option<Light>,
    pub focus: Option<Light>,
    pub pressed: Option<Light>,
    pub zoomed: bool,
}

pub(crate) const SETTINGS: Lights = Lights::new([39., 36.], Light::Zoom);
pub(crate) const PREVIEW: Lights = Lights::new([40., 40.], Light::Close);
pub(crate) const VOICE: Lights = Lights::new([36., 37.], Light::Close);

pub(crate) const fn card(can_hide: bool) -> Lights {
    Lights::new(
        [36., 38.],
        if can_hide {
            Light::Minimize
        } else {
            Light::Close
        },
    )
}

impl Lights {
    // A continuous strip of 22-point targets leaves room between the
    // 14-point lenses. Crossing the gap keeps the group glyphs visible.
    const STEP: f32 = 22.;

    const fn new(origin: [f32; 2], last: Light) -> Self {
        Self {
            origin,
            last,
            hover: None,
            focus: None,
            pressed: None,
            zoomed: false,
        }
    }

    pub fn cell(self, light: Light) -> [f32; 3] {
        let [x, y] = self.origin;
        [
            x + (light as u8 - 1) as f32 * Self::STEP,
            y,
            Self::STEP * 0.5,
        ]
    }

    pub fn hit(self, [x, y]: [f32; 2]) -> Option<Light> {
        [Light::Close, Light::Minimize, Light::Zoom]
            .into_iter()
            .take(self.last as usize)
            .find(|&light| {
                let [cx, cy, half] = self.cell(light);
                (cx - half..cx + half).contains(&x) && (cy - half..cy + half).contains(&y)
            })
    }

    pub fn title_start(self) -> f32 {
        self.cell(self.last)[0] + Self::STEP
    }

    /// Zero is reserved for a missing target so clearing a frame also
    /// disables all hover, keyboard focus and pressed feedback.
    pub(super) fn uniforms(self) -> [f32; 8] {
        let index = |value: Option<Light>| value.map_or(0., |v| v as u8 as f32);
        [
            self.origin[0],
            self.origin[1],
            Self::STEP,
            self.last as u8 as f32,
            index(self.hover),
            index(self.focus),
            index(self.pressed),
            f32::from(self.zoomed),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_visible_lenses_own_their_cell() {
        for lights in [SETTINGS, card(true), card(false), PREVIEW, VOICE] {
            for light in [Light::Close, Light::Minimize, Light::Zoom] {
                let [x, y, half] = lights.cell(light);
                let expected = (light as u8 <= lights.last as u8).then_some(light);
                assert_eq!(lights.hit([x, y]), expected);
                assert_eq!(lights.hit([x - half, y]), expected);
                assert_eq!(lights.hit([x, y + half]), None);
            }
            assert_eq!(lights.hit([lights.title_start(), lights.origin[1]]), None);
        }
    }
}
