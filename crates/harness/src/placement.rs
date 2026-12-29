//! Position the visible glass in the monitor's working area. The transparent
//! margins around the lens are space for the shadow, not part of the gap.
use crate::input::{Kind, Segment, VoiceUi};
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    event_loop::ActiveEventLoop,
    monitor::MonitorHandle,
};

// All distances are logical pixels. The compositor, shader, IME and mouse
// targets share the same center line, including on fractional-DPI displays.
pub const GLASS_WIDTH: f32 = 560.;
pub const GLASS_HEIGHT: f32 = 64.;
pub const CORNER: f32 = GLASS_HEIGHT * 0.5;
// The inset includes the outer falloff. Short notices use the largest
// radius that fits their height, so their ends form true semicircles.
pub const POPUP_INSET: f32 = 7.;
pub const POPUP_CORNER: f32 = 30.;
pub const SHADOW: f32 = 32.;
pub const WIDTH: f32 = GLASS_WIDTH + 2. * SHADOW;
pub const VOICE_WIDTH: f32 = 352. + 2. * SHADOW;
pub const HEIGHT: f32 = GLASS_HEIGHT + 2. * SHADOW;
pub const LIFT: f32 = 4.;
pub const CONTROL_INSET: f32 = SHADOW + 33.;
pub const SPEECH_OFFSET: f32 = 40.;
pub const BUTTON_RADIUS: f32 = 17.;
pub const TEXT_INSET: f32 = CONTROL_INSET + 27.;
pub const FONT_SIZE: f32 = 16.;
pub const LINE_HEIGHT: f32 = 32.;
pub const BOTTOM_GAP: f32 = 72.;

// The rightmost action stays over the card controls. Even a full row
// of nine page markers leaves a gap before the bulk dismissal button,
// so an incoming notice cannot slide that button under the pointer.
const HEADER_INSET: f32 = 22.;
pub const HEADER_ACTION_HALF: f32 = 40.;
pub const HEADER_ACTION_X: f32 = crate::show::WIDTH - HEADER_INSET - HEADER_ACTION_HALF;

/// The page strip floats above a live result, with a real gap through
/// which the application behind it can still receive pointer events.
/// A sliding range keeps the targets large even for a long conversation.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Pages {
    pub index: usize,
    pub count: usize,
}

impl Pages {
    // An odd number keeps the selected marker centered while there are
    // pages on both sides. Cap the strip at nine so its hit areas can
    // keep the same pitch even with hundreds of open notices.
    const SLOTS: usize = 9;
    const STEP: f32 = 22.;
    pub const RADIUS: f32 = 12.;

    pub fn top(self) -> f32 {
        if self.count > 1 { 30. } else { 0. }
    }

    // Pin the range at either end instead of leaving blank cells. This
    // is the index in the complete stack, shared by painting and clicks.
    fn first(self) -> usize {
        self.index
            .saturating_sub(Self::SLOTS / 2)
            .min(self.count.saturating_sub(Self::SLOTS))
    }

    fn slots(self) -> usize {
        self.count.min(Self::SLOTS)
    }

    pub fn neighbor(self, older: bool) -> Option<usize> {
        if older {
            self.index.checked_sub(1)
        } else {
            (self.index + 1 < self.count).then_some(self.index + 1)
        }
    }

    // Each square owns its whole cell. Shrinking the marker at an
    // overflow edge must not shrink the area the user can click.
    pub fn hit(self, dx: f32, y: f32) -> Option<usize> {
        if self.count < 2 || (y - self.top() * 0.5).abs() > Self::RADIUS {
            return None;
        }
        let slot = (dx / Self::STEP + self.slots() as f32 * 0.5).floor();
        (0. ..self.slots() as f32)
            .contains(&slot)
            .then(|| self.first() + slot as usize)
    }

    pub fn uniforms(self) -> [f32; 4] {
        let first = self.first();
        // The shader sees only the visible cells. Distinguish a true
        // endpoint from an edge with more notices beyond the viewport.
        let clipped = u8::from(first > 0) + 2 * u8::from(first + self.slots() < self.count);
        [
            self.slots() as f32,
            (self.index - first) as f32,
            clipped as f32,
            Self::STEP,
        ]
    }

    pub fn hover(self, index: usize) -> f32 {
        100. + (index - self.first()) as f32
    }
}

