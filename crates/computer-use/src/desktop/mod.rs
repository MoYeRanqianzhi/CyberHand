//! Common physical input boundary. Mouse and key events are only issued here,
//! never by an accessibility target or an untrusted transport command.
mod capture;
#[cfg(windows)]
pub(crate) mod windows;
#[cfg(windows)]
pub(crate) use windows::Native;
#[cfg(windows)]
pub use windows::{ScreenCapture, displays, pointer};
#[cfg(target_os = "linux")]
pub(crate) mod linux;
use anyhow::{Context, Result, bail, ensure};
#[cfg(target_os = "linux")]
pub(crate) use linux::Native;
#[cfg(target_os = "linux")]
pub use linux::{ScreenCapture, displays, pointer};
use serde::{Deserialize, Serialize};
use std::{cell::Cell, time::Duration};
use tokio::time::{Instant, sleep, sleep_until};

pub type Point = [i32; 2];

/// A rectangle in physical pixels, with an inclusive top-left point and
/// a positive width and height. A capture never spans multiple outputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Region {
    pub at: Point,
    pub size: Point,
}

// Keep a complete stroke small enough to preflight before injecting any input.
// Even the longest gesture generates at most 7,500 timed pointer moves.
pub(crate) const MAX_STROKE_POINTS: usize = 2048;
const DRAG_MS: u64 = 96;

/// One output in physical desktop coordinates. The origin can be negative.
/// IDs belong to the current desktop and may change after a reconnect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Display {
    pub id: String,
    pub origin: Point,
    pub width: i32,
    pub height: i32,
    pub primary: bool,
}

impl Display {
    pub fn size(&self) -> Point {
        [self.width, self.height]
    }

    /// The complete output in absolute desktop coordinates.
    pub fn bounds(&self) -> Region {
        Region {
            at: self.origin,
            size: self.size(),
        }
    }

    // Compare the size with the remaining pixels instead of adding an
    // untrusted width to a signed origin. Refuse to clamp or capture a
    // neighbor's pixels when the requested rectangle crosses a boundary.
    fn check_region(&self, region: Region) -> Result<()> {
        let [x, y] = self.local_point(region.at)?;
        let [w, h] = region.size;
        ensure!(
            (1..=self.width - x).contains(&w) && (1..=self.height - y).contains(&h),
            "region must have positive dimensions and fit inside one display"
        );
        Ok(())
    }

    pub fn contains(&self, point: Point) -> bool {
        (0..2).all(|i| {
            point[i]
                .checked_sub(self.origin[i])
                .is_some_and(|offset| (0..self.size()[i]).contains(&offset))
        })
    }

    /// Convert a physical desktop point back to this display's image.
    /// Containment checks both subtractions, including at negative origins.
    pub fn local_point(&self, [x, y]: Point) -> Result<Point> {
        ensure!(self.contains([x, y]), "point outside display");
        Ok([x - self.origin[0], y - self.origin[1]])
    }

