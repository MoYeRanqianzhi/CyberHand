//! Common physical input boundary. Mouse and key events are only issued here,
//! never by an accessibility target or an untrusted transport command.
#[cfg(target_os = "macos")]
mod backdrop;
mod capture;
mod pointer;
pub(crate) use pointer::Anchor;
pub use pointer::{PointerChange, PointerNotice};
#[cfg(target_os = "macos")]
pub(crate) mod macos;
#[cfg(target_os = "macos")]
pub use backdrop::{BackdropFrame, BackdropUpdate, WindowBackdrop};
mod stop;
#[cfg(windows)]
#[doc(hidden)]
pub use capture::capture_helper;
#[cfg(target_os = "macos")]
use macos::KeyboardTarget;
#[cfg(target_os = "macos")]
pub(crate) use macos::Native;
#[cfg(target_os = "macos")]
pub use macos::{ScreenCapture, displays, pointer, run_with_appkit, virtual_key as macos_key_code};
pub(crate) use stop::StopSource;
pub use stop::{Cancellation, StopToken};
#[cfg(windows)]
pub(crate) mod windows;
#[cfg(windows)]
use windows::KeyboardTarget;
#[cfg(windows)]
pub(crate) use windows::Native;
#[cfg(windows)]
pub use windows::{ScreenCapture, displays, pointer};
#[cfg(target_os = "linux")]
pub(crate) mod linux;
#[cfg(target_os = "linux")]
pub(crate) mod wayland;
#[cfg(target_os = "linux")]
pub(crate) mod x11;
use anyhow::{Context, Result, bail, ensure};
#[cfg(target_os = "linux")]
use linux::KeyboardTarget;
#[cfg(target_os = "linux")]
pub(crate) use linux::Native;
#[cfg(target_os = "linux")]
pub use linux::{ScreenCapture, displays, pointer};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    time::Duration,
};
use tokio::time::{Instant, sleep, sleep_until};
#[cfg(target_os = "linux")]
pub use wayland::{WaylandAccess, WaylandStatus, active as is_wayland};
#[cfg(target_os = "linux")]
pub use x11::x11_key_symbols;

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

// Unpressed travel has no required intermediate vertices. A short ease
// in and out makes both ends legible while bounding a desktop crossing
// to 24 timer wakes. Very small corrections need no additional delay.
const GLIDE_STEP_MS: u64 = 8;

fn glide_duration(from: Point, to: Point) -> u64 {
    let pixels = from[0].abs_diff(to[0]).max(from[1].abs_diff(to[1]));
    if pixels < 4 {
        return 0;
    }
    let steps = (f64::from(pixels).sqrt() * 0.6).round() as u64;
    steps.clamp(4, 24) * GLIDE_STEP_MS
}

fn glide_point(from: Point, to: Point, elapsed: u64, duration: u64) -> Point {
    if elapsed >= duration {
        return to;
    }
    let t = elapsed as f64 / duration as f64;
    let progress = t * t * (3. - 2. * t);
    std::array::from_fn(|i| {
        let start = f64::from(from[i]);
        (start + (f64::from(to[i]) - start) * progress).round() as i32
    })
}

/// One output in physical desktop coordinates. The origin can be negative.
/// IDs belong to the current desktop and may change after a reconnect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

/// A keyboard modifier owned by one pointer gesture. Left-side keys keep the
/// right-side counterparts observable as independent user input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Modifier {
    Ctrl,
    Shift,
    Alt,
    Super,
}

impl Modifier {
    fn name(self) -> &'static str {
        match self {
            Self::Ctrl => "ctrl",
            Self::Shift => "shift",
            Self::Alt => "alt",
            Self::Super => "super",
        }
    }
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
    /// Hold a key or chord for 1–60000 ms. The keys are released in reverse
    /// order on completion, user takeover, failure or cancellation.
    Hold {
        key: String,
        duration_ms: u64,
    },
    /// Apply one or more distinct modifiers to a click, double-click, drag,
    /// stroke or scroll. Scope ends with this gesture, even if interrupted.
    Modified {
        modifiers: Vec<Modifier>,
        action: Box<Action>,
    },
    /// Type into the focused application. Wayland portal input accepts
    /// printable ASCII, tabs and line breaks. Native virtual keyboards
    /// can additionally supply their own Unicode keymaps.
    Text {
        text: String,
    },
    Wait {
        ms: u64,
    },
}

impl Action {
    // Permit one layer around a physical gesture only. Do not let an
    // untrusted request wrap a text action and bypass its history redaction.
    pub(crate) fn gesture(&self) -> Result<(&Self, &[Modifier])> {
        if let Self::Modified { modifiers, action } = self {
            ensure!(
                matches!(
                    action.as_ref(),
                    Self::Click { .. }
                        | Self::Double { .. }
                        | Self::Drag { .. }
                        | Self::Stroke { .. }
                        | Self::Scroll { .. }
                ),
                "modifiers require click, double, drag, stroke or scroll"
            );
            ensure!(
                (1..=4).contains(&modifiers.len())
                    && modifiers
                        .iter()
                        .enumerate()
                        .all(|(i, m)| !modifiers[..i].contains(m)),
                "expected one to four distinct modifiers"
            );
            Ok((action, modifiers))
        } else {
            Ok((self, &[]))
        }
    }