/// History has its own floating controls. Both ends stay anchored when
/// a recording adds a playback button or the counter gains a session ID.
/// Only the right end of the navigation capsule follows the shaped text.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct HistoryBar {
    end: f32,
    playable: bool,
}

impl HistoryBar {
    // Leave space on both sides of a 34-DIP lens. The lower clearance
    // and the card's own inset create an actual click-through gap.
    pub const HEIGHT: f32 = 46.;
    const GAP: f32 = 8.;
    pub const PLAY: f32 = HEADER_ACTION_X - HEADER_ACTION_HALF * 2. - Self::GAP;
    pub const TIMELINE: f32 = HEADER_INSET + BUTTON_RADIUS * 3.;
    pub const STEP: f32 = BUTTON_RADIUS * 2.;
    pub const COUNTER: f32 = HEADER_INSET + Self::STEP * 3. + 12.;
    // Reserve the playback slot even for text. A wide translated label
    // or a long cross-session counter must never cover a neighboring
    // action. Keep the trailing padding outside the text shaper's budget.
    pub const MAX_TEXT: f32 = Self::PLAY - HEADER_ACTION_HALF - Self::GAP - Self::COUNTER - 14.;

    pub fn new(width: f32, playable: bool) -> Self {
        Self {
            end: Self::COUNTER + width.min(Self::MAX_TEXT) + 14.,
            playable,
        }
    }
}

// Live stacks share the right action lens with history. Zero is outside
// the glass and unambiguously omits the history counter and player.
pub fn toolbar_uniforms(history: Option<HistoryBar>) -> [f32; 4] {
    [
        HEADER_INSET,
        history.map_or(0., |bar| bar.end),
        if history.is_some_and(|bar| bar.playable) {
            HistoryBar::PLAY
        } else {
            0.
        },
        HEADER_ACTION_HALF,
    ]
}

pub fn center_y(height: u32, scale: f32) -> f32 {
    height as f32 * 0.5 - LIFT * scale
}

pub fn text_origin(height: u32, scale: f32, line_height: u32) -> [f32; 2] {
    [
        (TEXT_INSET * scale).round(),
        (center_y(height, scale) - line_height as f32 * 0.5).round(),
    ]
}

// Cards straddle the lower lip of the glass. Their resting footprints
// stay fixed during a hover so a raised card cannot oscillate in and out
// of the pointer's reach. Keep both the hit targets and artwork in DIPs.
pub const CARD_SIDE: f32 = 40.;
pub const CARD_STEP: f32 = 36.;
pub const MAX_CARDS: usize = 12;
pub const TEXT_RISE: f32 = 4.;

/// The shader evaluates the signed distance to a rounded rectangle at
/// pixel centers. Its translucent center is interactive even when the
/// desktop shows through completely. Only the outer shadow is decoration.
#[derive(Clone, Copy)]
pub struct Glass {
    center: [f32; 2],
    half: [f32; 2],
    radius: f32,
}

impl Glass {
    // AppKit places each native glass lens in logical content coordinates.
    // Reuse the shader silhouette so headers and attachment gaps line up.
    #[cfg(target_os = "macos")]
    pub fn lens(&self, scale: f32) -> [f32; 5] {
        [
            (self.center[0] - self.half[0]) / scale,
            (self.center[1] - self.half[1]) / scale,
            self.half[0] * 2. / scale,
            self.half[1] * 2. / scale,
            self.radius / scale,
        ]
    }
    /// Keep the card bottom fixed. Separate lenses are ordered by x so
    /// the native region can leave the desktop between them interactive.
    pub fn with_header(
        mut self,
        pages: Pages,
        history: Option<HistoryBar>,
        scale: f32,
    ) -> (Self, [Option<Self>; 3]) {
        let mut lenses = [None; 3];
        let (height, radius) = if history.is_some() {
            (HistoryBar::HEIGHT, BUTTON_RADIUS)
        } else if pages.count > 1 {
            (pages.top(), Pages::RADIUS)
        } else {
            return (self, lenses);
        };
        let lift = height * 0.5 * scale;
        let capsule = |center: f32, half: f32| Self {
            center: [center * scale, lift],
            half: [half * scale, radius * scale],
            radius: radius * scale,
        };
        if let Some(bar) = history {
            lenses[0] = Some(capsule(
                (HEADER_INSET + bar.end) * 0.5,
                (bar.end - HEADER_INSET) * 0.5,
            ));
            lenses[1] = bar
                .playable
                .then(|| capsule(HistoryBar::PLAY, HEADER_ACTION_HALF));
        } else {
            let half = pages.slots() as f32 * Pages::STEP * 0.5 + 6.;
            lenses[0] = Some(capsule(self.center[0] / scale, half));
        }
        lenses[2] = Some(capsule(HEADER_ACTION_X, HEADER_ACTION_HALF));
        self.center[1] += lift;
        self.half[1] -= lift;
        self.radius = self.radius.min(self.half[1]);
        (self, lenses)
    }

