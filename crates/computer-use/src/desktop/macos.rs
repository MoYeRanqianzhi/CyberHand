//! Quartz points are not image pixels. The same output map is used by
//! physical input, AX, the cursor and capture, including left/top monitors.
use super::{
    Button, Display, InputError, Point, Region, ReleaseErrors, State, StopSource, StopToken,
    Takeover, key_index, stop::Sequence, text_chars,
};
use crate::config::Stop;
use anyhow::{Context, Result, bail, ensure};
use std::{cell::Cell, ffi::c_void, ptr::NonNull};
use tokio::sync::oneshot;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct Mode {
    id: u32,
    primary: i32,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    width: i32,
    height: i32,
}

unsafe extern "C" {
    fn ch_displays(modes: *mut Mode, capacity: u32) -> i32;
    fn ch_display_matches(mode: *const Mode) -> bool;
    fn ch_macos_screen_access(prompt: bool) -> bool;
    fn ch_macos_capture_open(
        id: u32,
        exclude: *const u32,
        count: usize,
        prompt: bool,
        status: *mut i32,
    ) -> *mut c_void;
    fn ch_macos_capture_close(handle: *mut c_void);
    fn ch_macos_capture_frame(
        handle: *mut c_void,
        mode: *const Mode,
        x: usize,
        y: usize,
        width: usize,
        height: usize,
        out: *mut u8,
    ) -> i32;
    fn ch_point(x: *mut f64, y: *mut f64) -> bool;
    fn ch_input_state(keys: *mut u8) -> u8;
    fn ch_post_allowed() -> bool;
    fn ch_mouse(operation: i32, button: u8, count: i32, x: f64, y: f64, flags: u64) -> bool;
    fn ch_scroll(horizontal: bool, amount: i32, flags: u64) -> bool;
    fn ch_key(code: u8, down: bool, flags: u64, text: *const u16, length: usize) -> bool;
    fn ch_window_at(x: f64, y: f64, owner: i32) -> u64;
    fn ch_window_live(id: u64) -> bool;
    fn ch_front_window() -> u64;
    fn ch_watch_keys(
        context: *mut c_void,
        callback: extern "C" fn(*mut c_void, u8, bool, u32, bool),
    ) -> *mut c_void;
    fn ch_unwatch_keys(handle: *mut c_void);
}

#[derive(Clone, Debug)]
pub(crate) struct Output {
    pub(crate) display: Display,
    mode: Mode,
}

impl Output {
    pub(crate) fn scale(&self) -> [f64; 2] {
        [
            self.mode.width as f64 / self.mode.w,
            self.mode.height as f64 / self.mode.h,
        ]
    }

    fn contains(&self, [x, y]: [f64; 2]) -> bool {
        (self.mode.x..self.mode.x + self.mode.w).contains(&x)
            && (self.mode.y..self.mode.y + self.mode.h).contains(&y)
    }

    pub(crate) fn physical(&self, [x, y]: [f64; 2]) -> Point {
        let [sx, sy] = self.scale();
        [
            self.display.origin[0] + ((x - self.mode.x) * sx).floor() as i32,
            self.display.origin[1] + ((y - self.mode.y) * sy).floor() as i32,
        ]
    }

    pub(crate) fn quartz(&self, [x, y]: Point) -> [f64; 2] {
        let [sx, sy] = self.scale();
        [
            self.mode.x + (x - self.display.origin[0]) as f64 / sx,
            self.mode.y + (y - self.display.origin[1]) as f64 / sy,
        ]
    }

    fn verify(&self) -> Result<()> {
        // SAFETY: the bridge reads this fixed-size record synchronously.
        ensure!(
            unsafe { ch_display_matches(&self.mode) },
            "display changed. Take a new screenshot"
        );
        Ok(())
    }
}

