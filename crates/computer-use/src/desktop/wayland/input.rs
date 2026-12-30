//! Keep observed cursor state and held input local to a desktop operation,
//! even with a shared grant. Never use Xwayland to confirm a native action.
use super::{
    Client, Display, Events, Grant, Point, Session, capture,
    pipewire::Video,
    virtual_input::{self, Devices},
};
use crate::{
    config::Stop,
    desktop::{
        Button, HeldKeys, InputError, ReleaseErrors, State, StopToken, Takeover,
        linux::{self, Controls, KeyboardTarget},
        resolve_keys, stroke_path, text_chars,
    },
};
use anyhow::{Context, Result, ensure};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    os::fd::{AsFd, OwnedFd},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{Interest, unix::AsyncFd},
    sync::{oneshot, watch},
};
use wayland_client::protocol::wl_seat::{Capability, WlSeat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1 as top, zwlr_foreign_toplevel_manager_v1 as manager,
};

// No surface has global pointer access on core Wayland. The sentinel
// stays internal, outside every selectable rectangle, until the first
// observed or explicitly targeted position. It is never a pointer reply.
const UNKNOWN: Point = [i32::MIN; 2];

// The same desktop pixel can address different local pixels on scaled
// outputs. Keep the explicit display through the translation, and never
// let registry order break a tie for an unscoped desktop coordinate.
fn motion_target(
    displays: &[Display],
    at: Point,
    selected: Option<&Display>,
) -> Result<(usize, Point)> {
    let mut matches = displays
        .iter()
        .enumerate()
        .filter(|&(_, d)| selected.map_or_else(|| d.contains(at), |target| d == target));
    let (index, display) = matches.next().context("outside the Wayland desktop")?;
    ensure!(
        matches.next().is_none(),
        "ambiguous Wayland desktop point. Select a display"
    );
    Ok((index, display.local_point(at)?))
}

// Cursor metadata travels separately from input acknowledgements and can
// coalesce several points of a stroke. Accept a bounded prefix of our own
// recent trajectory, never force the pointer back over an external move.
#[derive(Default)]
struct Motion {
    last: Option<Point>,
    pending: VecDeque<(Point, u32, Instant)>,
    // A movement is evidence for the next action, not a revocation of
    // portal consent. Keep one sample even when the monitor sees it first.
    deviation: Option<Point>,
}

impl Motion {
    fn sent(&mut self, point: Point, tolerance: u32) {
        if self.pending.len() == 64 {
            self.pending.pop_front();
        }
        self.pending.push_back((point, tolerance, Instant::now()));
    }
    fn observe(&mut self, point: Point) {
        if let Some(i) = self
            .pending
            .iter()
            .rposition(|(p, t, _)| p[0].abs_diff(point[0]) <= *t && p[1].abs_diff(point[1]) <= *t)
        {
            self.pending.drain(..=i);
        } else if self.last.is_some_and(|last| last != point)
            || self
                .pending
                .front()
                .is_some_and(|(_, _, time)| time.elapsed() > Duration::from_millis(300))
        {
            self.deviation = Some(point);
            self.pending.clear();
        }
        self.last = Some(point);
    }
}

pub(crate) struct Native {
    pub(in crate::desktop) controls: Controls,
    client: RefCell<Client>,
    displays: Vec<Display>,
    direct: RefCell<Option<Devices>>,
    session: watch::Sender<Option<Grant>>,
    tracking: watch::Sender<Option<(usize, Arc<Video>)>>,
    motion: RefCell<Motion>,
    held: Cell<State>,
}

impl Drop for Native {
    fn drop(&mut self) {
        if let Some(session) = self.grant()
            && let Ok(Some(input)) = session.input()
        {
            input.finish();
        }
    }
}

impl Native {
    pub(in crate::desktop) fn open() -> Result<Self> {
        let mut client = Client::open()?;
        let direct = if virtual_input::supported(&client) {
            client.bind::<manager::ZwlrForeignToplevelManagerV1>(3);
            Some(Devices::new(&client)?)
        } else {
            // A seat advertises device capabilities without a subscription
            // to key events. Read them even on an already authorized seat.
            client.bind::<WlSeat>(7);
            None
        };
        client.sync()?;
        Ok(Self {
            controls: Controls::default(),
            displays: client.displays.clone(),
            client: RefCell::new(client),
            direct: RefCell::new(direct),
            session: watch::channel(None).0,
            tracking: watch::channel(None).0,
            motion: RefCell::default(),
            held: Cell::new(State {
                at: UNKNOWN,
                ..State::default()
            }),
        })
    }