    /// Convert a pixel inside this output to its desktop position. Reject
    /// out-of-image coordinates before applying the signed origin.
    pub fn desktop_point(&self, [x, y]: Point) -> Result<Point> {
        ensure!(
            (0..self.width).contains(&x) && (0..self.height).contains(&y),
            "point outside display"
        );
        Ok([
            self.origin[0]
                .checked_add(x)
                .context("invalid display origin")?,
            self.origin[1]
                .checked_add(y)
                .context("invalid display origin")?,
        ])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Button {
    #[default]
    Left,
    Middle,
    Right,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum Action {
    Move {
        at: Point,
    },
    Click {
        at: Point,
        #[serde(default)]
        button: Button,
    },
    Double {
        at: Point,
        #[serde(default)]
        button: Button,
    },
    Drag {
        at: Point,
        to: Point,
        #[serde(default)]
        button: Button,
    },
    /// Press once, follow every vertex in order, then release. The 2–2048
    /// points share the total duration equally between consecutive pairs.
    /// Allow at least 4 ms per segment and at most 60 seconds in total.
    /// Repeating a point spends one segment holding the pointer still.
    Stroke {
        points: Vec<Point>,
        duration_ms: u64,
        #[serde(default)]
        button: Button,
    },
    Scroll {
        #[serde(default)]
        dx: i32,
        #[serde(default)]
        dy: i32,
        at: Option<Point>,
    },
    Press {
        key: String,
    },
    Text {
        text: String,
    },
    Wait {
        ms: u64,
    },
}

impl Action {
    /// Validate an action against a single image, before any origin offset.
    pub fn validate(&self, size: Point) -> Result<()> {
        self.validate_with(|[x, y]| (0..size[0]).contains(&x) && (0..size[1]).contains(&y))
    }
    fn validate_with(&self, inside: impl Fn(Point) -> bool) -> Result<()> {
        if let Some(p) = self.at() {
            ensure!(inside(p), "point outside display")
        }
        match self {
            Self::Drag { at, to, .. } => {
                ensure!(inside(*to), "drag ends outside display");
                // Validate every injected point before pressing the button.
                // Two valid endpoints can have a gap between their monitors.
                ensure!(
                    stroke_path(&[*at, *to], DRAG_MS).all(|(point, _)| inside(point)),
                    "drag crosses a display gap"
                );
            }
            Self::Stroke {
                points,
                duration_ms,
                ..
            } => {
                ensure!(
                    (2..=MAX_STROKE_POINTS).contains(&points.len()),
                    "stroke requires 2 to {MAX_STROKE_POINTS} points"
                );
                ensure!(
                    (4 * (points.len() as u64 - 1)..=60_000).contains(duration_ms),
                    "stroke requires at least 4 ms per segment and at most 60000 ms total"
                );
                ensure!(
                    points.iter().copied().all(&inside),
                    "stroke point outside display"
                );
                ensure!(
                    stroke_path(points, *duration_ms).all(|(point, _)| inside(point)),
                    "stroke crosses a display gap"
                );
            }
            Self::Scroll { dx, dy, .. } => ensure!(
                (1..=100).contains(&dx.unsigned_abs().max(dy.unsigned_abs())),
                "expected 1 to 100 scroll steps per axis"
            ),
            Self::Press { key } => ensure!((1..=100).contains(&key.len()), "invalid key chord"),
            Self::Text { text } => ensure!(
                (1..=65536).contains(&text.len()) && !text.contains('\0'),
                "expected 1 to 65536 bytes without NUL"
            ),
            Self::Wait { ms } => ensure!(*ms <= 60000, "wait must be at most 60000 ms"),
            _ => (),
        }
        Ok(())
    }
    pub fn at(&self) -> Option<Point> {
        match self {
            Self::Move { at }
            | Self::Click { at, .. }
            | Self::Double { at, .. }
            | Self::Drag { at, .. } => Some(*at),
            Self::Stroke { points, .. } => points.first().copied(),
            Self::Scroll { at, .. } => *at,
            _ => None,
        }
    }
    pub fn summary(&self) -> String {
        match self {
            Self::Text { .. } => r#"{"type":"text","text":"[redacted]"}"#.into(),
            // Recording every point in a drawing can make future model
            // prompts much larger than the task that produced the drawing.
            Self::Stroke {
                points,
                duration_ms,
                button,
            } => serde_json::json!({
                "type":"stroke", "point_count":points.len(), "from":points.first(),
                "to":points.last(), "duration_ms":duration_ms, "button":button
            })
            .to_string(),
            _ => serde_json::to_string(self).expect("serializable action"),
        }
    }
    pub fn caption(&self) -> String {
        match self {
            Self::Move { .. } => "移动".into(),
            Self::Click {
                button: Button::Right,
                ..
            } => "右键单击".into(),
            Self::Click { .. } => "单击".into(),
            Self::Double { .. } => "双击".into(),
            Self::Drag { .. } => "拖动".into(),
            Self::Stroke { .. } => "绘制轨迹".into(),
            Self::Scroll { dy, dx, .. } => if *dy > 0 {
                "向下滚动"
            } else if *dy < 0 {
                "向上滚动"
            } else if *dx > 0 {
                "向右滚动"
            } else {
                "向左滚动"
            }
            .into(),
            Self::Text { text } => format!("输入 {} 个字符", text.chars().count()),
            Self::Press { .. } => "按下快捷键".into(),
            Self::Wait { ms } => format!("等待 {ms} ms"),
        }
    }
}

// Both validation and injection walk this allocation-free schedule. Split
// the time at vertices first so even a short leg lands exactly on its end.
// Absolute offsets avoid accumulating timer rounding and native input cost.
fn stroke_path(points: &[Point], duration_ms: u64) -> impl Iterator<Item = (Point, u64)> {
    let segments = points.len() as u64 - 1;
    points.windows(2).enumerate().flat_map(move |(i, pair)| {
        let (at, to) = (pair[0], pair[1]);
        let start = duration_ms * i as u64 / segments;
        let span = duration_ms * (i as u64 + 1) / segments - start;
        let distance = at[0].abs_diff(to[0]).max(at[1].abs_diff(to[1]));
        // About 125 Hz for long lines. Even while holding still, recheck
        // the screen at least every 100 ms so a detached output releases
        // the button promptly. Repeated pixels generate no motion events.
        let samples = u64::from(distance).max(span.div_ceil(100));
        let steps = (span / 8).min(samples).max(1);
        (1..=steps).map(move |step| {
            let point = std::array::from_fn(|axis| {
                let from = i64::from(at[axis]);
                (from + (i64::from(to[axis]) - from) * step as i64 / steps as i64) as i32
            });
            (point, start + span * step / steps)
        })
    })
}

// A fast stroke can jump over a narrow monitor gap between timed samples.
// Clip the line between pixel centers to each monitor's outside edges, then
// follow the union of the resulting intervals from the start to the end.
// Adjacent monitor edges meet exactly, including at negative desktop origins.
fn covered_segment(from: Point, to: Point, outputs: &[Display]) -> bool {
    let mut covered = 0.0_f64;
    loop {
        let previous = covered;
        'output: for display in outputs {
            let (mut enter, mut leave) = (0.0_f64, 1.0_f64);
            for axis in 0..2 {
                let delta = f64::from(to[axis]) - f64::from(from[axis]);
                let low = f64::from(display.origin[axis]) - f64::from(from[axis]) - 0.5;
                let high = low + f64::from(display.size()[axis]);
                if delta == 0.0 {
                    if low > 0.0 || high < 0.0 {
                        continue 'output;
                    }
                } else {
                    let (a, b) = (low / delta, high / delta);
                    enter = enter.max(a.min(b));
                    leave = leave.min(a.max(b));
                }
            }
            if enter <= covered {
                covered = covered.max(leave);
            }
        }
        if covered == 1.0 || covered == previous {
            return covered == 1.0;
        }
    }
}

#[derive(Debug)]
pub struct Takeover;
impl std::fmt::Display for Takeover {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("user input detected; control returned to the user")
    }
}
impl std::error::Error for Takeover {}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct State {
    at: Point,
    buttons: u8,
    key: bool,
}

pub struct Desktop {
    native: Native,
    expected: Cell<State>,
    selected: Option<Display>,
    screenshots: Cell<Option<capture::Worker>>,
}

impl Desktop {
    pub fn open() -> Result<Self> {
        let native = Native::open()?;
        let at = native.point()?;
        Ok(Self {
            native,
            selected: None,
            screenshots: Cell::new(None),
            expected: Cell::new(State {
                at,
                ..State::default()
            }),
        })
    }
    pub fn size(&self) -> Point {
        self.capture_display().size()
    }
    /// The image always describes one output, even when direct pointer
    /// operations are allowed to span the full physical desktop.
    pub fn capture_display(&self) -> &Display {
        self.selected
            .as_ref()
            .unwrap_or_else(|| self.native.primary())
    }
    // Bind the region to the same monitor identity used for live layout
    // checks. Only an explicit selection makes the incoming point local.
    pub(crate) fn resolve_region(&self, mut region: Region) -> Result<(Display, Region)> {
        let output = if let Some(selected) = &self.selected {
            region.at = selected.desktop_point(region.at)?;
            selected.clone()
        } else if self.native.primary().contains(region.at) {
            self.native.primary().clone()
        } else {
            displays()?
                .into_iter()
                .find(|d| d.contains(region.at))
                .context("region starts outside the desktop")?
        };
        output.check_region(region)?;
        Ok((output, region))
    }
    /// Scope capture and pointer coordinates to the same output. A point
    /// on its image is translated exactly once, at the native input boundary.
    pub fn select_display(&mut self, id: &str) -> Result<()> {
        let display = self
            .native
            .find_display(id)?
            .context("unknown display. Run list-displays to see current IDs")?;
        self.selected = Some(display);
        Ok(())
    }
    /// Pin model actions to the observed monitor, including an implicit
    /// scroll at the current pointer. An X11 primary may have a nonzero origin.
    pub(crate) fn select_primary(&mut self) {
        self.selected = Some(self.native.primary().clone());
    }
    // Rebase only between actions. Movement during an active operation still
    // hands control back to the user, including on a reused connection.
    pub(crate) fn refresh(&mut self) -> Result<()> {
        self.native.refresh()?;
        self.selected = None;
        self.expected.set(State {
            at: self.native.point()?,
            ..State::default()
        });
        Ok(())
    }
    pub fn pixels(&self) -> Result<Vec<u8>> {
        self.native.pixels(self.capture_display())
    }