// Anchor every physically touching pair at their common edge. Multiplying
// a global origin by the *destination* scale creates overlapping outputs
// when moving right from a Retina panel to a non-Retina display. Work out
// the nearest placed neighbour first, retaining signed origins.
fn arrange(mut modes: Vec<Mode>) -> Result<Vec<Output>> {
    let main = modes
        .iter()
        .position(|m| m.primary != 0)
        .context("no primary macOS display")?;
    let mut ordered = vec![modes.remove(main)];
    let mut origins = vec![[0i32; 2]];
    while !modes.is_empty() {
        let (i, j) = (0..modes.len())
            .flat_map(|i| (0..ordered.len()).map(move |j| (i, j)))
            .min_by_key(|&(i, j)| {
                let a = ordered[j];
                let b = modes[i];
                let gap = (a.x - b.x - b.w).max(b.x - a.x - a.w).max(0.)
                    + (a.y - b.y - b.h).max(b.y - a.y - a.h).max(0.);
                let contact = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x)
                    + (a.y + a.h).min(b.y + b.h)
                    - a.y.max(b.y);
                (gap as i64, -(contact as i64))
            })
            .context("invalid display arrangement")?;
        let mode = modes.remove(i);
        let anchor = ordered[j];
        let axis = |at: f64, length: f64, pixels: i32, start: f64, span: f64, next: i32| -> i32 {
            if start + span <= at {
                (((start + span - at) * pixels as f64 / length).round() as i32) - next
            } else if start >= at + length {
                pixels + ((start - at - length) * pixels as f64 / length).round() as i32
            } else if start + span == at + length && start != at {
                pixels - next
            } else {
                ((start - at) * pixels as f64 / length).round() as i32
            }
        };
        let mut point = [
            origins[j][0] + axis(anchor.x, anchor.w, anchor.width, mode.x, mode.w, mode.width),
            origins[j][1]
                + axis(
                    anchor.y,
                    anchor.h,
                    anchor.height,
                    mode.y,
                    mode.h,
                    mode.height,
                ),
        ];
        // Rectangular arrangements with inconsistent backing scales can
        // introduce a second intersection. Keep the adjacent edge if possible
        // and move outward until every pixel maps to just one display.
        for _ in 0..ordered.len() {
            let Some((prev, origin)) = ordered.iter().zip(&origins).find(|(prev, origin)| {
                point[0] < origin[0] + prev.width
                    && point[0] + mode.width > origin[0]
                    && point[1] < origin[1] + prev.height
                    && point[1] + mode.height > origin[1]
            }) else {
                break;
            };
            if mode.x >= prev.x + prev.w {
                point[0] = origin[0] + prev.width;
            } else if mode.x + mode.w <= prev.x {
                point[0] = origin[0] - mode.width;
            } else if mode.y >= prev.y + prev.h {
                point[1] = origin[1] + prev.height;
            } else {
                point[1] = origin[1] - mode.height;
            }
        }
        ensure!(
            !ordered
                .iter()
                .zip(&origins)
                .any(|(prev, origin)| point[0] < origin[0] + prev.width
                    && point[0] + mode.width > origin[0]
                    && point[1] < origin[1] + prev.height
                    && point[1] + mode.height > origin[1]),
            "ambiguous display layout"
        );
        origins.push(point);
        ordered.push(mode);
    }
    Ok(ordered
        .into_iter()
        .zip(origins)
        .map(|(mode, origin)| Output {
            display: Display {
                id: mode.id.to_string(),
                origin,
                width: mode.width,
                height: mode.height,
                primary: mode.primary != 0,
            },
            mode,
        })
        .collect())
}

pub(crate) fn outputs() -> Result<Vec<Output>> {
    let mut modes = [Mode::default(); 64];
    // SAFETY: ch_displays writes at most capacity initialized records.
    let n = unsafe { ch_displays(modes.as_mut_ptr(), modes.len() as u32) };
    ensure!(
        (1..=64).contains(&n),
        "no active macOS display. Sign in to a GUI session"
    );
    arrange(modes[..n as usize].to_vec())
}