    pub fn new(size: PhysicalSize<u32>, scale: f32, popup: bool) -> Self {
        let x = size.width as f32 * 0.5;
        if popup {
            let y = size.height as f32 * 0.5;
            let inset = POPUP_INSET * scale;
            Self {
                center: [x, y],
                half: [x - inset, y - inset],
                radius: (POPUP_CORNER * scale).min(y - inset),
            }
        } else {
            Self {
                center: [x, center_y(size.height, scale)],
                half: [x - SHADOW * scale, GLASS_HEIGHT * 0.5 * scale],
                radius: CORNER * scale,
            }
        }
    }

    /// A horizontal slice through the straight sides or the two corner
    /// arcs. Half-open pixel bounds also describe the native window region.
    pub fn row(&self, y: i32) -> Option<std::ops::Range<i32>> {
        let dy = (y as f32 + 0.5 - self.center[1]).abs();
        if dy > self.half[1] {
            return None;
        }
        let corner = (dy - (self.half[1] - self.radius)).max(0.);
        let extent = self.half[0] - self.radius
            + (self.radius * self.radius - corner * corner).max(0.).sqrt();
        let left = (self.center[0] - extent - 0.5).ceil() as i32;
        let right = (self.center[0] + extent + 0.5).floor() as i32;
        (left < right).then_some(left..right)
    }
}

pub struct Chip {
    pub id: u64,
    pub kind: Kind,
    pub left: f32,
    pub width: f32,
}

pub struct Card {
    pub id: u64,
    pub kind: Kind,
    pub x: f32,
    pub y: f32,
    pub angle: f32,
    pub selected: bool,
    pub lift: f32,
    pub photo: Option<usize>,
}

impl Card {
    pub fn new(index: usize, position: usize, id: u64, kind: Kind, selected: bool) -> Self {
        let (angle, dy): (f32, f32) = [(-8., 0.5), (6., -0.5), (-5., 1.), (8., -0.75)][index % 4];
        Self {
            id,
            kind,
            selected,
            x: TEXT_INSET + 2. + CARD_SIDE * 0.5 + position as f32 * CARD_STEP,
            y: GLASS_HEIGHT * 0.5 + dy,
            angle: angle.to_radians(),
            lift: 0.,
            photo: None,
        }
    }

    pub fn footprint(&self, hovered: Option<u64>) -> Footprint {
        Footprint {
            x: self.x,
            y: self.y,
            angle: self.angle,
            lift: self.lift,
            hovering: Some(self.id) == hovered,
        }
    }
}

/// Invert the rotation and lift in glass.wgsl before measuring the
/// rounded thumbnail. During hover the resting tile stays reachable at
/// the lower edge, otherwise the pointer repeatedly raises and drops it.
#[derive(Clone, Copy, PartialEq)]
pub struct Footprint {
    x: f32,
    y: f32,
    angle: f32,
    lift: f32,
    hovering: bool,
}

impl Footprint {
    // Each horizontal slice of a rounded tile is a single interval.
    // Compute rotation once per slice when testing the exposed edges
    // of a full strip of attachments at high DPI.
    fn slice(&self, y: f32) -> impl Fn(f32) -> bool {
        let pose = |lift: f32| {
            let (s, c) = (self.angle * (1. - lift)).sin_cos();
            let dy = y - self.y + 3. * lift;
            move |dx: f32| {
                let straight = CARD_SIDE * 0.5 - 9.;
                let u = ((dx * c + dy * s).abs() - straight).max(0.);
                let v = ((dy * c - dx * s).abs() - straight).max(0.);
                u * u + v * v <= 9. * 9.
            }
        };
        let current = pose(self.lift);
        let resting = self.hovering.then(|| pose(0.));
        move |x| current(x - self.x) || resting.is_some_and(|p| p(x - self.x))
    }