    // A grab by a human takes precedence. Check while the model is waiting,
    // and again before each event so a stale response cannot move the mouse
    // back onto an old target after a takeover.
    fn check(&self) -> Result<()> {
        if self.native.state()? != self.expected.get() {
            return Err(Takeover.into());
        }
        Ok(())
    }
    pub async fn monitor(&self) -> Result<()> {
        loop {
            self.check()?;
            sleep(Duration::from_millis(12)).await
        }
    }
    fn move_to(&self, at: Point) -> Result<()> {
        let at = match &self.selected {
            Some(display) => display.desktop_point(at)?,
            None => at,
        };
        self.check()?;
        self.native.move_to(at)?;
        self.expected.set(State {
            at,
            ..self.expected.get()
        });
        Ok(())
    }
    fn down(&self, button: Button) -> Result<Hold<'_>> {
        self.check()?;
        self.native.button(button, true)?;
        self.expected.set(State {
            buttons: 1 << (button as u8),
            ..self.expected.get()
        });
        Ok(Hold {
            device: self,
            button,
            held: true,
        })
    }
    async fn stroke(
        &self,
        points: &[Point],
        duration_ms: u64,
        button: Button,
        outputs: &[Display],
    ) -> Result<()> {
        // The first point is reached before pressing. Keep the guard live
        // across each await, including a pause at a repeated vertex.
        let hold = self.down(button)?;
        let start = Instant::now();
        let mut previous = points[0];
        for (point, offset) in stroke_path(points, duration_ms) {
            let deadline = start + Duration::from_millis(offset);
            if deadline > Instant::now() {
                sleep_until(deadline).await;
            } else {
                // Never drain a backlog in a single poll. Disconnect,
                // cancellation and takeover must still get a turn.
                tokio::task::yield_now().await;
            }
            let output = if outputs.len() == 1 {
                &outputs[0]
            } else {
                outputs
                    .iter()
                    .find(|d| d.contains(point))
                    .context("stroke left the desktop")?
            };
            // A monitor can move or disappear while a long stroke is asleep.
            // Check its original identity and geometry before the next move.
            self.native.verify(output)?;
            if point == previous {
                self.check()?;
            } else {
                self.move_to(point)?;
                previous = point;
            }
        }
        hold.release()
    }
    pub async fn act(&self, a: &Action) -> Result<()> {
        let endpoints;
        let path: &[Point] = match a {
            Action::Drag { at, to, .. } => {
                endpoints = [*at, *to];
                &endpoints
            }
            Action::Stroke { points, .. } => points,
            _ => &[],
        };
        let desktop_outputs;
        let mut outputs = std::slice::from_ref(self.capture_display());
        if let Some(display) = &self.selected {
            a.validate(display.size())?;
            self.native.verify(display)?;
            if matches!(a, Action::Scroll { at: None, .. }) {
                ensure!(
                    display.contains(self.expected.get().at),
                    "move the pointer onto the selected display before scrolling"
                );
            }
        } else if !path.is_empty() {
            // The primary is rectangular. If all vertices are inside it,
            // preflight needs neither a fresh list nor a per-sample syscall.
            let primary = self.native.primary();
            if !path
                .iter()
                .take(MAX_STROKE_POINTS)
                .all(|&p| primary.contains(p))
            {
                desktop_outputs = displays()?;
                outputs = &desktop_outputs;
            }
            a.validate_with(|p| outputs.iter().any(|d| d.contains(p)))?;
            ensure!(
                outputs.len() == 1
                    || path
                        .windows(2)
                        .all(|p| covered_segment(p[0], p[1], outputs)),
                "drag or stroke crosses a display gap"
            );
            self.native.verify(
                outputs
                    .iter()
                    .find(|d| d.contains(path[0]))
                    .context("start point outside display")?,
            )?;
        } else {
            a.validate_with(|at| self.native.contains(at))?;
        }
        if let Some(p) = a.at() {
            self.move_to(p)?
        }
        match a {
            Action::Move { .. } => (),
            Action::Wait { ms: 0 } => (),
            Action::Wait { ms } => sleep(Duration::from_millis(*ms)).await,
            Action::Press { key } => {
                self.check()?;
                self.native.chord(key)?;
            }
            Action::Text { text } => {
                for ch in text.chars() {
                    self.check()?;
                    self.native.character(ch)?;
                    // A character includes its key releases and any temporary
                    // keymap restoration. Only then may IPC cancellation run.
                    tokio::task::yield_now().await;
                }
            }
            Action::Scroll { dx, dy, .. } => {
                for (horizontal, delta) in [(false, *dy), (true, *dx)] {
                    for _ in 0..delta.unsigned_abs() {
                        self.check()?;
                        self.native.wheel(horizontal, delta.signum())?;
                        tokio::task::yield_now().await;
                    }
                }
            }
            Action::Double { button, .. } | Action::Click { button, .. } => {
                self.down(*button)?.release()?;
                if matches!(a, Action::Double { .. }) {
                    sleep(Duration::from_millis(50)).await;
                    self.down(*button)?.release()?;
                }
            }
            Action::Drag { button, .. } => {
                self.stroke(path, DRAG_MS, *button, outputs).await?;
            }
            Action::Stroke {
                duration_ms,
                button,
                ..
            } => {
                self.stroke(path, *duration_ms, *button, outputs).await?;
            }
        }
        Ok(())
    }
}