/// Active displays, in physical pixels with the primary display at (0, 0).
pub fn displays() -> Result<Vec<Display>> {
    Ok(outputs()?.into_iter().map(|o| o.display).collect())
}

pub(crate) fn quartz_point() -> Result<[f64; 2]> {
    let (mut x, mut y) = (0., 0.);
    // SAFETY: both out parameters live for the call.
    ensure!(
        unsafe { ch_point(&mut x, &mut y) },
        "cannot read the macOS pointer"
    );
    Ok([x, y])
}

pub(crate) fn from_quartz(map: &[Output], p: [f64; 2]) -> Result<&Output> {
    map.iter()
        .find(|o| o.contains(p))
        .context("point outside active displays")
}

pub(crate) fn at_pixel(map: &[Output], p: Point) -> Result<&Output> {
    map.iter()
        .find(|o| o.display.contains(p))
        .context("point outside active displays")
}

/// Return the physical desktop point and the display containing the pointer.
pub fn pointer() -> Result<(Point, Option<Display>)> {
    let map = outputs()?;
    let q = quartz_point()?;
    let o = from_quartz(&map, q)?;
    Ok((o.physical(q), Some(o.display.clone())))
}

pub(super) fn capture_error(status: i32) -> anyhow::Error {
    match status {
        -2 | -3801 => anyhow::anyhow!(
            "allow Screen & System Audio Recording for CyberHand or its terminal in System Settings > Privacy & Security, then reopen it"
        ),
        -3 => anyhow::anyhow!("ScreenCaptureKit timed out"),
        -4 | -6 => anyhow::anyhow!("display changed during capture. Select the display again"),
        _ => anyhow::anyhow!("ScreenCaptureKit could not capture this display (code {status})"),
    }
}

/// A bounded ScreenCaptureKit reader. Reuse the native filter and packed
/// BGRA storage across captures. No stream or timer runs while idle.
pub struct ScreenCapture {
    output: Output,
    region: Region,
    filter: NonNull<c_void>,
    pixels: Vec<u8>,
}

impl Drop for ScreenCapture {
    fn drop(&mut self) {
        // SAFETY: each successful open transfers exactly one retained filter.
        unsafe { ch_macos_capture_close(self.filter.as_ptr()) };
    }
}

impl ScreenCapture {
    /// Ask for macOS screen recording access without starting a capture.
    /// A desktop host can require permission at startup, before it binds
    /// shortcuts or starts a resident service. Read-only CLI commands do
    /// not pass through this check.
    pub fn request_access() -> Result<()> {
        // SAFETY: Quartz checks the calling process and takes no pointers.
        if unsafe { ch_macos_screen_access(true) } {
            Ok(())
        } else {
            Err(capture_error(-2))
        }
    }