    pub fn grant(&self) -> Option<Arc<Session>> {
        match &*self.session.borrow() {
            Some(Grant::Shared(session)) => Some(session.clone()),
            _ => None,
        }
    }
    pub fn resume(&self, session: Option<Arc<Session>>) -> Result<()> {
        if let Some(s) = &session {
            s.check()?;
        }
        self.session.send_replace(session.map(Grant::Shared));
        Ok(())
    }

    // A grant from a host must cover every operation on this connection.
    // If native protocols disappeared, fail before an action can take the
    // ordinary on-demand path and open another consent dialog.
    pub fn bind(&self, grant: Grant) -> Result<()> {
        let direct = self.direct.borrow().is_some();
        match grant {
            Grant::Shared(s) if s.control != direct => self.resume(Some(s)),
            Grant::Direct if direct && capture::direct(&self.client.borrow()) => {
                self.session.send_replace(Some(Grant::Direct));
                Ok(())
            }
            _ => anyhow::bail!("Wayland desktop capabilities changed. Restart the application"),
        }
    }

    // Never wait for a user-facing permission dialog on the async runtime.
    // If the operation is dropped, the worker dismisses the active request.
    pub async fn authorize(&self, control: bool) -> Result<()> {
        match &*self.session.borrow() {
            Some(Grant::Direct) => return Ok(()),
            Some(Grant::Shared(s)) => {
                s.check()?;
                if !control || s.control {
                    return Ok(());
                }
            }
            None => (),
        }
        if (control && self.direct.borrow().is_some())
            || (!control && capture::direct(&self.client.borrow()))
        {
            return Ok(());
        }
        let (send, receive) = oneshot::channel();
        tokio::task::spawn_blocking(move || {
            let result = Session::open(control, || send.is_closed());
            let _ = send.send(result);
        });
        let grant = receive
            .await
            .context("desktop authorization worker stopped")??;
        self.client.borrow_mut().sync()?;
        self.resume(Some(grant))
    }

    pub(in crate::desktop) fn reader(&self) -> Result<Grant> {
        if let Some(grant) = self.session.borrow().clone() {
            return Ok(grant);
        }
        if capture::direct(&self.client.borrow()) {
            return Ok(Grant::Direct);
        }
        let session = Session::open(false, || false)?;
        self.resume(Some(session.clone()))?;
        Ok(Grant::Shared(session))
    }

    fn portal(&self) -> Result<Arc<Session>> {
        self.grant()
            .filter(|s| s.control)
            .context("no authorized Wayland input session")
    }

    pub(in crate::desktop) fn primary(&self) -> &Display {
        self.displays.iter().find(|d| d.primary).unwrap()
    }
    pub(in crate::desktop) fn find_display(&self, id: &str) -> Result<Option<Display>> {
        self.client.borrow_mut().sync()?;
        Ok(self.displays.iter().find(|d| d.id == id).cloned())
    }
    pub(in crate::desktop) fn contains(&self, at: Point) -> bool {
        self.displays.iter().any(|d| d.contains(at))
    }
    // A portal grant for one screen does not permit hover on another.
    // Unscoped global rectangles can overlap at mixed output scales.
    pub(in crate::desktop) fn single_output(&self) -> bool {
        self.displays.len() == 1
    }
    pub(in crate::desktop) fn verify(&self, display: &Display) -> Result<()> {
        let mut c = self.client.borrow_mut();
        c.sync()?;
        c.index(display)?;
        if let Some(session) = self.grant() {
            session.check()?;
        }
        Ok(())
    }

