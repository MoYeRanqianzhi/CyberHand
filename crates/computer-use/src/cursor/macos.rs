//! The existing cursor compositor supplies premultiplied RGBA pixels.
//! A non-activating panel owns only the most recent image and the optional
//! motion tap. It never takes focus or participates in hit testing.
use crate::desktop::{
    Point,
    macos::{Output, at_pixel, from_quartz, outputs, quartz_point},
};
use anyhow::{Context, Result, ensure};
use std::{
    cell::Cell,
    ffi::c_void,
    ptr::NonNull,
    time::{Duration, Instant},
};
use tiny_skia::Pixmap;

unsafe extern "C" {
    fn ch_panel_new(annotation: bool) -> *mut c_void;
    fn ch_panel_update(
        panel: *mut c_void,
        x: f64,
        y: f64,
        scale: f64,
        bytes: *const u8,
        w: u32,
        h: u32,
    ) -> bool;
    fn ch_panel_show(panel: *mut c_void, shown: bool, replace: bool) -> bool;
    fn ch_panel_track(panel: *mut c_void, wake: *mut c_void) -> bool;
    fn ch_panel_close(panel: *mut c_void);
    fn ch_wake_new() -> *mut c_void;
    fn ch_wake_signal(wake: *mut c_void);
    fn ch_wake_wait(wake: *mut c_void, ns: i64);
    fn ch_wake_close(wake: *mut c_void);
}

const LOOP: &str = "macOS overlay needs a running AppKit main loop. Use desktop::run_with_appkit in a command-line host";

pub(crate) struct Wake(NonNull<c_void>);
// SAFETY: the native wake handle contains only an atomic flag and a
// dispatch semaphore. The panel retains its own reference while subscribed.
unsafe impl Send for Wake {}
unsafe impl Sync for Wake {}
impl Wake {
    pub fn new() -> Result<Self> {
        // SAFETY: returns a new retained object or null on allocation failure.
        Ok(Self(
            NonNull::new(unsafe { ch_wake_new() }).context("cannot create cursor wake event")?,
        ))
    }
    pub fn notify(&self) {
        // SAFETY: shared access is supported by the native semaphore.
        unsafe { ch_wake_signal(self.0.as_ptr()) }
    }
}
impl Drop for Wake {
    fn drop(&mut self) {
        // SAFETY: release the single reference acquired by new().
        unsafe { ch_wake_close(self.0.as_ptr()) }
    }
}

pub(crate) struct Image(Pixmap);
impl Image {
    pub fn bytes(&self) -> usize {
        self.0.data().len()
    }
}

pub(crate) struct Window {
    panel: NonNull<c_void>,
    map: Vec<Output>,
    output: Cell<usize>,
    annotation: bool,
    track: bool,
    subscribed: *mut c_void,
    pub scale: f32,
}

