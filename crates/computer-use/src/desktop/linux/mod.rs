//! Select one native protocol at the desktop boundary. Xwayland cannot
//! observe or operate the native windows on a Wayland desktop.
use super::{Display, Point, Region, wayland, x11};
use anyhow::Result;

pub(super) use x11::KeyboardTarget;
pub(crate) use x11::{Native, monitor_accessibility};

/// List monitors in physical desktop pixels, primary first.
pub fn displays() -> Result<Vec<Display>> {
    Observer::default().displays()
}

/// Read the compositor's current pointer hotspot, in desktop pixels.
pub fn pointer() -> Result<(Point, Option<Display>)> {
    Observer::default().pointer()
}

#[derive(Default)]
pub(crate) struct Observer(x11::Observer);
impl Observer {
    pub fn displays(&mut self) -> Result<Vec<Display>> {
        if wayland::active() {
            wayland::displays()
        } else {
            self.0.displays()
        }
    }
    pub fn pointer(&mut self) -> Result<(Point, Option<Display>)> {
        if wayland::active() {
            wayland::pointer()
        } else {
            self.0.pointer()
        }
    }
}

enum Reader {
    X11(Box<x11::ScreenCapture>),
    Wayland(Box<wayland::Capture>),
}

/// A read-only stream bound to one output. Reuse it for consecutive
/// frames. A layout change invalidates the binding instead of capturing a
/// different monitor or silently changing the dimensions.
pub struct ScreenCapture(Reader);

impl ScreenCapture {
    /// Read the primary output without reserving physical input.
    pub fn open() -> Result<Self> {
        if wayland::active() {
            Ok(Self(Reader::Wayland(Box::new(wayland::Capture::open(
                None,
            )?))))
        } else {
            Ok(Self(Reader::X11(Box::new(x11::ScreenCapture::open()?))))
        }
    }
    /// Bind to a monitor previously returned by [displays].
    pub fn for_display(display: &Display) -> Result<Self> {
        Self::for_region(display, display.bounds())
    }
    /// The rectangle is in physical desktop pixels, including its origin.
    pub fn for_region(display: &Display, region: Region) -> Result<Self> {
        if wayland::active() {
            Ok(Self(Reader::Wayland(Box::new(wayland::Capture::open(
                Some((display, region)),
            )?))))
        } else {
            Ok(Self(Reader::X11(Box::new(x11::ScreenCapture::for_region(
                display, region,
            )?))))
        }
    }
    /// Width and height of each tightly packed BGRA frame.
    pub fn size(&self) -> Point {
        match &self.0 {
            Reader::X11(c) => c.size(),
            Reader::Wayland(c) => c.size(),
        }
    }
    pub(super) fn resize(&mut self, region: Region) -> Result<()> {
        match &mut self.0 {
            Reader::X11(c) => c.resize(region),
            Reader::Wayland(c) => c.resize(region),
        }
    }
    /// The borrowed pixels are valid until the next capture.
    pub fn frame(&mut self) -> Result<&[u8]> {
        match &mut self.0 {
            Reader::X11(c) => c.frame(),
            Reader::Wayland(c) => c.frame(),
        }
    }
    pub(super) fn owned_frame(&mut self) -> Result<Vec<u8>> {
        match &mut self.0 {
            Reader::X11(c) => c.owned_frame(),
            Reader::Wayland(c) => Ok(c.frame()?.to_vec()),
        }
    }
    pub(super) fn frame_at(&mut self, at: Point) -> Result<&[u8]> {
        match &mut self.0 {
            Reader::X11(c) => c.frame_at(at),
            Reader::Wayland(c) => c.frame_at(at),
        }
    }
}