    /// Validate an action against a single image, before any origin offset.
    pub fn validate(&self, size: Point) -> Result<()> {
        self.validate_with(|[x, y]| (0..size[0]).contains(&x) && (0..size[1]).contains(&y))
    }
    fn validate_with(&self, inside: impl Fn(Point) -> bool) -> Result<()> {
        let (action, _) = self.gesture()?;
        if let Some(p) = action.at() {
            ensure!(inside(p), "point outside display")
        }
        match action {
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
            Self::Press { key } | Self::Hold { key, .. } => {
                ensure!((1..=100).contains(&key.len()), "invalid key chord");
                if let Self::Hold { duration_ms, .. } = action {
                    ensure!(
                        (1..=60_000).contains(duration_ms),
                        "hold requires 1 to 60000 ms"
                    );
                }
            }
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
            Self::Modified { .. } => self.gesture().ok()?.0.at(),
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
            Self::Modified { modifiers, .. } => {
                let Ok((action, _)) = self.gesture() else {
                    return r#"{"type":"modified","invalid":true}"#.into();
                };
                let summary: serde_json::Value =
                    serde_json::from_str(&action.summary()).expect("serializable gesture summary");
                serde_json::json!({"type":"modified","modifiers":modifiers,"action":summary})
                    .to_string()
            }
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
        self.caption_in(crate::cursor::Language::Chinese)
    }

    /// Localize the visible gesture independently of its JSON receipt.
    /// Typed text remains private in either language.
    pub fn caption_in(&self, language: crate::cursor::Language) -> String {
        match self {
            Self::Modified { modifiers, .. } => {
                let Ok((action, _)) = self.gesture() else {
                    return language.text("组合操作", "Modified action").into();
                };
                let keys = modifiers
                    .iter()
                    .map(|m| m.name())
                    .collect::<Vec<_>>()
                    .join("+");
                format!("{} + {}", keys, action.caption_in(language))
            }
            Self::Move { .. } => language.text("移动", "Moving").into(),
            Self::Click {
                button: Button::Right,
                ..
            } => language.text("右键单击", "Right-clicking").into(),
            Self::Click { .. } => language.text("单击", "Clicking").into(),
            Self::Double { .. } => language.text("双击", "Double-clicking").into(),
            Self::Drag { .. } => language.text("拖动", "Dragging").into(),
            Self::Stroke { .. } => language.text("绘制轨迹", "Drawing").into(),
            Self::Scroll { dy, dx, .. } => if *dy > 0 {
                language.text("向下滚动", "Scrolling down")
            } else if *dy < 0 {
                language.text("向上滚动", "Scrolling up")
            } else if *dx > 0 {
                language.text("向右滚动", "Scrolling right")
            } else {
                language.text("向左滚动", "Scrolling left")
            }
            .into(),
            Self::Text { text } => {
                let n = text.chars().count();
                match language {
                    crate::cursor::Language::Chinese => format!("输入 {n} 个字符"),
                    crate::cursor::Language::English if n == 1 => "Typing 1 character".into(),
                    crate::cursor::Language::English => format!("Typing {n} characters"),
                }
            }
            Self::Press { .. } => language.text("按下快捷键", "Pressing shortcut").into(),
            Self::Hold { duration_ms, .. } => format!(
                "{} {duration_ms} ms",
                language.text("按住按键", "Holding key")
            ),
            Self::Wait { ms } => format!("{} {ms} ms", language.text("等待", "Waiting")),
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
        f.write_str("The user stopped desktop control. The last action may have partially executed. Do not resume without user permission.")
    }
}
impl std::error::Error for Takeover {}

/// A physical input failure that can be reported without exposing key
/// identities, window titles or native diagnostics. Unlike [Takeover],
/// these errors do not mean the user requested a stop. A gesture may
/// already be partially delivered, even if no whole action completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum InputError {
    KeyboardBusy,
    MouseButtonBusy,
    HeldInputReleased,
    FocusUnavailable,
    FocusChanged,
    PointerBusy,
    PointerMoved,
    PointerUnreachable,
    InputRejected,
}

impl std::fmt::Display for InputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::KeyboardBusy => "desktop input is busy because a keyboard key is held",
            Self::MouseButtonBusy => "desktop input is busy because a mouse button is held",
            Self::HeldInputReleased => "held input was released externally",
            Self::FocusUnavailable => "cannot determine the keyboard focus",
            Self::FocusChanged => "keyboard focus or layout changed",
            Self::PointerBusy => "the system pointer is in use",
            Self::PointerMoved => "the pointer moved away from the implicit scroll target",
            Self::PointerUnreachable => "cannot reach pointer target",
            Self::InputRejected => "the system rejected input or accepted a partial batch",
        })
    }
}
impl std::error::Error for InputError {}

// A cancelled future cannot return a release error through its normal
// result. Retain the first failure per resource until the stop receipt is
// assembled, without allocating anything for successful releases.
#[derive(Default)]
struct ReleaseErrors {
    key: RefCell<Option<String>>,
    button: RefCell<Option<String>>,
    #[cfg(target_os = "linux")]
    layout: RefCell<Option<String>>,
}

impl ReleaseErrors {
    fn note(slot: &RefCell<Option<String>>, error: &anyhow::Error) {
        slot.borrow_mut()
            .get_or_insert_with(|| format!("{error:#}"));
    }

    // Text injection also borrows native resources outside the gesture
    // bitmap. A failed restoration must survive until the stop receipt.
    fn pending(&self) -> bool {
        #[cfg(target_os = "linux")]
        if self.layout.borrow().is_some() {
            return true;
        }
        self.key.borrow().is_some() || self.button.borrow().is_some()
    }