    pub fn open() -> Result<Self> {
        Self::for_display(&outputs()?[0].display)
    }
    pub fn for_display(display: &Display) -> Result<Self> {
        Self::for_region(display, display.bounds())
    }
    pub fn for_region(display: &Display, region: Region) -> Result<Self> {
        Self::filtered(display, region, &[], true)
    }
    /// Sample behind owned windows without requesting new permissions.
    /// The host controls when to request access. A background read must
    /// not open another permission dialog or include its own window.
    pub fn behind_windows(display: &Display, region: Region, windows: &[u32]) -> Result<Self> {
        Self::filtered(display, region, windows, false)
    }
    fn filtered(display: &Display, region: Region, exclude: &[u32], prompt: bool) -> Result<Self> {
        display.check_region(region)?;
        let output = outputs()?
            .into_iter()
            .find(|o| &o.display == display)
            .context("display changed")?;
        let mut status = 0;
        // SAFETY: the list and error slot are borrowed synchronously. The
        // returned filter is retained independently of the completion block.
        let filter = NonNull::new(unsafe {
            ch_macos_capture_open(
                output.mode.id,
                exclude.as_ptr(),
                exclude.len(),
                prompt,
                &mut status,
            )
        })
        .ok_or_else(|| capture_error(status))?;
        Ok(Self {
            output,
            region,
            filter,
            pixels: Vec::new(),
        })
    }
    pub fn size(&self) -> Point {
        self.region.size
    }
    pub(super) fn resize(&mut self, region: Region) -> Result<()> {
        self.output.display.check_region(region)?;
        self.region = region;
        Ok(())
    }
    pub fn frame(&mut self) -> Result<&[u8]> {
        self.frame_at(self.region.at)
    }
    pub(super) fn owned_frame(&mut self) -> Result<Vec<u8>> {
        self.frame()?;
        Ok(std::mem::take(&mut self.pixels))
    }
    pub(super) fn frame_at(&mut self, at: Point) -> Result<&[u8]> {
        self.output.verify()?;
        let region = Region { at, ..self.region };
        self.output.display.check_region(region)?;
        let [x, y] = self.output.display.local_point(at)?;
        let [w, h] = region.size.map(|i| i as usize);
        let bytes = w
            .checked_mul(h)
            .and_then(|n| n.checked_mul(4))
            .context("screen size overflow")?;
        self.pixels
            .try_reserve(bytes.saturating_sub(self.pixels.len()))?;
        self.pixels.resize(bytes, 0);
        // SAFETY: positive dimensions and crop were checked against the
        // original display. The bridge copies exactly w*h packed pixels.
        let status = unsafe {
            ch_macos_capture_frame(
                self.filter.as_ptr(),
                &self.output.mode,
                x as usize,
                y as usize,
                w,
                h,
                self.pixels.as_mut_ptr(),
            )
        };
        if status != 0 {
            return Err(capture_error(status));
        }
        self.output.verify()?;
        Ok(&self.pixels)
    }
}

pub(super) type KeyboardTarget = u64;

pub(crate) struct Native {
    map: Vec<Output>,
    pub(super) interrupt: StopSource,
    pub(super) releases: ReleaseErrors,
    held: Cell<Option<Button>>,
    count: Cell<i32>,
    modifiers: Cell<u64>,
    allowed: Cell<bool>,
}

fn state_at(at: Point) -> State {
    let mut state = State {
        at,
        ..State::default()
    };
    // SAFETY: the native bitmap covers keycodes 0 through 127, contained
    // in the shared 256-key bitmap. No character data is read.
    state.buttons = unsafe { ch_input_state(state.keys.as_mut_ptr()) };
    state
}