impl Window {
    pub fn new(_animated: bool) -> Result<Self> {
        Self::open(false)
    }
    pub fn annotation() -> Result<Self> {
        Self::open(true)
    }
    fn open(annotation: bool) -> Result<Self> {
        let map = outputs()?;
        // SAFETY: the panel is owned by this worker but AppKit operations
        // are always marshalled to the process main thread by the bridge.
        let panel = NonNull::new(unsafe { ch_panel_new(annotation) }).context(LOOP)?;
        Ok(Self {
            panel,
            map,
            output: Cell::new(0),
            annotation,
            track: false,
            subscribed: std::ptr::null_mut(),
            scale: 1.,
        })
    }
    pub fn alpha(&self) -> bool {
        true
    }
    pub fn pump(&self) {}
    pub fn current(&mut self) -> Result<bool> {
        self.map = outputs()?;
        self.output.set(0);
        Ok(true)
    }
    pub fn point(&mut self, _connected: bool, refresh: bool) -> Result<Point> {
        let q = quartz_point()?;
        if refresh || from_quartz(&self.map, q).is_err() {
            self.current()?;
        }
        Ok(from_quartz(&self.map, q)?.physical(q))
    }
    pub fn edge(&self) -> Point {
        let d = &self.map[self.output.get()].display;
        [d.origin[0] + d.width, d.origin[1] + d.height]
    }
    pub fn layout(&mut self, at: Point, refresh: bool) -> Result<bool> {
        let previous = (self.edge(), self.scale);
        if refresh && !self.track {
            self.current()?;
        }
        self.bind(at)?;
        self.scale = self.map[self.output.get()].scale()[0] as f32;
        Ok(previous != (self.edge(), self.scale))
    }
    fn bind(&self, at: Point) -> Result<()> {
        let o = at_pixel(&self.map, at)?;
        self.output.set(
            self.map
                .iter()
                .position(|v| v.display.id == o.display.id)
                .unwrap(),
        );
        Ok(())
    }
    fn update(&self, pixels: Option<&Pixmap>, at: Point) -> Result<()> {
        if self.annotation {
            self.bind(at)?;
        }
        // A flipped badge can extend beyond the edge. Its *hotspot*,
        // not the top-left corner of the image, determines its monitor.
        let output = &self.map[self.output.get()];
        let [x, y] = output.quartz(at);
        let (bytes, w, h) = pixels.map_or((std::ptr::null(), 0, 0), |p| {
            (p.data().as_ptr(), p.width(), p.height())
        });
        // SAFETY: update copies the image before returning. A null pointer
        // means reposition only and does not change the panel's contents.
        ensure!(
            unsafe { ch_panel_update(self.panel.as_ptr(), x, y, output.scale()[0], bytes, w, h) },
            LOOP
        );
        Ok(())
    }
    pub fn reposition(&self, at: Point) -> Result<()> {
        self.update(None, at)
    }
    pub fn upload(&self, pixels: Pixmap, at: Point) -> Result<Image> {
        self.update(Some(&pixels), at)?;
        Ok(Image(pixels))
    }
    pub fn paint(&self, image: &Image, at: Point) -> Result<()> {
        self.update(Some(&image.0), at)
    }
    pub fn reveal(&mut self, follow: bool) -> Result<()> {
        // SAFETY: only a physical cursor may temporarily replace the pointer.
        ensure!(
            unsafe { ch_panel_show(self.panel.as_ptr(), true, follow && !self.annotation) },
            LOOP
        );
        Ok(())
    }
    pub fn hide(&mut self, _capture: bool) -> Result<()> {
        // SAFETY: order out and restore the pointer before acknowledging.
        ensure!(
            unsafe { ch_panel_show(self.panel.as_ptr(), false, false) },
            LOOP
        );
        Ok(())
    }
    pub fn park(&mut self) -> Result<()> {
        self.track(false)?;
        self.hide(false)
    }
    pub fn track(&mut self, enabled: bool) -> Result<()> {
        self.track = enabled;
        if !enabled && !self.subscribed.is_null() {
            // SAFETY: a null wake handle removes the subscription.
            ensure!(
                unsafe { ch_panel_track(self.panel.as_ptr(), std::ptr::null_mut()) },
                LOOP
            );
            self.subscribed = std::ptr::null_mut();
        }
        Ok(())
    }
    pub fn wait(&mut self, wake: &Wake, deadline: Option<Instant>) -> Result<()> {
        let mut delay = deadline.map(|t| t.saturating_duration_since(Instant::now()));
        if self.track && self.subscribed != wake.0.as_ptr() {
            // SAFETY: the panel retains the wake handle across tap delivery.
            if unsafe { ch_panel_track(self.panel.as_ptr(), wake.0.as_ptr()) } {
                self.subscribed = wake.0.as_ptr();
            } else {
                // Without a motion tap, bound the time a visible pointer
                // can lag. Hidden and annotation panels still sleep deeply.
                let interval = Duration::from_millis(16);
                delay = Some(delay.map_or(interval, |t| t.min(interval)));
            }
        }
        let ns = delay.map_or(-1, |d| d.as_nanos().min(i64::MAX as u128) as i64);
        // SAFETY: Wake outlives the synchronous dispatch wait.
        unsafe { ch_wake_wait(wake.0.as_ptr(), ns) };
        Ok(())
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: the native owner unregisters motion and balances every
        // successful hide even when the worker exits on a rendering error.
        unsafe { ch_panel_close(self.panel.as_ptr()) }
    }
}