    pub(in crate::desktop) async fn prepare(&self, pointer: bool, keyboard: bool) -> Result<bool> {
        let added = if let Some(devices) = self.direct.borrow_mut().as_mut() {
            devices.prepare(&mut self.client.borrow_mut(), pointer, keyboard)?
        } else {
            // On a headless seat the first NotifyKeyboardKeysym can
            // create the keyboard and deliver the key in the same turn.
            // Bind the authorized EIS device before sending the first key.
            let session = self.portal()?;
            let empty = keyboard
                && self.client.borrow().events.seat_caps & Capability::Keyboard.bits() == 0;
            let connect = session.needs_eis(&self.client.borrow(), pointer, empty);
            if connect {
                tokio::task::spawn_blocking(move || session.connect_input()).await??;
                self.check()?;
            }
            empty && connect
        };
        if added {
            // wl_display.sync only synchronizes our own connection.
            // Give clients a dispatch cycle to bind the new capability.
            // Normal seats with a mouse and keyboard never wait here.
            tokio::time::sleep(Duration::from_millis(16)).await;
            self.check()?;
        }
        Ok(added)
    }

    fn observed(&self) -> Result<Option<(Point, usize)>> {
        if let Some((i, video)) = &*self.tracking.borrow() {
            video.check()?;
            return Ok(video
                .pointer()
                .and_then(|at| self.displays[*i].desktop_point(at).ok())
                .map(|at| (at, *i)));
        }
        Ok(self.client.borrow().pointer().ok())
    }

    // Cursor metadata belongs to a particular output. Read the initial
    // state before sending motion, so an old sample cannot acknowledge a
    // new target. Keep that stream only for the duration of the task.
    fn track(&self, session: &Session, c: &Client, index: usize, fresh: bool) -> Result<()> {
        if !session.metadata {
            return Ok(());
        }
        if let Some((i, video)) = &*self.tracking.borrow()
            && *i == index
        {
            if fresh {
                video.sample_pointer(true)?;
            }
            return Ok(());
        }
        let video = session.video(c, index, true)?;
        let last = video
            .sample_pointer(fresh)?
            .and_then(|p| self.displays[index].desktop_point(p).ok());
        self.motion.replace(Motion {
            last,
            ..Motion::default()
        });
        self.tracking.send_replace(Some((index, video)));
        Ok(())
    }

    // An untargeted scroll on a selected output needs proof that the
    // pointer is on that display before any wheel events are sent.
    pub(in crate::desktop) fn prepare_scroll(&self, selected: Option<&Display>) -> Result<()> {
        self.check()?;
        if let Some(devices) = self.direct.borrow_mut().as_mut() {
            devices.pointer(&mut self.client.borrow_mut())?;
        } else {
            let session = self.portal()?;
            let c = self.client.borrow();
            if let Some(display) = selected {
                self.track(&session, &c, c.index(display)?, true)?;
            } else if session.metadata && self.tracking.borrow().is_none() {
                for i in 0..self.displays.len() {
                    if session.stream(&c, i).is_ok() {
                        self.track(&session, &c, i, false)?;
                        if self.observed()?.is_some() {
                            break;
                        }
                    }
                }
            }
        }
        self.check()?;
        self.verify_scroll(selected)
    }

    // A wheel event has no output parameter. The pointer can leave
    // between ticks, and overlapping desktop rectangles can contain the
    // same point. Only the current observer can establish the output.
    fn verify_scroll(&self, selected: Option<&Display>) -> Result<()> {
        if let Some(display) = selected {
            ensure!(
                self.observed()?
                    .is_some_and(|(_, i)| self.displays[i] == *display),
                "cannot verify pointer on selected Wayland display. Use scroll --at X Y"
            );
        }
        Ok(())
    }

    pub(in crate::desktop) fn point(&self) -> Result<Point> {
        Ok(self.observed()?.map_or(self.held.get().at, |(at, _)| at))
    }

    // point() may fall back to held.at for virtual seats. Only independent
    // compositor metadata can establish the caller's next comparison.
    pub(in crate::desktop) fn observed_point(&self) -> Option<Point> {
        self.observed().ok().flatten().map(|(at, _)| at)
    }

    pub(in crate::desktop) fn take_deviation(&self) -> Option<Point> {
        self.motion.borrow_mut().deviation.take()
    }