impl Native {
    pub fn open() -> Result<Self> {
        Ok(Self {
            map: outputs()?,
            interrupt: StopSource::default(),
            releases: ReleaseErrors::default(),
            held: Cell::default(),
            count: Cell::new(1),
            modifiers: Cell::default(),
            allowed: Cell::default(),
        })
    }
    pub fn refresh(&mut self) -> Result<Point> {
        self.map = outputs()?;
        self.allowed.set(false);
        self.point()
    }
    pub fn primary(&self) -> &Display {
        &self.map[0].display
    }
    pub fn find_display(&self, id: &str) -> Result<Option<Display>> {
        Ok(self
            .map
            .iter()
            .find(|o| o.display.id == id)
            .map(|o| o.display.clone()))
    }
    pub fn contains(&self, p: Point) -> bool {
        self.map.iter().any(|o| o.display.contains(p))
    }
    pub fn point(&self) -> Result<Point> {
        let q = quartz_point()?;
        Ok(from_quartz(&self.map, q)?.physical(q))
    }
    pub(super) fn state(&self) -> Result<State> {
        Ok(state_at(self.point()?))
    }
    pub fn verify(&self, display: &Display) -> Result<()> {
        self.map
            .iter()
            .find(|o| &o.display == display)
            .context("display changed")?
            .verify()
    }
    pub(super) fn authorize(&self) -> Result<()> {
        self.interrupt.check()?;
        // A read-only command never reaches this authorization boundary.
        // SAFETY: preflight and request use only the current process.
        if !self.allowed.get() {
            ensure!(
                unsafe { ch_post_allowed() },
                "allow CyberHand or its terminal under System Settings > Privacy & Security > Accessibility, then reopen it"
            );
            self.allowed.set(true);
        }
        Ok(())
    }
    pub(super) fn pointer_window(&self) -> Result<u64> {
        let [x, y] = quartz_point()?;
        // SAFETY: numeric arguments, the bridge copies no titles or pixels.
        Ok(unsafe { ch_window_at(x, y, 0) })
    }
    pub(super) fn stroke_state(&self, display: &Display, source: Option<u64>) -> Result<State> {
        self.verify(display)?;
        if let Some(id) = source {
            // SAFETY: this is a window/PID pair, never a borrowed window pointer.
            ensure!(unsafe { ch_window_live(id) }, "drag source window closed");
        }
        self.state()
    }
    pub(super) fn keyboard_target(&self) -> Result<KeyboardTarget> {
        // SAFETY: the result is a by-value PID and window number.
        let id = unsafe { ch_front_window() };
        ensure!(id != 0, "no frontmost macOS application");
        Ok(id)
    }
    pub fn move_to(&self, at: Point) -> Result<()> {
        self.authorize()?;
        let out = at_pixel(&self.map, at)?;
        out.verify()?;
        let [x, y] = out.quartz(at);
        let (op, b) = self.held.get().map_or((0, Button::Left), |b| (3, b));
        // SAFETY: Button is the validated three-entry bridge index.
        ensure!(
            unsafe { ch_mouse(op, b as u8, 1, x, y, self.modifiers.get()) },
            "cannot move macOS pointer"
        );
        Ok(())
    }
    pub(super) fn second_click(&self) {
        self.count.set(2)
    }
    pub fn button(&self, button: Button, down: bool) -> Result<()> {
        // Release is deliberately independent of cancellation and grants.
        if down {
            self.authorize()?;
        }
        let [x, y] = quartz_point()?;
        let count = if down {
            self.count.get()
        } else {
            self.count.replace(1)
        };
        // SAFETY: arguments are passed by value. The release is emitted at
        // the current location even if the pointer has since been moved.
        ensure!(
            unsafe {
                ch_mouse(
                    if down { 1 } else { 2 },
                    button as u8,
                    count,
                    x,
                    y,
                    self.modifiers.get(),
                )
            },
            "cannot post macOS mouse button"
        );
        self.held.set(down.then_some(button));
        Ok(())
    }
    pub fn wheel(&self, horizontal: bool, delta: i32) -> Result<()> {
        self.authorize()?;
        // SAFETY: the caller splits each wheel gesture into single ticks.
        ensure!(
            unsafe { ch_scroll(horizontal, delta, self.modifiers.get()) },
            "cannot post macOS scroll"
        );
        Ok(())
    }
    pub(super) fn resolve_keys<'a>(&self, names: impl Iterator<Item = &'a str>) -> Result<Vec<u8>> {
        super::resolve_keys(names, virtual_key)
    }
    pub(super) fn key(&self, code: u8, down: bool) -> Result<()> {
        if down {
            self.authorize()?;
        }
        let mask = match code {
            55 => 1 << 20,
            56 => 1 << 17,
            58 => 1 << 19,
            59 => 1 << 18,
            _ => 0,
        };
        let flags = if down {
            self.modifiers.get() | mask
        } else {
            self.modifiers.get() & !mask
        };
        post_key(code, down, flags, &[])?;
        self.modifiers.set(flags);
        Ok(())
    }
    pub(super) async fn type_text(
        &self,
        text: &str,
        expected: State,
        wait: impl AsyncFn(State, KeyboardTarget) -> Result<()>,
    ) -> Result<()> {
        self.authorize()?;
        let target = self.keyboard_target()?;
        for ch in text_chars(text) {
            self.interrupt.check()?;
            let state = self.state()?;
            if !state.matches(&expected) {
                wait(state, self.keyboard_target()?).await?;
            }
            ensure!(self.keyboard_target()? == target, InputError::FocusChanged);
            // Send Unicode directly instead of modifying the clipboard or
            // changing the user's selected keyboard layout. Return and Tab
            // retain their native editing semantics in terminal emulators.
            let mut buf = [0u16; 2];
            let (code, s): (u8, &[u16]) = match ch {
                '\n' => (36, &[]),
                '\t' => (48, &[]),
                _ => (0, ch.encode_utf16(&mut buf)),
            };
            post_key(code, true, 0, s)?;
            post_key(code, false, 0, s)?;
            tokio::task::yield_now().await;
        }
        Ok(())
    }
    pub(super) async fn monitor(&self, stop: &Stop) -> Result<()> {
        monitor_accessibility(stop, self.interrupt.token()).await
    }
}