    fn contains(&self, x: f32, y: f32) -> bool {
        (x - self.x).abs() <= CARD_SIDE && self.slice(y)(x)
    }

    pub fn row(&self, y: f32, scale: f32) -> Option<std::ops::Range<i32>> {
        // The half diagonal bounds the rotated square at every angle.
        let reach = CARD_SIDE * std::f32::consts::FRAC_1_SQRT_2;
        if y > self.y + reach {
            return None;
        }
        let left = ((self.x - reach) * scale).floor() as i32;
        let right = ((self.x + reach) * scale).ceil() as i32;
        let inside = self.slice(y);
        let mut row = (left..right).filter(|&x| inside((x as f32 + 0.5) / scale));
        let first = row.next()?;
        Some(first..row.next_back().unwrap_or(first) + 1)
    }
}

// The clickable diameters of the handle and button stay at 54 and 44
// logical pixels. The smaller artwork leaves room for imprecise clicks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Outside,
    Handle,
    Button,
    Speech,
    Segment(Segment),
    Card(u64),
    Remove(u64),
    Text,
}

// The meter shares an editable text row during dictation. Only its
// context menu has a separate hit area. A normal click still places
// the caret and never pauses, sends or starts a recording.
pub fn on_meter(
    [x, y]: [f32; 2],
    height: u32,
    scale: f32,
    rise: f32,
    [left, right]: [f32; 2],
) -> bool {
    let local = (x - (TEXT_INSET * scale).round()) / scale;
    (left..right).contains(&local) && ((y - center_y(height, scale)) / scale + rise).abs() <= 20.
}

pub fn hit(
    mouse: [f32; 2],
    size: PhysicalSize<u32>,
    scale: f32,
    cards: &[Card],
    hovered: Option<u64>,
    voice: VoiceUi,
    wave: [f32; 2],
) -> Target {
    let [px, py] = mouse.map(|v| v.floor() as i32);
    let x = mouse[0] / scale;
    let center = center_y(size.height, scale);
    let y = (mouse[1] - center) / scale;
    let button = size.width as f32 / scale - CONTROL_INSET;
    for c in cards {
        if (Some(c.id) == hovered || c.selected) && (x - c.x - 15.).hypot(y - c.y + 18.) <= 7. {
            return Target::Remove(c.id);
        }
    }
    if let Some(card) = cards
        .iter()
        .filter(|c| {
            c.footprint(hovered).contains(
                (px as f32 + 0.5) / scale,
                (py as f32 + 0.5 - center) / scale,
            )
        })
        .min_by(|a, b| (x - a.x).abs().total_cmp(&(x - b.x).abs()))
    {
        return Target::Card(card.id);
    }
    // A captured drag can still deliver motion and release after the
    // pointer has crossed the native region or the editor has resized.
    if !Glass::new(size, scale, false)
        .row(py)
        .is_some_and(|row| row.contains(&px))
    {
        Target::Outside
    } else if (x - CONTROL_INSET).hypot(y) <= 27. {
        Target::Handle
    } else if voice != VoiceUi::None && (x - button + SPEECH_OFFSET).hypot(y) <= 18. {
        Target::Speech
    } else if (x - button).hypot(y) <= 22. {
        Target::Button
    } else {
        // Follow the visible waveform as the timer, DPI and attachments
        // change. A notice clears the range and suspends all four actions.
        let [left, right] = wave;
        let local = (mouse[0] - (TEXT_INSET * scale).round()) / scale;
        let rise = if cards.is_empty() { 0. } else { TEXT_RISE };
        if left >= right || (y + rise).abs() > 20. {
            return Target::Text;
        }
        let mid = (left + right) * 0.5;
        match voice {
            VoiceUi::Ready if (TEXT_INSET..button - SPEECH_OFFSET - 18.).contains(&x) => {
                Target::Segment(Segment::Begin)
            }
            VoiceUi::Speaking if (left..right).contains(&local) => Target::Segment(Segment::Pause),
            // A second tap on the center divider must never discard a take.
            VoiceUi::Paused if local >= left && local < mid - 4. => {
                Target::Segment(Segment::Resume)
            }
            VoiceUi::Paused if local > mid + 4. && local < right => {
                Target::Segment(Segment::Retake)
            }
            _ => Target::Text,
        }
    }
}