    fn report(&self, info: &mut serde_json::Value) {
        for (name, error) in [
            ("release_key", self.key.take()),
            ("release_button", self.button.take()),
            #[cfg(target_os = "linux")]
            ("restore_layout", self.layout.take()),
        ] {
            if let Some(error) = error {
                info["cleanup_errors"][name] = error.into();
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct State {
    at: Point,
    buttons: u8,
    // X11 keycodes and Win32 virtual keys each fit in one byte. Comparing
    // the complete bitmap detects both an unexpected additional key and a
    // missing synthetic key, even while we intentionally hold modifiers.
    keys: [u8; 32],
}

impl State {
    fn matches(&self, expected: &Self) -> bool {
        self.buttons == expected.buttons && self.keys == expected.keys
    }

    fn has_key(&self, key: u8) -> bool {
        self.keys[usize::from(key / 8)] & (1 << (key % 8)) != 0
    }

    // A missing owned key or button invalidates the gesture. Additional
    // inputs are temporary contention and pointer position is never a stop.
    fn owns(&self, held: &Self) -> bool {
        self.buttons & held.buttons == held.buttons
            && self.keys.iter().zip(held.keys).all(|(a, b)| a & b == b)
    }

    // Report the conflicting device, never the key map. An intentionally
    // held drag button is not the blocker when another key appears.
    fn conflict(&self, expected: &Self) -> InputError {
        debug_assert!(!self.matches(expected));
        if !self.owns(expected) {
            InputError::HeldInputReleased
        } else if self.buttons != expected.buttons {
            InputError::MouseButtonBusy
        } else {
            InputError::KeyboardBusy
        }
    }

    fn set_key(&mut self, key: u8, down: bool) {
        let byte = &mut self.keys[usize::from(key / 8)];
        let mask = 1 << (key % 8);
        if down {
            *byte |= mask;
        } else {
            *byte &= !mask;
        }
    }
}

/// A monitor binding that can move to a capture thread. A Wayland
/// permission belongs to this binding and expires with its last owner.
/// The binding is intentionally not serializable.
#[derive(Clone)]
pub struct CaptureSource {
    display: Display,
    #[cfg(target_os = "linux")]
    grant: Option<wayland::Grant>,
}

impl CaptureSource {
    /// Open an independent reader for this monitor on the calling thread.
    pub fn open(&self) -> Result<ScreenCapture> {
        self.region(self.display.bounds())
    }

    fn region(&self, region: Region) -> Result<ScreenCapture> {
        #[cfg(target_os = "linux")]
        {
            ScreenCapture::bound(&self.display, region, self.grant.clone())
        }
        #[cfg(any(windows, target_os = "macos"))]
        {
            ScreenCapture::for_region(&self.display, region)
        }
    }
}

pub struct Desktop {
    native: Native,
    expected: Cell<State>,
    pointer: pointer::PointerState,
    selected: Option<Display>,
    smooth_pointer: bool,
    screenshots: Cell<Option<capture::Worker>>,
    #[cfg(windows)]
    pub(crate) isolate_capture: bool,
}

impl Desktop {
    pub fn open() -> Result<Self> {
        let native = Native::open()?;
        let at = native.point()?;
        Ok(Self {
            native,
            pointer: pointer::PointerState::default(),
            selected: None,
            smooth_pointer: false,
            screenshots: Cell::new(None),
            #[cfg(windows)]
            isolate_capture: false,
            expected: Cell::new(State {
                at,
                ..State::default()
            }),
        })
    }
    pub fn size(&self) -> Point {
        self.capture_display().size()
    }

    /// Ease physical pointer travel before pressing a button or modifier.
    /// The default is immediate. Explicit strokes keep their own timing.
    pub fn set_smooth_pointer(&mut self, enabled: bool) {
        self.smooth_pointer = enabled;
    }

    pub(crate) fn smooth_pointer(&self) -> bool {
        self.smooth_pointer
    }

    /// Request input before opening a capture stream for a control loop.
    /// Wayland portals can then grant both operations in a single dialog.
    /// A read-only observer should skip this step. Individual actions
    /// already request the permissions they need after validation.
    pub async fn authorize_input(&self) -> Result<()> {
        self.native.interrupt.check()?;
        #[cfg(target_os = "macos")]
        self.native.authorize()?;
        #[cfg(target_os = "linux")]
        if let Some(n) = self.wayland() {
            // Upgrading a read-only grant changes the monitor binding.
            // Never use a warm reader bound to the old portal session.
            if n.grant().is_some_and(|s| !s.control) {
                self.screenshots.take();
            }
            n.authorize(true).await?;
            self.native.interrupt.check()?;
        }
        Ok(())
    }
    pub(crate) fn local_coordinates(&self) -> bool {
        self.selected.is_some()
    }
    /// The image always describes one output, even when direct pointer
    /// operations are allowed to span the full physical desktop.
    pub fn capture_display(&self) -> &Display {
        self.selected
            .as_ref()
            .unwrap_or_else(|| self.native.primary())
    }
    /// Authorize screen capture once and pass the binding to a video
    /// worker. Cancelling this future dismisses a pending portal request.
    pub async fn capture_source(&self) -> Result<CaptureSource> {
        self.source(self.capture_display()).await
    }
    async fn source(&self, display: &Display) -> Result<CaptureSource> {
        #[cfg(target_os = "linux")]
        if let Native::Wayland(n) = &self.native {
            n.authorize(false).await?;
        }
        self.bound_source(display)
    }
    fn bound_source(&self, display: &Display) -> Result<CaptureSource> {
        Ok(CaptureSource {
            display: display.clone(),
            #[cfg(target_os = "linux")]
            grant: match &self.native {
                Native::X11(_) => None,
                Native::Wayland(n) => Some(n.reader()?),
            },
        })
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn wayland(&self) -> Option<&wayland::Native> {
        match &self.native {
            Native::Wayland(n) => Some(n),
            Native::X11(_) => None,
        }
    }

    // Never put portal grants, active video readers or virtual input
    // devices in the service's process-wide idle slot.
    pub(crate) fn reusable(self: Box<Self>) -> Option<Box<Self>> {
        #[cfg(target_os = "linux")]
        if self.wayland().is_some() {
            return None;
        }
        Some(self)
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
    // Reuse only the physical connection, never a previous gesture's state.
    pub(crate) fn refresh(&mut self) -> Result<()> {
        let at = self.native.refresh()?;
        self.pointer = pointer::PointerState::default();
        self.native.interrupt = StopSource::default();
        self.native.releases = ReleaseErrors::default();
        self.selected = None;
        self.expected.set(State {
            at,
            ..State::default()
        });
        Ok(())
    }
    /// Read the selected display as an independently owned BGRA frame.
    pub fn pixels(&self) -> Result<Vec<u8>> {
        let display = self.capture_display();
        let pixels = self.owned_frame(display)?;
        // A logical RandR monitor can keep its name and geometry while
        // changing physical outputs. Check the original binding too.
        #[cfg(target_os = "linux")]
        self.native.verify(display)?;
        Ok(pixels)
    }

    // Do not borrow a user's held modifiers, type into their chord or drag
    // their pressed button. Poll only during actual contention. The stop
    // listener remains live while an action waits for a clean boundary.
    async fn ready(&self) -> Result<Point> {
        let state = self.native.state()?;
        if state.matches(&self.expected.get()) {
            return Ok(state.at);
        }
        self.wait_for_input(state, self.native.keyboard_target()?)
            .await
    }

    async fn wait_for_input(&self, mut state: State, focus: KeyboardTarget) -> Result<Point> {
        let expected = self.expected.get();
        // A foreground switch or a monitor change during contention can
        // invalidate the original destination. Bound the wait so a stuck
        // key cannot keep our own button or modifiers down indefinitely.
        let limit = Instant::now() + Duration::from_secs(2);
        while !state.matches(&expected) {
            ensure!(state.owns(&expected), InputError::HeldInputReleased);
            ensure!(Instant::now() < limit, state.conflict(&expected));
            sleep(Duration::from_millis(12)).await;
            state = self.native.state()?;
        }
        ensure!(
            self.native.keyboard_target()? == focus,
            InputError::FocusChanged
        );
        self.native.verify(self.capture_display())?;
        Ok(state.at)
    }

    /// Race this task-scoped listener against the action or model loop.
    /// Dropping it unregisters keyboard events, including on cancellation.
    pub async fn monitor(&self, stop: &crate::config::Stop) -> Result<()> {
        self.native.interrupt.arm();
        self.native.monitor(stop).await
    }

    pub(crate) fn stop_token(&self) -> StopToken {
        self.native.interrupt.token()
    }

    /// The physical backend checks this token immediately before injection.
    /// A connection can already have received the first tap between actions.
    pub(crate) fn share_stop(&mut self, token: StopToken) {
        self.native.interrupt = StopSource::shared(token);
    }

    pub(crate) fn report_releases(&self, info: &mut serde_json::Value) {
        self.native.releases.report(info);
    }

    /// After a failed gesture the caller can only reuse this device if
    /// the release guards unwound completely. A remaining owned modifier
    /// would otherwise look intentional to the next input check.
    pub fn input_released(&self) -> bool {
        self.expected.get().matches(&State::default()) && !self.native.releases.pending()
    }

    // Move only after checking the input state. A stroke can use the
    // snapshot taken together with its output and source checks.
    fn move_ready(&self, at: Point) -> Result<()> {
        let at = match &self.selected {
            Some(display) => display.desktop_point(at)?,
            None => at,
        };
        self.move_screen(at)
    }

    fn move_screen(&self, at: Point) -> Result<()> {
        self.move_absolute(at)?;
        self.expected.set(State {
            at,
            ..self.expected.get()
        });
        Ok(())
    }

    // Both endpoints here are physical desktop pixels. A scoped action
    // may start with the real pointer outside its monitor. Never turn
    // that into a stream of hover events on an unobserved display, or
    // interpolate from a compositor's unknown pointer sentinel.
    async fn approach(&self, from: Point, target: Point) -> Result<()> {
        let to = match &self.selected {
            Some(display) => display.desktop_point(target)?,
            None => target,
        };
        let duration = glide_duration(from, to);
        if duration == 0 {
            return self.move_screen(to);
        }
        #[cfg(target_os = "linux")]
        if self.selected.is_none() && self.wayland().is_some_and(|n| !n.single_output()) {
            return self.move_screen(to);
        }
        let primary = self.capture_display();
        let desktop_outputs;
        let outputs = if primary.contains(from) && primary.contains(to) {
            std::slice::from_ref(primary)
        } else {
            if self.selected.is_some() {
                return self.move_screen(to);
            }
            #[cfg(target_os = "linux")]
            if self.wayland().is_some() {
                return self.move_screen(to);
            }
            desktop_outputs = displays()?;
            if !covered_segment(from, to, &desktop_outputs) {
                return self.move_screen(to);
            }
            &desktop_outputs
        };
        let start = Instant::now();
        let mut previous = from;
        let mut next = GLIDE_STEP_MS;
        loop {
            sleep_until(start + Duration::from_millis(next)).await;
            self.native.interrupt.check()?;
            // A stalled backend skips expired samples instead of issuing
            // a burst. The last sample is always the exact requested pixel.
            let elapsed = next.max(start.elapsed().as_millis() as u64);
            let point = glide_point(from, to, elapsed, duration);
            if point != previous {
                let output = outputs
                    .iter()
                    .find(|d| d.contains(point))
                    .context("pointer path left the desktop")?;
                let state = self.native.stroke_state(output, None)?;
                let actual = if !state.matches(&self.expected.get()) {
                    let current = self
                        .wait_for_input(state, self.native.keyboard_target()?)
                        .await?;
                    self.native.verify(output)?;
                    current
                } else {
                    state.at
                };
                self.check_path(previous, actual)?;
                self.move_screen(point)?;
                previous = point;
            }
            if point == to {
                return Ok(());
            }
            next = (elapsed / GLIDE_STEP_MS + 1) * GLIDE_STEP_MS;
        }
    }
    fn move_absolute(&self, at: Point) -> Result<()> {
        self.native.move_to(
            at,
            #[cfg(target_os = "linux")]
            self.selected.as_ref(),
        )
    }
    // A user can move between a targeted move and the next button press,
    // especially between the halves of a double click. Verify the target
    // without forcing the pointer back over a concurrent movement.
    async fn target(&self) -> Result<()> {
        self.verify_landing(self.ready().await?).await
    }
    fn down(&self, button: Button) -> Result<Hold<'_>> {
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
        self.target().await?;
        #[cfg(any(windows, target_os = "macos"))]
        let (source, hold) = (self.native.pointer_window()?, self.down(button)?);
        #[cfg(target_os = "linux")]
        let (source, hold) = match &self.native {
            Native::X11(native) => (native.pointer_window()?, self.down(button)?),
            Native::Wayland(native) => {
                // A foreign toplevel reports keyboard focus, not the window
                // under the pointer. A press can activate a different window.
                // Pin that focus only after the seat acknowledges the press.
                let hold = self.down(button)?;
                (native.keyboard_target()?.0, hold)
            }
        };
        let start = Instant::now();
        let mut next_window_check = 100;
        let mut previous = points[0];
        #[cfg(target_os = "linux")]
        let mut next_motion = start;
        for (point, offset) in stroke_path(points, duration_ms) {
            let deadline = start + Duration::from_millis(offset);
            // After a stalled X server or a held user key, overdue moves
            // can all arrive in the same millisecond. X11 clients such as
            // Tk merge queued motion and lose corners. Catch up between
            // the original deadlines without sending a burst of moves.
            #[cfg(target_os = "linux")]
            let deadline = deadline.max(next_motion);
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
            // Dragging across windows is intentional. Check the original
            // source periodically, and check the current output and held
            // inputs at every sample, including a pause on the same pixel.
            let window = (offset >= next_window_check).then_some(source);
            if window.is_some() {
                next_window_check = offset + 100;
            }
            let mut state = self.native.stroke_state(output, window)?;
            if !state.matches(&self.expected.get()) {
                self.wait_for_input(state, self.native.keyboard_target()?)
                    .await?;
                // A long wait may outlive the source or a secondary output.
                // Revalidate both before moving again, and don't restart the
                // bounded wait if the user immediately takes control again.
                state = self.native.stroke_state(output, Some(source))?;
                let expected = self.expected.get();
                ensure!(state.matches(&expected), state.conflict(&expected));
            }
            // A divergent sample during a drag invalidates the rest of
            // the path. The hold guard releases the button on this exit.
            self.check_path(self.expected.get().at, state.at)?;
            if point != previous {
                self.move_ready(point)?;
                previous = point;
                #[cfg(target_os = "linux")]
                {
                    // Start at the acknowledged move, including any wait
                    // for input. Half the minimum segment time leaves room
                    // to regain the original schedule after a short stall.
                    next_motion = Instant::now() + Duration::from_millis(2);
                }
            }
        }
        hold.release()?;
        self.verify_landing(self.native.point()?).await
    }
    /// Validate a chord or the backend's text repertoire without
    /// sending input. Batch callers can reject a malformed final gesture
    /// before delivering any earlier ones. Execution resolves it again.
    pub fn validate_keys(&self, action: &Action) -> Result<()> {
        let (action, modifiers) = action.gesture()?;
        self.gesture_keys(action, modifiers)?;
        Ok(())
    }

    fn gesture_keys(&self, a: &Action, modifiers: &[Modifier]) -> Result<Vec<u8>> {
        #[cfg(target_os = "linux")]
        if let Action::Text { text } = a
            && let Some(n) = self.wayland()
        {
            n.validate_text(text)?;
        }
        match a {
            Action::Press { key } | Action::Hold { key, .. } => self
                .native
                .resolve_keys(key.to_ascii_lowercase().split('+').map(str::trim)),
            _ if modifiers.is_empty() => Ok(Vec::new()),
            _ => self.native.resolve_keys(modifiers.iter().map(|m| m.name())),
        }
    }

    pub async fn act(&self, a: &Action) -> Result<()> {
        self.native.interrupt.check()?;
        let (a, modifiers) = a.gesture()?;
        let endpoints;
        let (path, duration): (&[Point], u64) = match a {
            Action::Drag { at, to, .. } => {
                endpoints = [*at, *to];
                (&endpoints, DRAG_MS)
            }
            Action::Stroke {
                points,
                duration_ms,
                ..
            } => (points, *duration_ms),
            _ => (&[], 0),
        };
        let desktop_outputs;
        let mut outputs = std::slice::from_ref(self.capture_display());
        if let Some(display) = &self.selected {
            a.validate(display.size())?;
            self.native.verify(display)?;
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
        // Reject an unavailable key before a compositor dialog can
        // change focus or a physical gesture can start.
        let keys = self.gesture_keys(a, modifiers)?;
        #[cfg(target_os = "linux")]
        let added_device = if let Some(n) = self.wayland()
            && !matches!(a, Action::Wait { .. })
        {
            if let Some(at) = a.at() {
                let targets = if path.is_empty() {
                    std::slice::from_ref(&at)
                } else {
                    path
                };
                n.validate_path(targets, duration, self.selected.as_ref())?;
            }
            self.authorize_input().await?;
            let added = n
                .prepare(
                    a.at().is_some() || matches!(a, Action::Scroll { .. }),
                    !keys.is_empty() || matches!(a, Action::Text { .. }),
                )
                .await?;
            if matches!(a, Action::Scroll { at: None, .. }) {
                n.prepare_scroll(self.selected.as_ref())?;
            }
            added
        } else {
            false
        };
        // Keyboard-only gestures can also be aimed at a window that the
        // user left while the model was reasoning. Keep waits passive.
        let scroll_start = if matches!(a, Action::Scroll { at: None, .. }) {
            // Keep the physical start even on a fresh task. The pointer
            // can move after preflight but before a later wheel tick.
            Some(self.before_input(a).await?)
        } else {
            if a.at().is_none()
                && !matches!(a, Action::Wait { .. })
                && self.pointer_anchor().is_some()
            {
                self.before_input(a).await?;
            }
            None
        };
        if let Action::Text { text } = a {
            // The backend can read the device state and text destination
            // together. Only contention needs the shared async wait.
            self.native
                .type_text(text, self.expected.get(), async |state, target| {
                    self.wait_for_input(state, target).await.map(|_| ())
                })
                .await?;
            self.observe_boundary(false);
            return Ok(());
        }
        if let Some(p) = a.at() {
            let from = self.before_input(a).await?;
            if self.smooth_pointer {
                self.approach(from, p).await?;
            } else {
                self.move_ready(p)?;
            }
        }
        if !keys.is_empty() {
            self.ready().await?;
        }
        let target = matches!(a, Action::Hold { .. })
            .then(|| self.native.keyboard_target())
            .transpose()?;
        // A passive listener can join while a chord is being held across
        // awaits. Publish ownership before pressing and drop it *after*
        // releasing, including on cancellation. A tap never spans an await.
        // Quartz seeds its listener from hardware state and tags every
        // synthetic event, so no additional ownership marker is needed.
        #[cfg(not(target_os = "macos"))]
        let _ownership = (!keys.is_empty() && !matches!(a, Action::Press { .. }))
            .then(|| self.native.publish_hold(&keys))
            .transpose()?;
        // The button guard inside stroke drops first. A cancelling client
        // must never leave Ctrl held or release it before the drag finishes.
        let mut held = HeldKeys::press(keys, |key, down| {
            self.native.key(key, down)?;
            let mut state = self.expected.get();
            state.set_key(key, down);
            self.expected.set(state);
            Ok(())
        })?;
        // A checked native press can itself read a stop event. The guard
        // must already own the successful press before we can return it.
        self.native.interrupt.check()?;
        match a {
            Action::Modified { .. } | Action::Text { .. } => unreachable!("handled above"),
            Action::Move { .. } => self.verify_landing(self.native.point()?).await?,
            Action::Wait { ms: 0 } => (),
            Action::Wait { ms } => sleep(Duration::from_millis(*ms)).await,
            Action::Press { .. } => (),
            Action::Hold { duration_ms, .. } => {
                let end = Instant::now() + Duration::from_millis(*duration_ms);
                loop {
                    sleep_until(end.min(Instant::now() + Duration::from_millis(50))).await;
                    ensure!(
                        self.native.state()?.owns(&self.expected.get()),
                        InputError::HeldInputReleased
                    );
                    ensure!(
                        Some(self.native.keyboard_target()?) == target,
                        InputError::FocusChanged
                    );
                    if Instant::now() >= end {
                        break;
                    }
                }
            }
            Action::Scroll { dx, dy, .. } => {
                for (horizontal, delta) in [(false, *dy), (true, *dx)] {
                    for _ in 0..delta.unsigned_abs() {
                        if let Some(start) = scroll_start {
                            let current = self.ready().await?;
                            self.check_path(start, current)?;
                            ensure!(
                                self.selected.as_ref().is_none_or(|d| d.contains(current)),
                                "move the pointer onto the selected display before scrolling"
                            );
                        } else {
                            self.target().await?;
                        }
                        self.native.wheel(
                            horizontal,
                            delta.signum(),
                            #[cfg(target_os = "linux")]
                            self.selected.as_ref().filter(|_| scroll_start.is_some()),
                        )?;
                        tokio::task::yield_now().await;
                    }
                }
            }
            Action::Double { button, .. } | Action::Click { button, .. } => {
                self.target().await?;
                self.down(*button)?.release()?;
                if matches!(a, Action::Double { .. }) {
                    sleep(Duration::from_millis(50)).await;
                    self.target().await?;
                    // Quartz does not infer consecutive taps from time alone.
                    // Mark just the second press and its matching release.
                    #[cfg(target_os = "macos")]
                    self.native.second_click();
                    self.down(*button)?.release()?;
                }
            }
            Action::Drag { button, .. } | Action::Stroke { button, .. } => {
                self.stroke(path, duration, *button, outputs).await?;
            }
        }
        held.release()?;
        if a.at().is_some() {
            self.remember_landing(self.expected.get().at);
        } else {
            self.observe_boundary(false);
        }
        #[cfg(target_os = "linux")]
        if added_device && matches!(a, Action::Scroll { .. }) {
            // A toolkit can defer wheel dispatch until its next frame.
            // Removing the last pointer in the same batch invalidates
            // that device while GTK is still dispatching the event.
            sleep(Duration::from_millis(32)).await;
        }
        self.native.interrupt.check()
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
        let native = &self.device.native;
        native
            .button(self.button, false)
            .inspect_err(|error| ReleaseErrors::note(&native.releases.button, error))?;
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
pub fn jpeg(data: &[u8], size: Point) -> Result<Vec<u8>> {
    let image = bgra(data, size)?;
    JpegEncoder::new()?.encode(image)
}

/// Fit a captured JPEG into a 1920 × 1080 landscape or portrait frame
/// and the supplied byte budget. Borrow the original when both fit.
/// Scaled inverse DCT bounds memory on high-DPI displays. Coordinates
/// stay in display pixels, so supply the original geometry separately.
pub fn jpeg_preview(jpeg: &[u8], budget: usize) -> Result<Cow<'_, [u8]>> {
    let mut decoder = turbojpeg::Decompressor::new()?;
    let header = decoder.read_header(jpeg)?;
    // Neither the encoded length nor the pixel count bounds the longest
    // edge of an ultrawide screen. Check the actual, rounded dimensions.
    let fits = |w: usize, h: usize| w.max(h) <= 1920 && w.min(h) <= 1080;
    if jpeg.len() <= budget && fits(header.width, header.height) {
        return Ok(Cow::Borrowed(jpeg));
    }
    let mut encoder = JpegEncoder::new()?;
    for divisor in [2, 4, 8] {
        let factor = turbojpeg::ScalingFactor::new(1, divisor);
        let scaled = header.scaled(factor);
        if !fits(scaled.width, scaled.height) {
            continue;
        }
        decoder.set_scaling_factor(factor)?;
        let mut image = turbojpeg::Image {
            pixels: vec![0; scaled.width * scaled.height * 4],
            width: scaled.width,
            height: scaled.height,
            pitch: scaled.width * 4,
            format: turbojpeg::PixelFormat::BGRA,
        };
        decoder.decompress(jpeg, image.as_deref_mut())?;
        for quality in [85, 60] {
            encoder.codec.set_quality(quality)?;
            let encoded = encoder.compress(image.as_deref())?;
            if encoded.len() <= budget {
                return Ok(Cow::Owned(encoded.to_vec()));
            }
        }
    }
    anyhow::bail!("desktop preview exceeds size limit")
}

fn bgra(data: &[u8], [w, h]: Point) -> Result<turbojpeg::Image<&[u8]>> {
    // Validate the public slice before passing it to the codec, which
    // asserts its stride and length invariants even in release builds.
    let width = usize::from(u16::try_from(w)?);
    let height = usize::from(u16::try_from(h)?);
    let pitch = width * 4;
    ensure!(
        width != 0 && height != 0 && pitch.checked_mul(height) == Some(data.len()),
        "unexpected desktop pixel format"
    );
    Ok(turbojpeg::Image {
        pixels: data,
        width,
        pitch,
        height,
        format: turbojpeg::PixelFormat::BGRA,
    })
}

// TurboJPEG remembers the allocated capacity when given the same buffer
// and compressor. Keep the pair local to one burst so a detailed frame
// doesn't force repeated buffer growth or leave a persistent allocation.
struct JpegEncoder {
    codec: turbojpeg::Compressor,
    output: turbojpeg::OutputBuf<'static>,
}

// SAFETY: Compressor is Send. Its output is always an exclusively owned
// TurboJPEG heap allocation, with no thread-affine state or borrowed slice.
// Moving the pair transfers both together. It is never shared concurrently.
unsafe impl Send for JpegEncoder {}

impl JpegEncoder {
    fn new() -> Result<Self> {
        let mut codec = turbojpeg::Compressor::new()?;
        codec.set_quality(85)?;
        codec.set_subsamp(turbojpeg::Subsamp::Sub2x2)?;
        Ok(Self {
            codec,
            output: turbojpeg::OutputBuf::new_owned(),
        })
    }

    fn encode(&mut self, image: turbojpeg::Image<&[u8]>) -> Result<Vec<u8>> {
        // TurboJPEG releases its own allocation through tj3Free. Only the
        // compressed bytes move to the embedding application's allocator.
        Ok(self.compress(image)?.to_vec())
    }

    // A synchronous pipe writer can consume the compressed bytes before
    // the next call, without first copying the entire image to another Vec.
    fn compress(&mut self, image: turbojpeg::Image<&[u8]>) -> Result<&[u8]> {
        self.codec.compress(image, &mut self.output)?;
        Ok(&self.output)
    }
}

// CRLF denotes one physical line break. Avoid copying an entire input just
// to normalize line endings, and keep lone CR and LF usable as Enter.
fn text_chars(text: &str) -> impl Iterator<Item = char> + Clone + '_ {
    let mut chars = text.chars().peekable();
    std::iter::from_fn(move || {
        let ch = chars.next()?;
        Some(if ch == '\r' {
            chars.next_if_eq(&'\n');
            '\n'
        } else {
            ch
        })
    })
}

fn resolve_keys<'a>(
    names: impl Iterator<Item = &'a str>,
    resolve: impl Fn(&str) -> Result<u8>,
) -> Result<Vec<u8>> {
    let mut keys = Vec::with_capacity(names.size_hint().0);
    for name in names {
        ensure!(!name.is_empty(), "expected a key name");
        let code = resolve(name)?;
        ensure!(!keys.contains(&code), "duplicate key in chord");
        keys.push(code);
    }
    Ok(keys)
}

// Keep an exact prefix of successful key downs across every await. Even
// if a later down or up fails, unwind the rest in reverse order. Drop also
// runs when the IPC connection closes or the takeover monitor wins.
struct HeldKeys<F: Fn(u8, bool) -> Result<()>> {
    keys: Vec<u8>,
    held: usize,
    send: F,
}

impl<F: Fn(u8, bool) -> Result<()>> HeldKeys<F> {
    fn press(keys: Vec<u8>, send: F) -> Result<Self> {
        let mut guard = Self {
            keys,
            held: 0,
            send,
        };
        for &key in &guard.keys {
            (guard.send)(key, true)?;
            guard.held += 1;
        }
        Ok(guard)
    }

    fn release(&mut self) -> Result<()> {
        let mut result = Ok(());
        while self.held > 0 {
            self.held -= 1;
            let released = (self.send)(self.keys[self.held], false);
            if result.is_ok() {
                result = released;
            }
        }
        result
    }
}

impl<F: Fn(u8, bool) -> Result<()>> Drop for HeldKeys<F> {
    fn drop(&mut self) {
        let _ = self.release();
    }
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
    fn preview_respects_budget_and_keeps_small_images_intact() -> Result<()> {
        let mut seed = 17u32;
        let pixels: Vec<_> = (0..1281 * 721 * 4)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 24) as u8
            })
            .collect();
        let source = jpeg(&pixels, [1281, 721])?;
        let preview = jpeg_preview(&source, 100_000)?;
        assert!(preview.len() <= 100_000);
        let header = turbojpeg::read_header(&preview)?;
        assert!(matches!(
            (header.width, header.height),
            (641, 361) | (321, 181) | (161, 91)
        ));
        assert_eq!(jpeg_preview(&preview, 100_000)?, preview);
        assert!(jpeg_preview(&source, 1).is_err());
        Ok(())
    }

    #[test]
    fn preview_scales_sparse_landscape_and_portrait_frames_even_below_budget() -> Result<()> {
        // A nearly blank desktop compresses well even on a 4K monitor.
        // Byte length alone cannot establish the decoder's working size.
        for [w, h] in [[3840, 2160], [1600, 2560], [3440, 900], [1920, 1080]] {
            let pixels = vec![255; (w * h * 4) as usize];
            let source = jpeg(&pixels, [w, h])?;
            assert!(source.len() < 180 << 10);
            let sample = jpeg_preview(&source, 180 << 10)?;
            let header = turbojpeg::read_header(&sample)?;
            assert!(header.width.max(header.height) <= 1920);
            assert!(header.width.min(header.height) <= 1080);
            assert_eq!(header.width * h as usize, header.height * w as usize);
            assert_eq!(matches!(sample, Cow::Borrowed(_)), w == 1920);
        }
        Ok(())
    }

    #[test]
    fn jpeg_validates_geometry_before_calling_the_codec() {
        for size in [[0, 1], [1, 0], [-1, 1], [i32::MAX, i32::MAX], [65536, 1]] {
            assert!(jpeg(&[], size).is_err());
        }
        assert!(jpeg(&[0; 3], [1, 1]).is_err());
        assert!(jpeg(&[0; 5], [1, 1]).is_err());
    }

    #[test]
    fn jpeg_reuse_preserves_independent_images_as_output_grows_and_shrinks() -> Result<()> {
        let size = [161, 113];
        let solid = vec![220; 161 * 113 * 4];
        let detail: Vec<_> = (0..solid.len())
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 20) as u8)
            .collect();
        let mut encoder = JpegEncoder::new()?;
        let first = encoder.encode(bgra(&solid, size)?)?;
        let second = encoder.encode(bgra(&detail, size)?)?;
        let third = encoder.encode(bgra(&solid, size)?)?;
        assert!(second.len() > first.len() * 4);
        assert_eq!(first, jpeg(&solid, size)?);
        assert_eq!(second, jpeg(&detail, size)?);
        assert_eq!(third, first);
        Ok(())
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
    fn pointer_travel_eases_both_ends_and_lands_exactly_even_when_late() {
        assert_eq!(glide_duration([0, 0], [3, -1]), 0);
        let from = [-1600, 700];
        let to = [2400, -300];
        let duration = glide_duration(from, to);
        assert_eq!(duration, 192);
        assert!(glide_duration(from, [-1520, 750]) < duration);
        let path = (0..=duration)
            .step_by(GLIDE_STEP_MS as usize)
            .map(|t| glide_point(from, to, t, duration))
            .collect::<Vec<_>>();
        assert_eq!(path[0], from);
        assert_eq!(path[12], [400, 200]);
        assert_eq!(path[24], to);
        assert!(
            path.windows(2)
                .all(|p| p[0][0] < p[1][0] && p[0][1] > p[1][1])
        );
        let middle = path[12][0] - path[11][0];
        assert!(path[1][0] - from[0] < middle && to[0] - path[23][0] < middle);
        assert_eq!(glide_point(from, to, 230, duration), to);
        assert_eq!(glide_point([i32::MAX; 2], [i32::MIN; 2], 96, 192), [-1; 2]);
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
        assert_eq!(
            a.caption_in(crate::cursor::Language::English),
            "Typing 6 characters"
        );
        assert!(
            serde_json::from_str::<Action>(r#"{"type":"click","at":[0,1],"ref":"e1"}"#).is_err()
        )
    }
    #[test]
    fn normalize_each_line_ending_once() {
        assert_eq!(
            text_chars("A\r\n\nB\r中\nC").collect::<String>(),
            "A\n\nB\n中\nC"
        );
    }

    #[test]
    fn modified_gestures_keep_validation_and_redaction() {
        use Modifier::{Ctrl, Shift};
        let modified = |modifiers, action| Action::Modified {
            modifiers,
            action: Box::new(action),
        };
        let click = || Action::Click {
            at: [63, 26],
            button: Button::Left,
        };
        let valid = modified(vec![Ctrl, Shift], click());
        assert_eq!(valid.at(), Some([63, 26]));
        assert!(valid.validate([64, 32]).is_ok());
        assert!(valid.validate([63, 32]).is_err());
        for invalid in [
            modified(vec![], click()),
            modified(vec![Ctrl, Ctrl], click()),
            modified(vec![Ctrl], valid),
            modified(
                vec![Ctrl],
                Action::Text {
                    text: "private".into(),
                },
            ),
            Action::Hold {
                key: "a".into(),
                duration_ms: 0,
            },
            Action::Hold {
                key: "a".into(),
                duration_ms: 60_001,
            },
        ] {
            assert!(invalid.validate([100, 100]).is_err());
            assert!(!invalid.caption().contains("private"));
            assert!(!invalid.summary().contains("private"));
        }
    }

    #[test]
    fn key_state_distinguishes_additional_and_missing_inputs() {
        let mut expected = State::default();
        for k in [0, 1, 7, 8, 15, 16, 127, 128, 255] {
            expected.set_key(k, true);
        }
        let mut actual = expected;
        actual.set_key(254, true);
        assert_ne!(expected, actual);
        actual.set_key(254, false);
        assert_eq!(expected, actual);
        actual.set_key(255, false);
        assert_ne!(expected, actual);
        assert!(resolve_keys(["ctrl", "control"].into_iter(), |_| Ok(1)).is_err());
        assert!(resolve_keys([""].into_iter(), |_| Ok(1)).is_err());
    }

    #[test]
    fn contention_reports_the_unexpected_device_and_preserves_ownership() {
        let mut drag = State {
            buttons: 1,
            ..State::default()
        };
        drag.set_key(37, true);
        let mut state = drag;
        state.at = [431, 72];
        assert!(
            state.matches(&drag),
            "motion alone does not block a gesture"
        );
        state.set_key(65, true);
        assert!(state.owns(&drag));
        assert_eq!(state.conflict(&drag), InputError::KeyboardBusy);
        state.set_key(65, false);
        state.buttons |= 8;
        assert_eq!(state.conflict(&drag), InputError::MouseButtonBusy);
        state.buttons = 8;
        assert_eq!(state.conflict(&drag), InputError::HeldInputReleased);
        state.buttons = 1;
        state.set_key(37, false);
        assert_eq!(state.conflict(&drag), InputError::HeldInputReleased);
    }

    #[test]
    fn key_guard_releases_every_key_on_drop_and_after_release_errors() -> Result<()> {
        for fail in [false, true] {
            let events = std::cell::RefCell::new(Vec::new());
            let mut held = HeldKeys::press(vec![1, 2, 3], |code, down| {
                events.borrow_mut().push((code, down));
                ensure!(down || !fail || code != 2, "release rejected");
                Ok(())
            })?;
            if fail {
                assert!(held.release().is_err());
            }
            drop(held);
            assert_eq!(
                events.into_inner(),
                [
                    (1, true),
                    (2, true),
                    (3, true),
                    (3, false),
                    (2, false),
                    (1, false)
                ]
            );
        }
        Ok(())
    }

    #[test]
    fn stop_between_chord_keys_reports_failed_cleanup_and_skips_remaining_downs() {
        let token = StopToken::default();
        let errors = ReleaseErrors::default();
        let sent = std::cell::RefCell::new(Vec::new());
        let result = HeldKeys::press(vec![1, 2, 3], |key, down| {
            if down {
                token.check()?;
            }
            sent.borrow_mut().push((key, down));
            if down && key == 2 {
                token.trigger();
            }
            if !down {
                let error = anyhow::anyhow!("key {key} release rejected");
                ReleaseErrors::note(&errors.key, &error);
                return Err(error);
            }
            Ok(())
        });
        assert!(result.is_err_and(|error| error.is::<Takeover>()));
        assert_eq!(
            *sent.borrow(),
            [(1, true), (2, true), (2, false), (1, false)]
        );
        ReleaseErrors::note(&errors.button, &anyhow::anyhow!("button release rejected"));
        assert!(errors.pending());
        let mut receipt = serde_json::json!({"reason":"user_stop"});
        errors.report(&mut receipt);
        assert!(!errors.pending());
        assert_eq!(receipt["reason"], "user_stop");
        assert_eq!(
            receipt["cleanup_errors"]["release_key"],
            "key 2 release rejected"
        );
        assert_eq!(
            receipt["cleanup_errors"]["release_button"],
            "button release rejected"
        );
        let mut next = serde_json::json!({});
        errors.report(&mut next);
        assert_eq!(next, serde_json::json!({}));
    }

    #[test]
    fn failed_chord_releases_in_reverse() {
        let sent = std::cell::RefCell::new(Vec::new());
        assert!(
            HeldKeys::press(vec![b'a', b'b', b'c'], |k, d| {
                ensure!(k != b'c', "rejected");
                sent.borrow_mut().push((k, d));
                Ok(())
            })
            .is_err()
        );
        assert_eq!(
            sent.into_inner(),
            [(b'a', true), (b'b', true), (b'b', false), (b'a', false)]
        );
    }
}