fn post_key(code: u8, down: bool, flags: u64, text: &[u16]) -> Result<()> {
    // SAFETY: the event copies these UTF-16 code units before returning.
    ensure!(
        unsafe { ch_key(code, down, flags, text.as_ptr(), text.len()) },
        "cannot post macOS key event"
    );
    Ok(())
}

/// Resolve the ANSI hardware positions used by Quartz. Command is the
/// system/super key. Control remains a distinct key for terminal chords.
pub fn virtual_key(name: &str) -> Result<u8> {
    let code = match name {
        "a" => 0,
        "s" => 1,
        "d" => 2,
        "f" => 3,
        "h" => 4,
        "g" => 5,
        "z" => 6,
        "x" => 7,
        "c" => 8,
        "v" => 9,
        "b" => 11,
        "q" => 12,
        "w" => 13,
        "e" => 14,
        "r" => 15,
        "y" => 16,
        "t" => 17,
        "1" => 18,
        "2" => 19,
        "3" => 20,
        "4" => 21,
        "6" => 22,
        "5" => 23,
        "=" => 24,
        "9" => 25,
        "7" => 26,
        "-" => 27,
        "8" => 28,
        "0" => 29,
        "]" => 30,
        "o" => 31,
        "u" => 32,
        "[" => 33,
        "i" => 34,
        "p" => 35,
        "enter" | "return" => 36,
        "l" => 37,
        "j" => 38,
        "'" => 39,
        "k" => 40,
        ";" => 41,
        "\\" => 42,
        "," => 43,
        "/" => 44,
        "n" => 45,
        "m" => 46,
        "." => 47,
        "tab" => 48,
        "space" => 49,
        "backspace" => 51,
        "esc" | "escape" => 53,
        "win" | "super" | "meta" | "cmd" | "command" => 55,
        "shift" => 56,
        "alt" | "option" => 58,
        "ctrl" | "control" => 59,
        "insert" | "help" => 114,
        "home" => 115,
        "pageup" => 116,
        "delete" => 117,
        "end" => 119,
        "pagedown" => 121,
        "left" => 123,
        "right" => 124,
        "down" => 125,
        "up" => 126,
        _ if name.as_bytes() == [96] => 50,
        _ => {
            [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111][usize::from(key_index(name)?)]
        }
    };
    Ok(code)
}

