//! Select one native protocol at the desktop boundary. Xwayland cannot
//! observe or operate the native windows on a Wayland desktop.
use super::{
    Button, Display, Point, Region, ReleaseErrors, State, StopSource, StopToken, key_index,
    wayland, x11,
};
use crate::config::Stop;
use anyhow::Result;

pub(super) use x11::KeyboardTarget;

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
                None, None,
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
        Self::bound(display, region, None)
    }

    pub(super) fn bound(
        display: &Display,
        region: Region,
        grant: Option<wayland::Grant>,
    ) -> Result<Self> {
        if wayland::active() {
            Ok(Self(Reader::Wayland(Box::new(wayland::Capture::open(
                Some((display, region)),
                grant,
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

// XKB symbols have the same numeric representation on both protocols.
pub(super) fn keysym(ch: char) -> u32 {
    match ch {
        '\n' => 0xff0d,
        '\t' => 0xff09,
        _ if ch as u32 > 255 => 0x01000000 | ch as u32,
        _ => ch as u32,
    }
}

pub(super) fn named_keysym(s: &str) -> Result<u32> {
    Ok(match s {
        "ctrl" | "control" => 0xffe3,
        "alt" => 0xffe9,
        "shift" => 0xffe1,
        "super" | "win" | "meta" => 0xffeb,
        "enter" | "return" => 0xff0d,
        "space" => 32,
        "tab" => 0xff09,
        "esc" | "escape" => 0xff1b,
        "backspace" => 0xff08,
        "delete" => 0xffff,
        "insert" => 0xff63,
        "home" => 0xff50,
        "end" => 0xff57,
        "left" => 0xff51,
        "up" => 0xff52,
        "right" => 0xff53,
        "down" => 0xff54,
        "pageup" => 0xff55,
        "pagedown" => 0xff56,
        _ if s.len() == 1 => u32::from(s.as_bytes()[0]),
        _ => 0xffbe + u32::from(key_index(s)?),
    })
}

// Keep the stop token and cleanup errors with the connection that issued
// the event. A release must still be possible after cancellation.
#[derive(Default)]
pub(crate) struct Controls {
    pub(super) interrupt: StopSource,
    pub(super) releases: ReleaseErrors,
}

pub(crate) enum Native {
    X11(Box<x11::Native>),
    Wayland(Box<wayland::Native>),
}

impl std::ops::Deref for Native {
    type Target = Controls;
    fn deref(&self) -> &Controls {
        match self {
            Self::X11(n) => &n.controls,
            Self::Wayland(n) => &n.controls,
        }
    }
}
impl std::ops::DerefMut for Native {
    fn deref_mut(&mut self) -> &mut Controls {
        match self {
            Self::X11(n) => &mut n.controls,
            Self::Wayland(n) => &mut n.controls,
        }
    }
}

macro_rules! forward {
    ($(fn $method:ident(&self $(,$param:ident:$ty:ty)*) -> $ret:ty;)+) => {
        $(pub(super) fn $method(&self,$($param:$ty),*) -> $ret {
            match self {
                Self::X11(n) => n.$method($($param),*),
                Self::Wayland(n) => n.$method($($param),*),
            }
        })+
    }
}
impl Native {
    pub(super) fn open() -> Result<Self> {
        if wayland::active() {
            Ok(Self::Wayland(Box::new(wayland::Native::open()?)))
        } else {
            Ok(Self::X11(Box::new(x11::Native::open()?)))
        }
    }
    pub(super) fn refresh(&mut self) -> Result<Point> {
        match self {
            Self::X11(n) => n.refresh(),
            Self::Wayland(_) => anyhow::bail!("open a fresh Wayland connection"),
        }
    }
    forward! {
        fn primary(&self) -> &Display;
        fn find_display(&self,id:&str) -> Result<Option<Display>>;
        fn contains(&self,at:Point) -> bool;
        fn verify(&self,display:&Display) -> Result<()>;
        fn point(&self) -> Result<Point>;
        fn state(&self) -> Result<State>;
        fn keyboard_target(&self) -> Result<KeyboardTarget>;
        fn stroke_state(&self,display:&Display,source:Option<u32>) -> Result<State>;
        fn button(&self,button:Button,down:bool) -> Result<()>;
        fn key(&self,key:u8,down:bool) -> Result<()>;
    }
    pub(super) fn move_to(&self, at: Point, selected: Option<&Display>) -> Result<()> {
        match self {
            Self::X11(n) => n.move_to(at),
            Self::Wayland(n) => n.move_to(at, selected),
        }
    }
    pub(super) fn wheel(
        &self,
        horizontal: bool,
        delta: i32,
        selected: Option<&Display>,
    ) -> Result<()> {
        match self {
            Self::X11(n) => n.wheel(horizontal, delta),
            Self::Wayland(n) => n.wheel(horizontal, delta, selected),
        }
    }
    pub(super) fn resolve_keys<'a>(&self, names: impl Iterator<Item = &'a str>) -> Result<Vec<u8>> {
        match self {
            Self::X11(n) => n.resolve_keys(names),
            Self::Wayland(n) => n.resolve_keys(names),
        }
    }
    pub(super) fn publish_hold(&self, keys: &[u8]) -> Result<Option<x11::ActiveHold<'_>>> {
        match self {
            Self::X11(n) => n.publish_hold(keys).map(Some),
            // A Wayland virtual keyboard is a separate device. It does not
            // share the X server's key state or its ownership selections.
            Self::Wayland(_) => Ok(None),
        }
    }
    pub(super) async fn type_text(
        &self,
        text: &str,
        expected: State,
        wait: impl AsyncFn(State, KeyboardTarget) -> Result<()>,
    ) -> Result<()> {
        match self {
            Self::X11(n) => n.type_text(text, expected, wait).await,
            Self::Wayland(n) => n.type_text(text).await,
        }
    }
    pub(super) async fn monitor(&self, stop: &Stop) -> Result<()> {
        match self {
            Self::X11(n) => n.monitor(stop).await,
            Self::Wayland(n) => n.monitor(stop).await,
        }
    }
}

pub(crate) async fn monitor_accessibility(stop: &Stop, token: StopToken) -> Result<()> {
    if wayland::active() {
        wayland::listen(stop, token).await
    } else {
        x11::monitor_accessibility(stop, token).await
    }
}
