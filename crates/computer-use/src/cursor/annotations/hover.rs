//! One non-activating close button follows the hovered drawing. A separate
//! window keeps the entire ink surface transparent to both humans and
//! programmatic input. Motion wakes the worker only while it has targets.
use super::{Canvas, LayerId, Wake, Window};
use crate::desktop::{Display, Point, Region};
use anyhow::{Context, Result, ensure};
use std::{
    cell::Cell,
    time::{Duration, Instant},
};
use tiny_skia::{LineCap, Paint, PathBuilder, Pixmap, Stroke, Transform};

#[derive(Default)]
pub(crate) struct Click {
    down: Cell<bool>,
    completed: Cell<bool>,
}

impl Click {
    pub(crate) fn press(&self) {
        self.down.set(true);
    }

    pub(crate) fn release(&self, inside: bool) {
        if self.down.replace(false) && inside {
            self.completed.set(true);
        }
    }

    pub(crate) fn take(&self) -> bool {
        self.completed.replace(false)
    }

    pub(crate) fn reset(&self) {
        self.down.set(false);
        self.completed.set(false);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Target {
    id: LayerId,
    region: Region,
}

impl Target {
    fn corner(self, size: Point, side: i32) -> Point {
        // Keep the center of even a tiny dot available as a hover
        // target. At the top-left screen edge the free side is the right.
        let tiny = self.region.size.iter().all(|&n| n <= side);
        let offset = if tiny { side } else { side / 2 };
        let mut corner =
            std::array::from_fn(|i| (self.region.at[i] - offset).clamp(0, size[i] - side));
        if tiny && self.region.at.iter().all(|&n| n < side) {
            corner[0] = (self.region.at[0] + self.region.size[0]).min(size[0] - side);
        }
        corner
    }

    fn contains(self, point: Point, margin: i32) -> bool {
        (0..2).all(|i| {
            let delta = point[i] - self.region.at[i];
            (-margin..self.region.size[i] + margin).contains(&delta)
        })
    }

    fn over_button(self, point: Point, size: Point, side: i32) -> bool {
        let [x, y] = self.corner(size, side);
        let dx = point[0] - x - side / 2;
        let dy = point[1] - y - side / 2;
        dx * dx + dy * dy <= (side / 2).pow(2)
    }
}

pub(super) struct Controls {
    targets: Vec<Target>,
    dismiss: Box<dyn Fn(LayerId) + Send>,
}

impl Controls {
    pub fn new(layers: &[&Canvas], dismiss: impl Fn(LayerId) + Send + 'static) -> Self {
        let targets = layers
            .iter()
            .rev()
            .filter_map(|layer| {
                Some(Target {
                    id: layer.id(),
                    region: layer.region()?,
                })
            })
            .collect();
        Self {
            targets,
            dismiss: Box::new(dismiss),
        }
    }
}

// Rasterize at display DPI. The slim white border is visible on both
// light and dark backgrounds. No system font or glyph cache is needed.
fn icon(side: i32) -> Result<Pixmap> {
    let mut pixels = Pixmap::new(side as u32, side as u32).context("invalid button size")?;
    let r = side as f32 / 2.;
    let mut paint = Paint::default();
    for (radius, color) in [(r, [255, 255, 255]), (r * 0.88, [28, 32, 42])] {
        let [red, green, blue] = color;
        paint.set_color_rgba8(red, green, blue, 255);
        let circle = PathBuilder::from_circle(r, r, radius).unwrap();
        pixels.fill_path(
            &circle,
            &paint,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
    let mut path = PathBuilder::new();
    let span = r * 0.32;
    for direction in [-span, span] {
        path.move_to(r - span, r - direction);
        path.line_to(r + span, r + direction);
    }
    paint.set_color_rgba8(255, 255, 255, 255);
    let stroke = Stroke {
        width: r * 0.17,
        line_cap: LineCap::Round,
        ..Default::default()
    };
    pixels.stroke_path(
        &path.finish().unwrap(),
        &paint,
        &stroke,
        Transform::identity(),
        None,
    );
    Ok(pixels)
}

pub(super) struct Hover {
    button: Window,
    side: i32,
    current: Option<Target>,
    pending: Option<(Target, Instant)>,
    last: Option<Point>,
    controls: Controls,
    enabled: bool,
}

impl Hover {
    pub fn open(display: &Display, controls: Controls) -> Result<Self> {
        #[cfg(windows)]
        let mut button = Window::new()?;
        #[cfg(target_os = "linux")]
        let mut button = Window::new(true)?;
        button.layout(display.origin, true)?;
        let side = 2 * (11. * button.scale).round() as i32;
        ensure!(
            display.size().iter().all(|&n| n >= side),
            "display too small for close control"
        );
        let pixels = icon(side)?;
        button.enable_button(&pixels)?;
        button.upload(pixels, display.origin)?;
        let last = display.local_point(button.point(false, false)?).ok();
        Ok(Self {
            button,
            side,
            last,
            controls,
            current: None,
            pending: None,
            enabled: true,
        })
    }

    fn hide(&mut self) -> Result<()> {
        self.pending = None;
        self.button.click.reset();
        if self.current.take().is_some() {
            self.button.hide(false)?;
        }
        Ok(())
    }

    pub fn replace(&mut self, display: &Display, controls: Controls) -> Result<()> {
        self.controls = controls;
        if let Some(target) = self.current {
            if self.controls.targets.contains(&target) {
                // The freshly painted ink window may now be above us.
                self.button
                    .reposition(display.desktop_point(target.corner(display.size(), self.side))?)?;
            } else {
                self.hide()?;
            }
        }
        if self
            .pending
            .is_some_and(|(target, _)| !self.controls.targets.contains(&target))
        {
            self.pending = None;
        }
        Ok(())
    }

    pub fn enable(&mut self, display: &Display, enabled: bool) -> Result<()> {
        if self.enabled != enabled {
            self.hide()?;
            self.button.track(enabled)?;
            self.last = display.local_point(self.button.point(false, false)?).ok();
            self.enabled = enabled;
        }
        Ok(())
    }

    pub fn wait(&mut self, wake: &Wake, display: &Display) -> Result<()> {
        self.button
            .wait(wake, self.pending.map(|(_, deadline)| deadline))?;
        if !self.enabled {
            return Ok(());
        }
        let point = display.local_point(self.button.point(false, false)?).ok();
        let moved = self.last != point;
        self.last = point;
        let Some(at) = point else { return self.hide() };
        let size = display.size();
        let next = self
            .controls
            .targets
            .iter()
            .find(|t| t.contains(at, 0))
            .copied();
        if let Some(target) = self.current {
            let over = target.over_button(at, size, self.side);
            if self.button.click.take() && over {
                self.hide()?;
                (self.controls.dismiss)(target.id);
                return Ok(());
            }
            // The small margin keeps the button reachable when the path
            // from a narrow stroke to the button crosses its upper edge.
            if !over {
                self.button.click.reset();
            }
            if over || next == Some(target) || next.is_none() && target.contains(at, self.side / 2)
            {
                return Ok(());
            }
            self.hide()?;
        }
        if moved {
            // Never materialize an input target under a stationary
            // pointer. A click on the drawing must reach the app below.
            self.pending = next
                .filter(|t| !t.over_button(at, size, self.side))
                .map(|t| (t, Instant::now() + Duration::from_millis(180)));
        }
        if let Some((target, deadline)) = self.pending
            && Instant::now() >= deadline
        {
            let at = display.desktop_point(target.corner(size, self.side))?;
            self.button.click.reset();
            self.button.reposition(at)?;
            self.button.reveal(false)?;
            self.current = Some(target);
            self.pending = None;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_control_keeps_dots_reachable_and_stays_on_the_shared_display() -> Result<()> {
        let size = [300, 200];
        for at in [[0, 0], [120, 80], [293, 193]] {
            let target = Target {
                id: Canvas::new(size)?.id(),
                region: Region { at, size: [7, 7] },
            };
            for side in [22, 34, 44] {
                let [x, y] = target.corner(size, side);
                assert!(x >= 0 && x + side <= size[0] && y >= 0 && y + side <= size[1]);
                assert!(target.over_button([x + side / 2, y + side / 2], size, side));
                assert!(!target.over_button([at[0] + 3, at[1] + 3], size, side));
            }
        }
        Ok(())
    }
}