struct Watch {
    sequence: Sequence,
    token: StopToken,
    signal: Option<oneshot::Sender<()>>,
}
extern "C" fn key_event(ptr: *mut c_void, key: u8, down: bool, time: u32, own: bool) {
    // SAFETY: only the tap thread accesses Watch from start through the
    // unregister barrier. The allocation stays pinned in Listener.
    let watch = unsafe { &mut *ptr.cast::<Watch>() };
    if own {
        if !down {
            watch.sequence.release_snapshot(key);
        }
        return;
    }
    if watch.sequence.event(key, down, time) {
        watch.token.trigger();
        if let Some(signal) = watch.signal.take() {
            let _ = signal.send(());
        }
    }
}
struct Listener {
    handle: NonNull<c_void>,
    context: *mut Watch,
}
impl Drop for Listener {
    fn drop(&mut self) {
        // SAFETY: the native call joins delivery before freeing the context.
        unsafe {
            ch_unwatch_keys(self.handle.as_ptr());
            drop(Box::from_raw(self.context));
        }
    }
}

pub(crate) async fn monitor_accessibility(stop: &Stop, token: StopToken) -> Result<()> {
    // Use hardware-only state when seeding a new listener. Synthetic held
    // modifiers from other CyberHand actions must not block the stop chord.
    let mut state = State::default();
    unsafe extern "C" {
        fn ch_held_keys(keys: *mut u8);
    }
    // SAFETY: the bitmap is large enough for all physical keycodes.
    unsafe { ch_held_keys(state.keys.as_mut_ptr()) }
    let sequence = Sequence::new(stop, virtual_key, state)?;
    let (signal, stopped) = oneshot::channel();
    let context = Box::into_raw(Box::new(Watch {
        sequence,
        token,
        signal: Some(signal),
    }));
    // SAFETY: callbacks are serialized. A failed registration has no
    // outstanding callbacks, a successful registration is owned by Drop.
    let handle = NonNull::new(unsafe { ch_watch_keys(context.cast(), key_event) });
    let Some(handle) = handle else {
        unsafe {
            drop(Box::from_raw(context));
        }
        bail!(
            "allow Input Monitoring for CyberHand or its terminal in System Settings > Privacy & Security, then reopen it"
        );
    };
    let _listener = Listener { handle, context };
    stopped.await?;
    Err(Takeover.into())
}

/// Run a synchronous command-line host while servicing native overlay
/// windows on the main thread. Call this once from main. GUI applications
/// with their own AppKit event loop can use CyberHand from a worker directly.
pub fn run_with_appkit<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    unsafe extern "C" {
        fn ch_ui_loop();
        fn ch_ui_done();
        fn ch_is_main() -> bool;
    }
    // SAFETY: a Cocoa host running us on a worker owns the main loop.
    if !unsafe { ch_is_main() } {
        return work();
    }
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            // SAFETY: the stop is queued even if the loop has not yet begun.
            unsafe { ch_ui_done() }
        }
    }
    std::thread::scope(|scope| {
        let worker = scope.spawn(move || {
            let _done = Done;
            work()
        });
        // SAFETY: only the process main thread runs this private CLI loop.
        unsafe { ch_ui_loop() }
        worker
            .join()
            .unwrap_or_else(|e| std::panic::resume_unwind(e))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_dpi_pixel_roundtrips_and_negative_edges() -> Result<()> {
        let base = Mode {
            id: 1,
            primary: 1,
            x: 0.,
            y: 0.,
            w: 1280.,
            h: 800.,
            width: 2560,
            height: 1600,
        };
        let side = Mode {
            id: 2,
            primary: 0,
            x: 1280.,
            y: 0.,
            w: 1920.,
            h: 1080.,
            width: 1920,
            height: 1080,
        };
        let left = Mode {
            id: 3,
            x: -1920.,
            ..side
        };
        let map = arrange(vec![left, side, base])?;
        assert_eq!(at_pixel(&map, [2560, 0])?.mode.id, 2);
        assert_eq!(at_pixel(&map, [-1, 0])?.mode.id, 3);
        for o in map {
            for p in [[0, 0], [1, 1], [o.display.width - 1, o.display.height - 1]] {
                let pixel = o.display.desktop_point(p)?;
                assert_eq!(o.physical(o.quartz(pixel)), pixel);
            }
        }
        Ok(())
    }
}