    fn check(&self) -> Result<()> {
        self.controls.interrupt.check()?;
        if let Some(s) = self.grant() {
            s.check()?;
        }
        self.client.borrow_mut().sync()?;
        self.verify_pointer()
    }

    fn verify_pointer(&self) -> Result<()> {
        if let Some((point, _)) = self.observed()? {
            self.motion.borrow_mut().observe(point);
        }
        Ok(())
    }

    // Before pressing at an explicit point wait for the observation
    // channel to catch up, when the compositor supplies cursor metadata.
    pub(in crate::desktop) async fn confirm(&self) -> Result<()> {
        let deadline = Instant::now() + Duration::from_millis(300);
        loop {
            self.check()?;
            let pending = {
                let m = self.motion.borrow();
                m.last.is_some() && !m.pending.is_empty()
            };
            if !pending {
                return Ok(());
            }
            ensure!(Instant::now() < deadline, InputError::PointerUnreachable);
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    pub(in crate::desktop) fn state(&self) -> Result<State> {
        self.check()?;
        let mut state = self.held.get();
        if state.at == UNKNOWN {
            state.at = self.point()?;
        }
        Ok(state)
    }

    pub(in crate::desktop) fn keyboard_target(&self) -> Result<KeyboardTarget> {
        self.check()?;
        Ok((self.client.borrow().events.active_window, 0))
    }

    pub(in crate::desktop) fn stroke_state(
        &self,
        display: &Display,
        source: Option<u32>,
    ) -> Result<State> {
        self.verify(display)?;
        if let Some(window) = source
            && window != 0
        {
            ensure!(
                self.keyboard_target()?.0 == window,
                "Wayland stroke source lost focus"
            );
        }
        self.state()
    }

    // Validate the same timed samples that will be injected. A path with
    // two reachable endpoints can cross an ambiguous output in between.
    // Resolve even a single move before binding a new pointer, since that
    // alone can deliver an enter event to a previously focused surface.
    pub(in crate::desktop) fn validate_path(
        &self,
        path: &[Point],
        duration: u64,
        selected: Option<&Display>,
    ) -> Result<()> {
        if self.displays.len() == 1 {
            return Ok(());
        }
        let direct = self.direct.borrow().is_some();
        let c = self.client.borrow();
        for p in std::iter::once(path[0]).chain(stroke_path(path, duration).map(|(p, _)| p)) {
            let at = selected.map_or(Ok(p), |d| d.desktop_point(p))?;
            let (index, local) = motion_target(&self.displays, at, selected)?;
            if direct {
                virtual_input::logical_position(&c.events.outputs, index, local)?;
            }
        }
        Ok(())
    }

    pub(in crate::desktop) fn move_to(&self, at: Point, selected: Option<&Display>) -> Result<()> {
        self.check()?;
        let (index, local) = motion_target(&self.displays, at, selected)?;
        let display = &self.displays[index];
        let mut c = self.client.borrow_mut();
        if let Some(devices) = self.direct.borrow_mut().as_mut() {
            devices.motion(&mut c, index, local)?;
        } else {
            let session = self.portal()?;
            let stream = session.stream(&c, index)?;
            self.track(&session, &c, index, false)?;
            if let Some(input) = session.input()? {
                let id = stream
                    .mapping
                    .as_deref()
                    .context("display has no EIS mapping")?;
                input.motion(id, local, display.size())?;
            } else {
                let size = c.events.outputs[index].logical_size();
                let coord = |axis: usize| {
                    f64::from(local[axis]) * f64::from(size[axis]) / f64::from(display.size()[axis])
                };
                session.notify("NotifyPointerMotionAbsolute", |p, o| {
                    (p, o, stream.node, coord(0), coord(1))
                })?;
            }
        }
        let output = &c.events.outputs[index];
        let tolerance = (0..2)
            .map(|axis| {
                let physical = output.pixels()[axis] as u32;
                let logical = output.logical_size()[axis] as u32;
                physical.div_ceil(logical).saturating_sub(1)
            })
            .max()
            .unwrap();
        self.motion.borrow_mut().sent(at, tolerance);
        self.held.set(State {
            at,
            ..self.held.get()
        });
        Ok(())
    }

    pub(in crate::desktop) fn button(&self, button: Button, down: bool) -> Result<()> {
        if down {
            self.check()?;
        }
        let code = match button {
            Button::Left => 0x110,
            Button::Right => 0x111,
            Button::Middle => 0x112,
        };
        if let Some(devices) = self.direct.borrow_mut().as_mut() {
            devices.button(&mut self.client.borrow_mut(), code, down)?;
        } else {
            let session = self.portal()?;
            if let Some(input) = session.input()? {
                input.button(code, down)?;
            } else {
                session.notify("NotifyPointerButton", |p, o| {
                    (p, o, code as i32, u32::from(down))
                })?;
            }
        }
        let mut state = self.held.get();
        if down {
            state.buttons |= 1 << button as u8;
        } else {
            state.buttons &= !(1 << button as u8);
        }
        self.held.set(state);
        Ok(())
    }
    pub(in crate::desktop) fn wheel(
        &self,
        horizontal: bool,
        delta: i32,
        selected: Option<&Display>,
    ) -> Result<()> {
        self.check()?;
        self.verify_scroll(selected)?;
        if let Some(devices) = self.direct.borrow_mut().as_mut() {
            devices.wheel(&mut self.client.borrow_mut(), horizontal, delta)
        } else {
            let session = self.portal()?;
            if let Some(input) = session.input()? {
                return input.wheel(horizontal, delta);
            }
            session.notify("NotifyPointerAxisDiscrete", |p, o| {
                (p, o, u32::from(horizontal), delta)
            })
        }
    }

    pub(in crate::desktop) fn resolve_keys<'a>(
        &self,
        names: impl Iterator<Item = &'a str>,
    ) -> Result<Vec<u8>> {
        resolve_keys(names, virtual_input::code)
    }

    pub(in crate::desktop) fn key(&self, key: u8, down: bool) -> Result<()> {
        if down {
            self.check()?;
        }
        let result = if let Some(devices) = self.direct.borrow_mut().as_mut() {
            devices.key(&mut self.client.borrow_mut(), key, down)
        } else {
            let session = self.portal()?;
            if let Some(input) = session.input()? {
                input.key(key, down)
            } else {
                session.notify("NotifyKeyboardKeycode", |p, o| {
                    (p, o, i32::from(key), u32::from(down))
                })
            }
        };
        result.inspect_err(|e| {
            if !down {
                ReleaseErrors::note(&self.controls.releases.key, e)
            }
        })?;
        let mut state = self.held.get();
        state.set_key(key, down);
        self.held.set(state);
        Ok(())
    }

    // The virtual keyboard provides its own symbol map. Portal input
    // uses the user's layout and may acknowledge a missing keysym without
    // typing it. Reject the whole string before any prefix can be sent.
    pub(in crate::desktop) fn validate_text(&self, text: &str) -> Result<()> {
        ensure!(
            self.direct.borrow().is_some() || portal_text(text),
            "Wayland portal text supports printable ASCII, Tab and line breaks only"
        );
        Ok(())
    }

    fn portal_symbol(&self, session: &Session, symbol: u32) -> Result<()> {
        if let Some(input) = session.input()? {
            let (code, shift) = input.stroke(symbol)?;
            let keys = if shift {
                vec![virtual_input::code("shift")?, code]
            } else {
                vec![code]
            };
            HeldKeys::press(keys, |key, down| self.key(key, down))?.release()
        } else {
            let send = |state: u32| {
                session.notify("NotifyKeyboardKeysym", |p, o| (p, o, symbol as i32, state))
            };
            send(1)?;
            send(0).inspect_err(|e| ReleaseErrors::note(&self.controls.releases.key, e))
        }
    }

    pub(in crate::desktop) async fn type_text(&self, text: &str) -> Result<()> {
        let target = self.keyboard_target()?;
        let mut symbols = text_chars(text).map(linux::keysym).peekable();
        while symbols.peek().is_some() {
            let chunk: Vec<_> = symbols.by_ref().take(128).collect();
            let keyboard = self
                .direct
                .borrow()
                .as_ref()
                .map(|d| d.text_keyboard(&self.client.borrow(), &chunk))
                .transpose()?;
            for (index, symbol) in chunk.into_iter().enumerate() {
                ensure!(self.keyboard_target()? == target, InputError::FocusChanged);
                if let Some(k) = &keyboard {
                    k.type_symbol(&mut self.client.borrow_mut(), index)?;
                } else {
                    let session = self.portal()?;
                    self.portal_symbol(&session, symbol)?;
                }
                tokio::task::yield_now().await;
            }
            if let Some(k) = keyboard {
                drop(k);
                self.client.borrow_mut().sync()?;
            }
        }
        Ok(())
    }

    pub(in crate::desktop) async fn monitor(&self, stop: &Stop) -> Result<()> {
        let token = self.controls.interrupt.token();
        validate_stop(stop)?;
        let wayland = readable(
            self.client
                .borrow()
                .connection
                .as_fd()
                .try_clone_to_owned()?,
        )?;
        let mut updates = self.session.subscribe();
        let mut tracking = self.tracking.subscribe();
        let work = async {
            loop {
                let session = updates.borrow_and_update().clone();
                let tracked = tracking.borrow_and_update().clone();
                let remote = async {
                    let Some(Grant::Shared(session)) = session else {
                        return std::future::pending().await;
                    };
                    session.closed().await
                };
                let motion = async {
                    let Some((_, video)) = tracked else {
                        return std::future::pending().await;
                    };
                    let mut positions = video.positions();
                    loop {
                        self.verify_pointer()?;
                        positions.changed().await?;
                    }
                };
                tokio::select! {
                    changed=updates.changed()=>changed?,
                    changed=tracking.changed()=>changed?,
                    ready=wayland.readable()=>{
                        ready?.clear_ready();
                        self.check()?;
                    }
                    result=remote=>return result,
                    result=motion=>return result,
                }
            }
        };
        let result: Result<()> = work.await;
        if result.as_ref().is_err_and(|e| e.is::<Takeover>()) {
            token.trigger();
        }
        result
    }
}

fn portal_text(text: &str) -> bool {
    text.bytes()
        .all(|b| matches!(b, b' '..=b'~' | b'\t' | b'\r' | b'\n'))
}

impl Session {
    // The bus can queue a Closed signal while handling a synchronous
    // reply. Drain it before sleeping, including between IPC requests.
    pub(crate) async fn closed(&self) -> Result<()> {
        let fd = readable(self.socket().try_clone()?)?;
        loop {
            // Subscribe before checking the flag so a concurrent reader
            // cannot consume Closed between the check and the wait.
            let revoked = self.revocation.notified();
            self.check()?;
            tokio::select! {
                _ = revoked => return Err(Takeover.into()),
                ready = fd.readable() => ready?.clear_ready(),
            }
        }
    }
}

// Observe the compositor's focused toplevel where the protocol exists.
// Never request activation or bring a background window forward.
impl Dispatch<manager::ZwlrForeignToplevelManagerV1, ()> for Events {
    fn event(
        _: &mut Self,
        _: &manager::ZwlrForeignToplevelManagerV1,
        _: manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
    wayland_client::event_created_child!(Events, manager::ZwlrForeignToplevelManagerV1, [
        manager::EVT_TOPLEVEL_OPCODE => (top::ZwlrForeignToplevelHandleV1, ()),
    ]);
}
impl Dispatch<top::ZwlrForeignToplevelHandleV1, ()> for Events {
    fn event(
        s: &mut Self,
        handle: &top::ZwlrForeignToplevelHandleV1,
        e: top::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let id = handle.id().protocol_id();
        match e {
            top::Event::State { state } => {
                let active = state
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|v| u32::from_ne_bytes(*v) == top::State::Activated as u32);
                if active {
                    s.active_window = id;
                } else if s.active_window == id {
                    s.active_window = 0;
                }
            }
            top::Event::Closed => {
                if s.active_window == id {
                    s.active_window = 0;
                }
                handle.destroy();
            }
            _ => (),
        }
    }
}

fn readable(fd: OwnedFd) -> std::io::Result<AsyncFd<OwnedFd>> {
    // SAFETY: AsyncFd owns this duplicate, which is never replaced or
    // closed until its readiness registration has been dropped.
    unsafe { AsyncFd::register_with_interest(fd, Interest::READABLE) }.map_err(std::io::Error::from)
}

// Key names must be valid before accepting a task or consuming an
// editor draft, even on a seat that exposes no global key events.
// A sequence may repeat the same key, unlike a simultaneous chord.
fn validate_stop(stop: &Stop) -> Result<()> {
    stop.validate()?;
    for name in &stop.keys {
        virtual_input::code(&name.trim().to_ascii_lowercase()).context("invalid stop key")?;
    }
    Ok(())
}

pub(crate) async fn listen(stop: &Stop, token: StopToken) -> Result<()> {
    validate_stop(stop)?;
    token.check()?;
    let mut c = Client::open()?;
    let fd = readable(c.connection.as_fd().try_clone_to_owned()?)?;
    loop {
        let mut ready = fd.readable().await?;
        c.sync()?;
        ready.clear_ready();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_output_disambiguates_overlapping_desktop_pixels() -> Result<()> {
        use super::super::tests::output;

        let mut a = output("A", 10, [0, 0], [1280, 800]);
        a.scale = 2;
        let b = output("B", 11, [600, 0], [1280, 800]);
        let mut outputs = [a, b];
        for _ in 0..2 {
            let displays = outputs.each_ref().map(|o| Display {
                id: o.name.clone(),
                origin: o.origin,
                width: o.mode[0],
                height: o.mode[1],
                primary: o.name == "A",
            });
            let at = [820, 310];
            assert!(motion_target(&displays, at, None).is_err());
            for (i, display) in displays.iter().enumerate() {
                let (index, local) = motion_target(&displays, at, Some(display))?;
                assert_eq!(index, i);
                let logical = virtual_input::logical_position(&outputs, index, local)?;
                if display.primary {
                    assert_eq!(local, [820, 310]);
                    assert_eq!(logical, [410 * 256, 155 * 256]);
                    // The last half pixel before the shared logical area
                    // is still reachable. Its right neighbor is ambiguous.
                    assert!(virtual_input::logical_position(&outputs, i, [1199, 310]).is_ok());
                    assert!(virtual_input::logical_position(&outputs, i, [1200, 310]).is_err());
                } else {
                    assert_eq!(local, [220, 310]);
                    assert_eq!(logical, [820 * 256, 310 * 256]);
                    assert!(virtual_input::logical_position(&outputs, i, [39, 310]).is_err());
                    assert!(virtual_input::logical_position(&outputs, i, [40, 310]).is_ok());
                    assert!(motion_target(&displays, [10, 10], Some(display)).is_err());
                }
            }
            outputs.reverse();
        }
        Ok(())
    }

    #[test]
    fn portal_text_checks_the_complete_string_before_typing() {
        assert!(portal_text("Hello, World! 123\r\nNext\tline."));
        assert!(portal_text(
            &String::from_utf8((32..=126).collect()).unwrap()
        ));
        for suffix in ["中文", "…", "🙂", "\x1b", "\x7f"] {
            assert!(!portal_text(&format!("{}{suffix}", "a".repeat(129))));
        }
    }

    #[test]
    fn validate_stop_names_before_opening_the_session() {
        let mut stop = Stop::default();
        assert!(validate_stop(&stop).is_ok());
        stop.keys = vec!["F5".into(), "f5".into()];
        assert!(validate_stop(&stop).is_ok());
        stop.keys.push("unknown-key".into());
        assert!(validate_stop(&stop).is_err());
    }

    #[test]
    fn coalesced_motion_cannot_mask_a_later_pointer_change() {
        let mut motion = Motion::default();
        motion.observe([200, 330]);
        for i in 0..200 {
            motion.sent([i, 40], 0);
        }
        // A compositor can skip several points and round to the logical
        // pixel grid. Once consumed, those positions no longer belong to us.
        assert_eq!(motion.pending.len(), 64);
        motion.observe([177, 40]);
        motion.sent([200, 40], 1);
        motion.observe([199, 41]);
        assert!(motion.pending.is_empty());
        assert_eq!(motion.deviation, None);
        motion.observe([177, 40]);
        assert_eq!(motion.deviation.take(), Some([177, 40]));
        motion.observe([177, 40]);
        assert_eq!(motion.deviation, None);
    }
}