// A cancelled future drops its held button before it gives up the desktop
// lease. Release never warps the pointer back to its pre-interruption point.
struct Hold<'a> {
    device: &'a Desktop,
    button: Button,
    held: bool,
}
impl Hold<'_> {
    fn release(mut self) -> Result<()> {
        self.try_release()
    }
    fn try_release(&mut self) -> Result<()> {
        self.device.native.button(self.button, false)?;
        self.held = false;
        self.device.expected.set(State {
            buttons: 0,
            ..self.device.expected.get()
        });
        Ok(())
    }
}
impl Drop for Hold<'_> {
    fn drop(&mut self) {
        if self.held {
            let _ = self.try_release();
        }
    }
}

/// Encode a tightly packed, top-down BGRA frame at quality 85 with 4:2:0
/// chroma sampling. The fourth channel is padding, independent of opacity.
pub fn jpeg(data: &[u8], [w, h]: Point) -> Result<Vec<u8>> {
    // Validate the public slice before passing it to the codec, which
    // asserts its stride and length invariants even in release builds.
    let width = usize::from(u16::try_from(w)?);
    let height = usize::from(u16::try_from(h)?);
    let pitch = width * 4;
    ensure!(
        width != 0 && height != 0 && pitch.checked_mul(height) == Some(data.len()),
        "unexpected desktop pixel format"
    );
    let image = turbojpeg::Image {
        pixels: data,
        width,
        pitch,
        height,
        format: turbojpeg::PixelFormat::BGRA,
    };
    // TurboJPEG owns its allocation and releases it through tj3Free. Copy
    // only the compressed bytes into the embedding application's allocator.
    Ok(turbojpeg::compress(image, 85, turbojpeg::Subsamp::Sub2x2)?.to_vec())
}