pub struct Placement {
    pub position: PhysicalPosition<i32>,
    pub size: PhysicalSize<u32>,
    pub scale: f32,
}

// Positioning is temporary, like dragging the handle. Keep all points in
// physical coordinates until a direction needs a logical step on a screen.
impl crate::Preview {
    pub(super) fn begin_move(&mut self) {
        if let Ok(origin) = self.window.outer_position() {
            let title = if self.line.chinese {
                "方向键移动   Shift 微调   Tab 换屏   Home 复位   Enter 确认   Esc 还原"
            } else {
                "Arrows move    Shift fine    Tab display    Home reset    Enter save    Esc undo"
            };
            self.panel = crate::palette::Panel::choices(title, vec![]);
            self.panel.move_origin = Some(origin);
            self.refresh = false;
            self.window.request_redraw();
        }
    }

    pub(super) fn move_editor(
        &mut self,
        events: &ActiveEventLoop,
        key: winit::keyboard::NamedKey,
        repeat: bool,
    ) {
        use winit::keyboard::NamedKey::*;
        if matches!(key, Escape | Enter) && !repeat {
            if let Some(original) = self.panel.move_origin.take()
                && key == Escape
            {
                self.window.set_outer_position(original);
            }
            self.panel = Default::default();
            self.update();
            return;
        }
        let Some(mut display) = self.window.current_monitor() else {
            return;
        };
        if key == Tab && !repeat {
            let mut screens: Vec<_> = events.available_monitors().collect();
            screens.sort_by_key(|m| (m.position().x, m.position().y));
            let Some(i) = screens.iter().position(|m| m == &display) else {
                return;
            };
            let n = screens.len();
            let delta = if self.modifiers.shift_key() { n - 1 } else { 1 };
            display = screens.swap_remove((i + delta) % n);
        }
        let next = if matches!(key, Home | Tab) && !repeat {
            Placement::on(&display, display.scale_factor())
                .for_mode(self.compact)
                .position
        } else {
            let step = if self.modifiers.shift_key() {
                1
            } else {
                (16. * self.frame.scale).round() as i32
            };
            let (dx, dy) = match key {
                ArrowLeft => (-step, 0),
                ArrowRight => (step, 0),
                ArrowUp => (0, -step),
                ArrowDown => (0, step),
                _ => return,
            };
            let Ok(position) = self.window.outer_position() else {
                return;
            };
            let [l, t, r, b] = usable(&display);
            let size = self.window.outer_size();
            PhysicalPosition::new(
                (position.x + dx).clamp(l, l.max(r - size.width as i32)),
                (position.y + dy).clamp(t, t.max(b - size.height as i32)),
            )
        };
        self.window.set_outer_position(next);
    }
}

/// The compositor chooses a Wayland surface's position. Merely opening
/// an editor must never prompt the user to share a monitor.
pub fn pointer() -> Option<[i32; 2]> {
    if crate::wayland() {
        return None;
    }
    cyberhand_computer_use::desktop::pointer().ok().map(|p| p.0)
}

/// Resolve physical desktop points from the pointer or a tray host.
pub fn monitor_at(events: &ActiveEventLoop, point: Option<[i32; 2]>) -> Option<MonitorHandle> {
    events
        .available_monitors()
        .find(|m| {
            let origin = m.position();
            let size = m.size();
            point.is_some_and(|[x, y]| {
                (0..size.width as i32).contains(&x.saturating_sub(origin.x))
                    && (0..size.height as i32).contains(&y.saturating_sub(origin.y))
            })
        })
        .or_else(|| events.primary_monitor())
        .or_else(|| events.available_monitors().next())
}

pub fn usable(monitor: &MonitorHandle) -> [i32; 4] {
    let origin = monitor.position();
    let size = monitor.size();
    intersection(
        [
            origin.x,
            origin.y,
            origin.x + size.width as i32,
            origin.y + size.height as i32,
        ],
        work_area(monitor),
    )
}

fn intersection(bounds: [i32; 4], work: Option<[i32; 4]>) -> [i32; 4] {
    // X11 can report one desktop-wide work area for all monitors.
    work.map(|w| {
        [
            w[0].max(bounds[0]),
            w[1].max(bounds[1]),
            w[2].min(bounds[2]),
            w[3].min(bounds[3]),
        ]
    })
    .filter(|w| w[0] < w[2] && w[1] < w[3])
    .unwrap_or(bounds)
}

impl Placement {
    pub fn on(monitor: &MonitorHandle, dpi: f64) -> Self {
        Self::within(usable(monitor), dpi as f32)
    }

    // Size the window itself, including its input region. Keep the
    // dragged center and bottom edge when switching modes, and pull a
    // wide editor back on screen if the narrow strip was near an edge.
    pub fn for_mode(mut self, native: bool) -> Self {
        if native {
            let full = self.size.width;
            self.size.width = self
                .size
                .width
                .min((VOICE_WIDTH * self.scale).round() as u32);
            self.position.x += (full / 2) as i32 - (self.size.width / 2) as i32;
        }
        self
    }

    pub fn recenter(&mut self, origin: PhysicalPosition<i32>, width: u32, bounds: [i32; 4]) {
        let x = origin.x + (width / 2) as i32 - (self.size.width / 2) as i32;
        self.position = PhysicalPosition::new(
            x.clamp(bounds[0], bounds[2] - self.size.width as i32),
            origin.y,
        );
    }

    pub fn within([left, top, right, bottom]: [i32; 4], dpi: f32) -> Self {
        let scale = dpi
            .min((right - left) as f32 / 360.)
            .min((bottom - top) as f32 / HEIGHT);
        let width = ((WIDTH * scale).round() as i32).min(right - left);
        let height = (HEIGHT * scale).round() as i32;
        let lower_edge = center_y(height as u32, scale) + GLASS_HEIGHT * 0.5 * scale;
        let y = bottom - (BOTTOM_GAP * scale + lower_edge).round() as i32;
        Self {
            position: PhysicalPosition::new(left + (right - left - width) / 2, y.max(top)),
            size: PhysicalSize::new(width as u32, height as u32),
            scale,
        }
    }
}

#[cfg(target_os = "macos")]
pub use crate::macos::work_area;

#[cfg(windows)]
pub fn work_area(monitor: &MonitorHandle) -> Option<[i32; 4]> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO};
    use winit::platform::windows::MonitorHandleExtWindows;
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let handle = HMONITOR(monitor.hmonitor() as *mut _);
    unsafe { GetMonitorInfoW(handle, &mut info) }.ok().ok()?;
    let r = info.rcWork;
    Some([r.left, r.top, r.right, r.bottom])
}

#[cfg(target_os = "linux")]
pub fn work_area(_: &MonitorHandle) -> Option<[i32; 4]> {
    if crate::wayland() {
        return None;
    }
    use x11rb::{
        connection::Connection,
        protocol::xproto::{AtomEnum, ConnectionExt},
    };
    let (conn, screen) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots[screen].root;
    let read = |name: &[u8], offset, length| {
        let atom = conn.intern_atom(true, name).ok()?.reply().ok()?.atom;
        if atom == 0 {
            return None;
        }
        conn.get_property(false, root, atom, AtomEnum::CARDINAL, offset, length)
            .ok()?
            .reply()
            .ok()
    };
    let desktop = read(b"_NET_CURRENT_DESKTOP", 0, 1)?.value32()?.next()?;
    let area = read(b"_NET_WORKAREA", desktop.checked_mul(4)?, 4)?;
    let mut values = area.value32()?;
    let x = values.next()? as i32;
    let y = values.next()? as i32;
    Some([
        x,
        y,
        x.checked_add_unsigned(values.next()?)?,
        y.checked_add_unsigned(values.next()?)?,
    ])
}

// Xlib and XCB expose the same X11 window ID on the display selected
// by winit. Use that ID on a short-lived connection for window metadata.
#[cfg(target_os = "linux")]
pub fn x11_id(window: &winit::window::Window) -> anyhow::Result<u32> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    Ok(match window.window_handle()?.as_raw() {
        RawWindowHandle::Xlib(handle) => handle.window as u32,
        RawWindowHandle::Xcb(handle) => handle.window.get(),
        _ => anyhow::bail!("expected an X11 window"),
    })
}