// Map the entire chord before pressing the first key. The reverse release
// loop also runs when injection of a later key fails.
fn chord<T: Copy>(
    s: &str,
    resolve: impl Fn(&str) -> Result<T>,
    send: impl Fn(T, bool) -> Result<()>,
) -> Result<()> {
    let keys = s
        .to_ascii_lowercase()
        .split('+')
        .map(|s| resolve(s.trim()))
        .collect::<Result<Vec<_>>>()?;
    let mut result = Ok(());
    let mut held = 0;
    for key in &keys {
        if let Err(e) = send(*key, true) {
            result = Err(e);
            break;
        }
        held += 1;
    }
    for key in keys[..held].iter().rev() {
        let released = send(*key, false);
        if result.is_ok() {
            result = released
        }
    }
    result
}

fn key_index(s: &str) -> Result<u16> {
    let i = s
        .strip_prefix('f')
        .context("unknown key")?
        .parse::<u16>()
        .context("unknown key")?;
    if !(1..=12).contains(&i) {
        bail!("expected F1 to F12")
    }
    Ok(i - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jpeg_validates_geometry_before_calling_the_codec() {
        for size in [[0, 1], [1, 0], [-1, 1], [i32::MAX, i32::MAX], [65536, 1]] {
            assert!(jpeg(&[], size).is_err());
        }
        assert!(jpeg(&[0; 3], [1, 1]).is_err());
        assert!(jpeg(&[0; 5], [1, 1]).is_err());
    }

    #[test]
    fn jpeg_preserves_odd_dimensions_and_bgra_orientation() -> Result<()> {
        // The first red row has a zero padding byte. Treating it as an
        // alpha channel, swapping red and blue or flipping rows all fail.
        let mut pixels = [0, 0, 255, 0].repeat(35 * 16);
        pixels.extend([255, 0, 0, 255].repeat(35 * 17));
        let bytes = jpeg(&pixels, [35, 33])?;
        let header = turbojpeg::read_header(&bytes)?;
        assert_eq!((header.width, header.height), (35, 33));
        assert_eq!(header.subsamp, turbojpeg::Subsamp::Sub2x2);
        let rgb = turbojpeg::decompress(&bytes, turbojpeg::PixelFormat::RGB)?;
        let top = &rgb.pixels[..3];
        let bottom = &rgb.pixels[32 * rgb.pitch..][..3];
        assert!(top[0] > 245 && top[1] < 10 && top[2] < 10);
        assert!(bottom[2] > 245 && bottom[1] < 10 && bottom[0] < 10);
        Ok(())
    }

    #[test]
    fn monitor_coordinates_are_signed_and_edges_exclusive() -> Result<()> {
        let left = Display {
            id: "left".into(),
            origin: [-1920, -80],
            width: 1920,
            height: 1080,
            primary: false,
        };
        assert_eq!(left.desktop_point([0, 0])?, [-1920, -80]);
        assert_eq!(left.desktop_point([1919, 1079])?, [-1, 999]);
        for p in [[-1920, -80], [-1, 999]] {
            assert!(left.contains(p));
            assert_eq!(left.desktop_point(left.local_point(p)?)?, p);
        }
        for p in [[0, 0], [-1921, 0], [-1, 1000], [i32::MAX, i32::MIN]] {
            assert!(!left.contains(p));
            assert!(left.local_point(p).is_err());
        }
        for p in [[-1, 0], [1920, 0], [0, 1080]] {
            assert!(left.desktop_point(p).is_err());
        }
        Ok(())
    }

    #[test]
    fn regions_require_positive_dimensions_within_one_signed_output() -> Result<()> {
        let display = Display {
            id: "left".into(),
            origin: [-1920, -80],
            width: 1920,
            height: 1080,
            primary: false,
        };
        display.check_region(display.bounds())?;
        display.check_region(Region {
            at: [-1, 999],
            size: [1, 1],
        })?;
        for (at, size) in [
            ([-1921, -80], [1, 1]),
            ([-1, 999], [2, 1]),
            ([-1, 999], [1, 2]),
            ([-10, 100], [1, 0]),
            ([-10, 100], [-1, 1]),
            ([-1, 999], [i32::MAX, i32::MAX]),
            ([i32::MIN, i32::MAX], [1, 1]),
        ] {
            assert!(display.check_region(Region { at, size }).is_err());
        }
        Ok(())
    }

    #[test]
    fn drag_is_preflighted_across_unequal_monitors() {
        let inside = |[x, y]: Point| {
            (0..2560).contains(&x) && (0..1600).contains(&y)
                || (2560..4480).contains(&x) && (0..1080).contains(&y)
        };
        let drag = |at, to| Action::Drag {
            at,
            to,
            button: Button::Left,
        };
        assert!(drag([2450, 700], [2710, 700]).validate_with(inside).is_ok());
        assert!(
            drag([2550, 1450], [3400, 1050])
                .validate_with(inside)
                .is_err()
        );
        assert!(
            drag([3500, 1050], [2450, 1500])
                .validate_with(inside)
                .is_err()
        );
        // An image-bound model never sees the neighbor's absolute coordinates.
        assert!(
            drag([2450, 700], [2710, 700])
                .validate([2560, 1600])
                .is_err()
        );
    }

    #[test]
    fn stroke_schedule_preserves_vertices_pauses_and_deadlines() {
        let points = [[-150, 200], [11, -37], [11, -37], [-61, 87], [-150, 200]];
        let path = stroke_path(&points, 401).collect::<Vec<_>>();
        assert!(path.windows(2).all(|p| p[0].1 < p[1].1));
        for (i, &point) in points.iter().enumerate().skip(1) {
            assert!(path.contains(&(point, i as u64 * 401 / 4)));
        }
        assert_eq!(
            path.iter().filter(|(_, t)| (101..=200).contains(t)).count(),
            1
        );
        assert_eq!(path.last(), Some(&(points[0], 401)));
        let extreme = [[i32::MIN, i32::MAX], [i32::MAX, i32::MIN]];
        assert_eq!(stroke_path(&extreme, 60_000).count(), 7_500);
        let pause = [[50, 200]; 2];
        assert_eq!(stroke_path(&pause, 60_000).count(), 600);
        assert_eq!(stroke_path(&pause, 60_000).next(), Some((pause[0], 100)));
        assert_eq!(
            stroke_path(&extreme, 60_000).last(),
            Some((extreme[1], 60_000))
        );
    }

    #[test]
    fn stroke_rejects_bad_tail_and_bounds_timing_and_storage() {
        let stroke = |points, duration_ms| Action::Stroke {
            points,
            duration_ms,
            button: Button::Left,
        };
        for bad in [
            stroke(vec![], 100),
            stroke(vec![[0, 0]], 100),
            stroke(vec![[0, 0]; MAX_STROKE_POINTS + 1], 60_000),
            stroke(vec![[0, 0]; 3], 7),
            stroke(vec![[0, 0]; 2], 60_001),
            stroke(vec![[0, 0], [320, 200], [640, 85]], 50),
        ] {
            assert!(bad.validate([640, 480]).is_err());
        }
        let full = stroke(vec![[20, 30]; MAX_STROKE_POINTS], 60_000);
        assert!(full.validate([640, 480]).is_ok());
        assert!(full.summary().len() < 160);
        assert!(
            stroke(vec![[1, 10], [2, 20], [91, 20]], 160)
                .validate_with(|[x, _]| !(30..60).contains(&x))
                .is_err()
        );
    }

    #[test]
    fn even_a_gap_narrower_than_the_sampling_interval_is_rejected() {
        let display = |x, y| Display {
            id: format!("{x},{y}"),
            origin: [x, y],
            width: 100,
            height: 100,
            primary: x == 0,
        };
        let layout = [display(100, 30), display(0, 0), display(-100, 10)];
        for (start, end) in [([-90, 35], [184, 77]), ([180, 70], [-1, 21])] {
            assert!(covered_segment(start, end, &layout));
            assert!(covered_segment(end, start, &layout));
        }
        assert!(!covered_segment([83, 5], [170, 35], &layout));
        let gap = [display(-100, 0), display(1, 0)];
        assert!(!covered_segment([-99, 15], [95, 15], &gap));
        assert!(!covered_segment([95, 15], [-99, 15], &gap));
    }

    #[test]
    fn rejects_invalid_actions_and_redacts_text() {
        for a in [
            Action::Move { at: [-1, 0] },
            Action::Move { at: [640, 10] },
            Action::Wait { ms: 60001 },
            Action::Scroll {
                dx: 0,
                dy: 0,
                at: None,
            },
        ] {
            assert!(a.validate([640, 480]).is_err())
        }
        let a = Action::Text {
            text: "secret".into(),
        };
        assert!(!a.caption().contains("secret") && !a.summary().contains("secret"));
        assert!(
            serde_json::from_str::<Action>(r#"{"type":"click","at":[0,1],"ref":"e1"}"#).is_err()
        )
    }
    #[test]
    fn failed_chord_releases_in_reverse() {
        let sent = std::cell::RefCell::new(Vec::new());
        assert!(
            chord(
                "a+b+c",
                |k| Ok(k.as_bytes()[0]),
                |k, d| {
                    ensure!(k != b'c', "rejected");
                    sent.borrow_mut().push((k, d));
                    Ok(())
                }
            )
            .is_err()
        );
        assert_eq!(
            sent.into_inner(),
            [(b'a', true), (b'b', true), (b'b', false), (b'a', false)]
        );
    }
}