/// A window manager owns activation on a managed desktop. With no
/// manager, _NET_ACTIVE_WINDOW has no recipient and mapping alone leaves
/// keyboard input on the root. Only focus a mapped editor on its own root.
#[cfg(target_os = "linux")]
pub fn activate_unmanaged(window: &winit::window::Window) -> anyhow::Result<()> {
    use x11rb::{
        connection::Connection,
        protocol::xproto::{ConnectionExt, EventMask, InputFocus, MapState},
    };
    let id = x11_id(window)?;
    let (conn, screen) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen].root;
    let events = conn.get_window_attributes(root)?.reply()?.all_event_masks;
    if !events.contains(EventMask::SUBSTRUCTURE_REDIRECT)
        && conn.get_window_attributes(id)?.reply()?.map_state == MapState::VIEWABLE
    {
        conn.set_input_focus(InputFocus::POINTER_ROOT, id, x11rb::CURRENT_TIME)?
            .check()?;
    }
    Ok(())
}

/// Set the initial EWMH state before mapping. Some taskbars list even
/// utility windows unless they explicitly opt out. Preserve any existing
/// state atoms, including the window manager's stacking preference.
#[cfg(target_os = "linux")]
pub fn skip_taskbar(window: &winit::window::Window) -> anyhow::Result<()> {
    use x11rb::{
        protocol::xproto::{AtomEnum, ConnectionExt, PropMode},
        wrapper::ConnectionExt as _,
    };
    let id = x11_id(window)?;
    let (conn, _) = x11rb::connect(None)?;
    let state = conn.intern_atom(false, b"_NET_WM_STATE")?;
    let skip = conn.intern_atom(false, b"_NET_WM_STATE_SKIP_TASKBAR")?;
    conn.change_property32(
        PropMode::APPEND,
        id,
        state.reply()?.atom,
        AtomEnum::ATOM,
        &[skip.reply()?.atom],
    )?
    .check()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_slots_follow_the_selected_page_and_map_to_the_original_index() {
        for count in [0, 1] {
            let pages = Pages { index: 0, count };
            assert_eq!(pages.top(), 0.);
            assert_eq!(pages.hit(0., 15.), None);
            assert_eq!(pages.neighbor(true), None);
            assert_eq!(pages.neighbor(false), None);
        }
        for count in [2, 3, 9, 10, 32, 257] {
            for index in 0..count {
                let pages = Pages { count, index };
                let [slots, selection, overflow, pitch] = pages.uniforms();
                assert_eq!(slots, count.min(9) as f32);
                assert!((0. ..slots).contains(&selection));
                assert_eq!(pages.neighbor(true), index.checked_sub(1));
                assert_eq!(
                    pages.neighbor(false),
                    (index + 1 < count).then_some(index + 1)
                );
                let first = index - selection as usize;
                assert_eq!(overflow as u8 & 1 != 0, first > 0);
                assert_eq!(overflow as u8 & 2 != 0, first + (slots as usize) < count);
                for slot in 0..slots as usize {
                    let x = (slot as f32 + 0.5 - slots / 2.) * pitch;
                    assert_eq!(pages.hit(x, 15.), Some(first + slot));
                    assert_eq!(pages.hover(first + slot), 100. + slot as f32);
                    assert_eq!(pages.hit(x, 29.), None);
                }
            }
        }
    }

    #[test]
    fn visible_edge_excludes_the_shadow_and_taskbar_on_each_screen() {
        let primary = Placement::within(
            intersection([0, 0, 2560, 1600], Some([0, 0, 2560, 1528])),
            1.5,
        );
        assert_eq!(primary.size, PhysicalSize::new(936, 192));
        assert_eq!(primary.position, PhysicalPosition::new(812, 1282));
        assert_eq!(primary.position.y + 138 + 108, 1528);
        let left = Placement::within(
            intersection([-2560, 160, 0, 1600], Some([-2560, 0, 2560, 1540])),
            1.25,
        );
        assert_eq!(left.size, PhysicalSize::new(780, 160));
        assert_eq!(left.position, PhysicalPosition::new(-1670, 1335));
        assert_eq!(left.position.y + 115 + 90, 1540);
        let short = Placement::within(intersection([0, 0, 512, 180], None), 1.);
        assert_eq!(short.position, PhysicalPosition::new(0, 16));
    }

    #[test]
    fn native_strip_routes_the_meter_and_paused_controls_at_each_scale() {
        let bounds = [-1920, 0, 0, 1080];
        for dpi in [1., 1.25, 1.5, 2.] {
            let mut full = Placement::within(bounds, dpi);
            let mut strip = Placement::within(bounds, dpi).for_mode(true);
            // The very first mapped frame after a hotkey is already
            // narrow and centered, even on a negative-origin monitor.
            assert_eq!(strip.position.x + strip.size.width as i32 / 2, -960);
            strip.recenter(full.position, full.size.width, bounds);
            assert_eq!(strip.position.x + strip.size.width as i32 / 2, -960);
            assert_eq!(strip.size.width, (416. * dpi) as u32);
            assert_eq!(strip.position.y, full.position.y);
            let card = [Card::new(0, 0, 7, Kind::Photo, false)];
            let tap = |x: f32, y: f32, voice| {
                hit(
                    [x * dpi, y * dpi],
                    strip.size,
                    dpi,
                    &card,
                    None,
                    voice,
                    [50., 182.],
                )
            };
            assert_eq!(
                tap(208., 60., VoiceUi::Ready),
                Target::Segment(Segment::Begin)
            );
            assert_eq!(
                tap(208., 60., VoiceUi::Speaking),
                Target::Segment(Segment::Pause)
            );
            assert_eq!(tap(112., 60., VoiceUi::Speaking), Target::Text);
            assert_eq!(tap(208., 60., VoiceUi::Paused), Target::Text);
            assert_eq!(
                tap(171., 60., VoiceUi::Paused),
                Target::Segment(Segment::Resume)
            );
            assert_eq!(
                tap(245., 60., VoiceUi::Paused),
                Target::Segment(Segment::Retake)
            );
            assert_eq!(tap(245., 78., VoiceUi::Paused), Target::Text);
            assert_eq!(tap(311., 60., VoiceUi::Paused), Target::Speech);
            assert_eq!(tap(351., 60., VoiceUi::Paused), Target::Button);
            assert_eq!(tap(208., 60., VoiceUi::Dictating), Target::Text);
            assert_eq!(tap(208., 18., VoiceUi::Ready), Target::Outside);
            assert_eq!(tap(114., 78., VoiceUi::Ready), Target::Card(7));
            assert_eq!(tap(311., 60., VoiceUi::Ready), Target::Speech);
            assert_eq!(tap(351., 60., VoiceUi::Ready), Target::Button);
            full.recenter(PhysicalPosition::new(-1920, 120), strip.size.width, bounds);
            assert_eq!(full.position, PhysicalPosition::new(-1920, 120));
        }
    }

    #[test]
    fn smaller_artwork_retains_full_hit_areas() {
        for scale in [1., 1.25, 1.5, 2.] {
            let size = PhysicalSize::new((624. * scale) as u32, (128. * scale) as u32);
            let target = |x: f32, y: f32| {
                hit(
                    [x * scale, y * scale],
                    size,
                    scale,
                    &[],
                    None,
                    VoiceUi::None,
                    [0.; 2],
                )
            };
            assert_eq!(target(65., 33.), Target::Handle);
            assert_eq!(target(93., 60.), Target::Text);
            assert_eq!(target(537., 60.), Target::Button);
            assert_eq!(target(559., 82.), Target::Button);
            assert_eq!(target(536., 60.), Target::Text);
            assert_eq!(
                hit(
                    [519. * scale, 60. * scale],
                    size,
                    scale,
                    &[],
                    None,
                    VoiceUi::Wave,
                    [0.; 2],
                ),
                Target::Speech
            );
            assert_eq!(target(519., 60.), Target::Text);
            let meter = |x: f32, y: f32| {
                on_meter([x * scale, y * scale], size.height, scale, 0., [336., 400.])
            };
            assert!(!meter(419., 60.));
            assert!(meter(461., 60.));
            assert!(!meter(461., 83.));
            assert!(!meter(519., 60.));
            assert_eq!(target(179., 60.), Target::Text);
            let cards = [
                Card::new(0, 0, 7, Kind::Photo, false),
                Card::new(1, 1, 8, Kind::Video, false),
            ];
            let on_stack = |x: f32, y: f32, h| {
                hit(
                    [x * scale, y * scale],
                    size,
                    scale,
                    &cards,
                    h,
                    VoiceUi::None,
                    [0.; 2],
                )
            };
            assert_eq!(on_stack(114., 92., None), Target::Card(7));
            assert_eq!(on_stack(150., 108., None), Target::Card(8));
            assert_eq!(on_stack(129., 74.5, Some(7)), Target::Remove(7));
            assert_eq!(on_stack(129., 74.5, None), Target::Card(7));
        }
    }
}
