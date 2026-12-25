//! Native Wayland clients. Bind by advertised protocol, never by the
//! desktop's branding or the presence of an unrelated Xwayland server.
use super::{Display, Point, Region, StopToken, Takeover};
use anyhow::{Context, Result, bail, ensure};
use rustix::event::{PollFd, PollFlags, poll};
use std::{
    env,
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use tokio::sync::watch;
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop,
    protocol::{wl_callback, wl_output, wl_pointer, wl_registry, wl_seat},
};
use wayland_protocols::{
    ext::{
        image_capture_source::v1::client::{
            ext_image_capture_source_v1::ExtImageCaptureSourceV1 as Source,
            ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1 as Sources,
        },
        image_copy_capture::v1::client::{
            ext_image_copy_capture_cursor_session_v1 as cursor,
            ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1 as CopyManager,
        },
    },
    xdg::xdg_output::zv1::client::{
        zxdg_output_manager_v1::ZxdgOutputManagerV1 as OutputManager, zxdg_output_v1 as xdg,
    },
};

mod annotation;
pub(crate) use annotation::Layer;
mod capture;
mod eis;
mod pipewire;
mod portal;
pub(super) use capture::Capture;
pub(crate) use portal::Session;
mod input;
mod virtual_input;
pub(super) use input::Native;
pub(crate) use input::listen;

/// Whether this process selects native Wayland for desktop operations.
/// This checks session configuration without connecting to a display,
/// prompting for permission or testing individual protocol capabilities.
pub fn active() -> bool {
    match env::var("XDG_SESSION_TYPE").as_deref() {
        Ok("wayland") => true,
        Ok("x11") => false,
        _ => env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()),
    }
}

/// The state of a host's single Wayland authorization request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WaylandStatus {
    /// The compositor or the user has yet to respond.
    Pending,
    /// The compositor exposes native capture and input without a portal.
    Direct,
    /// A portal grant is live. This does not mean a video reader is active.
    Shared,
    /// Permission was denied, revoked or could not be established.
    Unavailable,
}

// An explicit native binding differs from an unbound reader. Losing a
// protocol between a task and its worker must not open another dialog.
#[derive(Clone)]
pub(crate) enum Grant {
    Direct,
    Shared(Arc<Session>),
}

// The grant owns the portal session and any channel bound to it. Held
// input, pointer history, video readers and locks belong to each operation.
enum Decision {
    Pending,
    Ready(Grant),
    Denied,
    Failed(String),
}

struct Request {
    decision: watch::Receiver<Decision>,
    stop: StopToken,
    worker: Option<thread::JoinHandle<()>>,
}

impl Drop for Request {
    fn drop(&mut self) {
        // Closing the host in the middle of Start must also dismiss its
        // dialog. Let the private bus finish Request.Close before exit.
        self.stop.trigger();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// One in-memory screen and input grant for a trusted application instance.
/// Give clones to [crate::Computer::with_wayland_access] for successive
/// requests in this host. Never pass it to an unrelated IPC client.
#[derive(Clone)]
pub struct WaylandAccess(Arc<Request>);

impl WaylandAccess {
    /// Start authorization without blocking the GUI or acquiring the input
    /// lock. Every consumer waits for the same decision. Cancellation,
    /// denial and revocation are final for this handle. Dropping the last
    /// owner and any outstanding readers releases the portal session.
    pub fn request() -> Result<Self> {
        ensure!(active(), "expected a Wayland desktop");
        let (send, decision) = watch::channel(Decision::Pending);
        let stop = StopToken::default();
        let cancelled = stop.clone();
        let worker = thread::Builder::new()
            .name("wayland-consent".into())
            .spawn(move || {
                let result = Self::open(&cancelled);
                send.send_replace(match result {
                    Ok(grant) => Decision::Ready(grant),
                    Err(e) if e.is::<Takeover>() => Decision::Denied,
                    Err(e) => Decision::Failed(format!("{e:#}")),
                });
            })?;
        Ok(Self(Arc::new(Request {
            decision,
            stop,
            worker: Some(worker),
        })))
    }

    fn open(stop: &StopToken) -> Result<Grant> {
        let client = Client::open()?;
        let control = !virtual_input::supported(&client);
        if !control && capture::direct(&client) {
            return Ok(Grant::Direct);
        }
        // A compositor with native virtual input only needs ScreenCast.
        // RemoteDesktop otherwise requests input and the monitor together.
        drop(client);
        stop.check()?;
        Session::open(control, || stop.check().is_err()).map(Grant::Shared)
    }

    /// Inspect the current decision without starting a request or a reader.
    pub fn status(&self) -> WaylandStatus {
        match &*self.0.decision.borrow() {
            Decision::Pending => WaylandStatus::Pending,
            Decision::Ready(Grant::Direct) => WaylandStatus::Direct,
            Decision::Ready(Grant::Shared(s)) if s.check().is_ok() => WaylandStatus::Shared,
            _ => WaylandStatus::Unavailable,
        }
    }

    pub(crate) async fn grant(&self) -> Result<Grant> {
        let mut decision = self.0.decision.clone();
        let result = decision
            .wait_for(|d| !matches!(d, Decision::Pending))
            .await
            .context("Wayland permission worker stopped")?;
        match &*result {
            Decision::Pending => unreachable!(),
            Decision::Ready(grant) => {
                if let Grant::Shared(session) = grant {
                    session.check()?;
                }
                Ok(grant.clone())
            }
            Decision::Denied => Err(Takeover.into()),
            Decision::Failed(error) => bail!("Wayland permission unavailable: {error}"),
        }
    }
}

// Never consume an inherited WAYLAND_SOCKET descriptor or mutate the
// embedding process's environment. Every observer owns its own connection.
fn socket() -> Result<PathBuf> {
    let name = env::var_os("WAYLAND_DISPLAY").unwrap_or_else(|| "wayland-0".into());
    ensure!(!name.is_empty(), "empty WAYLAND_DISPLAY");
    let mut path = PathBuf::from(name);
    if !path.is_absolute() {
        let root =
            PathBuf::from(env::var_os("XDG_RUNTIME_DIR").context("missing XDG_RUNTIME_DIR")?);
        ensure!(root.is_absolute(), "XDG_RUNTIME_DIR must be absolute");
        path = root.join(path);
    }
    Ok(path)
}

#[derive(Default)]
struct Events {
    globals: Vec<(u32, String, u32)>,
    outputs: Vec<Output>,
    seat_caps: u32,
    synced: bool,
    changed: bool,
    live: bool,
    active_window: u32,
    layer: annotation::State,
    frame: capture::Frame,
}

// The logical rectangle belongs to the compositor. Display coordinates
// belong to a physical image. Never use wl_output.scale to infer a fractional
// mapping if xdg-output supplied the compositor's actual rectangle.
struct Output {
    object: wl_output::WlOutput,
    global: u32,
    name: String,
    mode: Point,
    origin: Point,
    logical: Option<Point>,
    scale: i32,
    transform: u32,
    cursor: Option<Point>,
}

impl Output {
    fn pixels(&self) -> Point {
        let [w, h] = self.mode;
        if self.transform & 1 != 0 {
            [h, w]
        } else {
            [w, h]
        }
    }
    fn logical_size(&self) -> Point {
        self.logical
            .unwrap_or_else(|| self.pixels().map(|v| v / self.scale))
    }
}

struct Client {
    connection: Connection,
    registry: wl_registry::WlRegistry,
    queue: EventQueue<Events>,
    events: Events,
    displays: Vec<Display>,
}

impl Client {
    fn open() -> Result<Self> {
        let stream =
            UnixStream::connect(socket()?).context("cannot connect to Wayland compositor")?;
        let connection = Connection::from_socket(stream)?;
        let queue = connection.new_event_queue();
        let registry = connection.display().get_registry(&queue.handle(), ());
        let mut client = Self {
            connection,
            queue,
            registry,
            events: Events::default(),
            displays: Vec::new(),
        };
        client.sync()?;
        let q = client.queue.handle();
        let xdg = client.bind::<OutputManager>(3);
        for (name, interface, version) in &client.events.globals {
            if interface != wl_output::WlOutput::interface().name {
                continue;
            }
            let index = client.events.outputs.len();
            ensure!(index < 128, "too many Wayland outputs");
            let object = client.registry.bind(*name, (*version).min(4), &q, index);
            if let Some(manager) = &xdg {
                manager.get_xdg_output(&object, &q, index);
            }
            client.events.outputs.push(Output {
                object,
                global: *name,
                name: format!("wl-{name}"),
                mode: [0, 0],
                origin: [0, 0],
                logical: None,
                scale: 1,
                transform: 0,
                cursor: None,
            });
        }
        client.sync()?;
        let outputs = &client.events.outputs;
        ensure!(
            !outputs.is_empty() && !client.events.changed,
            "no stable Wayland outputs"
        );
        let primary = outputs.iter().position(|o| o.origin == [0, 0]).unwrap_or(0);
        for (i, output) in outputs.iter().enumerate() {
            let [width, height] = output.pixels();
            ensure!(
                !output.name.is_empty()
                    && output.transform <= 7
                    && output.scale > 0
                    && output.logical_size().iter().all(|&n| n > 0)
                    && outputs[..i].iter().all(|o| o.name != output.name),
                "invalid Wayland output geometry or identity"
            );
            client.displays.push(Display {
                id: output.name.clone(),
                origin: output.origin,
                width,
                height,
                primary: i == primary,
            });
        }
        arrange(&mut client.displays, outputs)?;
        client.events.live = true;
        Ok(client)
    }

    fn global<I: Proxy>(&self) -> Option<(u32, u32)> {
        self.events
            .globals
            .iter()
            .find(|(_, name, _)| name == I::interface().name)
            .map(|&(id, _, v)| (id, v))
    }

    fn bind<I: Proxy + 'static>(&self, version: u32) -> Option<I>
    where
        Events: Dispatch<I, ()>,
    {
        let (id, max) = self.global::<I>()?;
        Some(
            self.registry
                .bind(id, version.min(max), &self.queue.handle(), ()),
        )
    }

    fn index(&self, display: &Display) -> Result<usize> {
        self.displays
            .iter()
            .position(|d| d == display)
            .context("Wayland display changed. Run list-displays again")
    }
    fn primary(&self) -> &Display {
        self.displays.iter().find(|d| d.primary).unwrap()
    }

    // An unresponsive compositor must not pin an input lease, a capture
    // permit or a held button indefinitely. No other thread reads this fd.
    fn wait(&mut self, done: impl Fn(&Events) -> bool) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(2);
        self.queue.flush()?;
        loop {
            self.queue.dispatch_pending(&mut self.events)?;
            ensure!(
                !self.events.changed,
                "Wayland display changed. Run list-displays again"
            );
            if done(&self.events) {
                return Ok(());
            }
            let Some(guard) = self.queue.prepare_read() else {
                continue;
            };
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                bail!("Wayland compositor timed out")
            };
            let mut fds = [PollFd::new(&self.queue, PollFlags::IN)];
            match poll(&mut fds, Some(&left.try_into()?)) {
                Ok(0) => bail!("Wayland compositor timed out"),
                Err(rustix::io::Errno::INTR) => continue,
                result => {
                    result?;
                }
            }
            guard.read()?;
        }
    }

    fn sync(&mut self) -> Result<()> {
        self.events.synced = false;
        self.connection.display().sync(&self.queue.handle(), ());
        self.wait(|e| e.synced)
    }
}

// Preserve logical ordering and gaps while making room for extra pixels
// on scaled outputs. Two disjoint logical intervals must remain disjoint
// even if one is backed by twice as many physical pixels. Anchor the logical
// origin after expansion so a monitor on the left retains negative X.
fn arrange(displays: &mut [Display], outputs: &[Output]) -> Result<()> {
    for axis in 0..2 {
        let mut order = (0..displays.len()).collect::<Vec<_>>();
        order.sort_by_key(|&i| outputs[i].origin[axis]);
        let mut delta = 0i64;
        for (n, &i) in order.iter().enumerate() {
            let start = i64::from(outputs[i].origin[axis]);
            for &j in &order[..n] {
                let end =
                    i64::from(outputs[j].origin[axis]) + i64::from(outputs[j].logical_size()[axis]);
                if end <= start {
                    let physical_end =
                        i64::from(displays[j].origin[axis]) + i64::from(displays[j].size()[axis]);
                    delta = delta.max(physical_end - end);
                }
            }
            displays[i].origin[axis] = (start + delta).try_into()?;
        }
        let offset = displays
            .iter()
            .zip(outputs)
            .find(|(d, _)| d.primary)
            .map(|(d, o)| d.origin[axis] - o.origin[axis])
            .unwrap_or(0);
        for d in displays.iter_mut() {
            d.origin[axis] = d.origin[axis]
                .checked_sub(offset)
                .context("invalid Wayland origin")?;
            d.origin[axis]
                .checked_add(d.size()[axis])
                .context("invalid Wayland extent")?;
        }
    }
    Ok(())
}

impl Dispatch<wl_registry::WlRegistry, ()> for Events {
    fn event(
        s: &mut Self,
        _: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => {
                if s.live && interface == "wl_output" || s.globals.len() >= 4096 {
                    s.changed = true;
                } else {
                    s.globals.push((name, interface, version));
                }
            }
            wl_registry::Event::GlobalRemove { name } => s.globals.retain(|(id, iface, _)| {
                if *id == name && matches!(iface.as_str(), "wl_output" | "wl_seat") {
                    s.changed = true;
                }
                *id != name
            }),
            _ => (),
        }
    }
}
impl Dispatch<wl_callback::WlCallback, ()> for Events {
    fn event(
        s: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        s.synced = true;
    }
}
impl Dispatch<wl_output::WlOutput, usize> for Events {
    fn event(
        s: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        &i: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let o = &mut s.outputs[i];
        let before = (o.mode, o.origin, o.scale, o.transform);
        match event {
            wl_output::Event::Mode {
                flags: WEnum::Value(flags),
                width,
                height,
                ..
            } if flags.contains(wl_output::Mode::Current) => o.mode = [width, height],
            wl_output::Event::Geometry {
                x, y, transform, ..
            } => {
                if o.logical.is_none() {
                    o.origin = [x, y];
                }
                o.transform = transform.into();
            }
            wl_output::Event::Scale { factor } => o.scale = factor,
            wl_output::Event::Name { name } => o.name = name,
            _ => (),
        }
        s.changed |= s.live && before != (o.mode, o.origin, o.scale, o.transform);
    }
}
impl Dispatch<xdg::ZxdgOutputV1, usize> for Events {
    fn event(
        s: &mut Self,
        _: &xdg::ZxdgOutputV1,
        event: xdg::Event,
        &i: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let o = &mut s.outputs[i];
        let before = (o.logical, o.origin);
        match event {
            xdg::Event::LogicalPosition { x, y } => o.origin = [x, y],
            xdg::Event::LogicalSize { width, height } => o.logical = Some([width, height]),
            xdg::Event::Name { name } => o.name = name,
            _ => (),
        }
        s.changed |= s.live && before != (o.logical, o.origin);
    }
}
delegate_noop!(Events: ignore OutputManager);
delegate_noop!(Events: ignore Sources);
delegate_noop!(Events: ignore Source);
delegate_noop!(Events: ignore CopyManager);
impl Dispatch<wl_seat::WlSeat, ()> for Events {
    fn event(
        s: &mut Self,
        _: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities { capabilities } = event {
            s.seat_caps = capabilities.into();
        }
    }
}
delegate_noop!(Events: ignore wl_pointer::WlPointer);

impl Client {
    // A pointer cursor session reports the hotspot in transformed buffer
    // pixels. Never infer a desktop position from the last requested move.
    fn watch_pointer(&mut self) -> Result<()> {
        let seat = self.bind::<wl_seat::WlSeat>(7).context("no Wayland seat")?;
        let sources = self
            .bind::<Sources>(1)
            .context("Wayland cursor metadata unavailable")?;
        let copy = self
            .bind::<CopyManager>(1)
            .context("Wayland cursor metadata unavailable")?;
        let q = self.queue.handle();
        self.sync()?;
        ensure!(
            self.events.seat_caps & wl_seat::Capability::Pointer.bits() != 0,
            "Wayland seat has no pointer"
        );
        let pointer = seat.get_pointer(&q, ());
        for (i, o) in self.events.outputs.iter().enumerate() {
            let source = sources.create_source(&o.object, &q, ());
            copy.create_pointer_cursor_session(&source, &pointer, &q, i);
            source.destroy();
        }
        self.sync()
    }
    fn pointer(&self) -> Result<(Point, usize)> {
        let mut visible = self
            .events
            .outputs
            .iter()
            .enumerate()
            .filter_map(|(i, o)| Some((self.displays[i].desktop_point(o.cursor?).ok()?, i)));
        let location = visible
            .next()
            .context("compositor did not report a visible pointer on a Wayland output")?;
        ensure!(visible.next().is_none(), "ambiguous Wayland pointer output");
        Ok(location)
    }
}

impl Dispatch<cursor::ExtImageCopyCaptureCursorSessionV1, usize> for Events {
    fn event(
        s: &mut Self,
        _: &cursor::ExtImageCopyCaptureCursorSessionV1,
        event: cursor::Event,
        &i: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            cursor::Event::Position { x, y } => s.outputs[i].cursor = Some([x, y]),
            cursor::Event::Leave => s.outputs[i].cursor = None,
            _ => (),
        }
    }
}

pub(super) fn displays() -> Result<Vec<Display>> {
    let mut list = Client::open()?.displays;
    list.sort_by_key(|d| !d.primary);
    Ok(list)
}

pub(super) fn pointer() -> Result<(Point, Option<Display>)> {
    read_pointer(None, || false)
}

// An explicit pointer query may need the same user-approved stream as a
// screenshot. This reader consumes only cursor metadata and exposes no
// keyboard or pointer control. A connected caller can reuse its own grant.
fn read_pointer(
    grant: Option<Grant>,
    cancelled: impl Fn() -> bool,
) -> Result<(Point, Option<Display>)> {
    let mut client = Client::open()?;
    let session = match grant {
        Some(Grant::Shared(session)) => session,
        _ if client.global::<Sources>().is_some() && client.global::<CopyManager>().is_some() => {
            client.watch_pointer()?;
            let (at, index) = client.pointer()?;
            return Ok((at, Some(client.displays[index].clone())));
        }
        // Legacy screencopy can capture a monitor but cannot report the
        // hotspot. An explicit host decision rules out a fallback dialog.
        Some(Grant::Direct) => bail!("Wayland compositor does not expose the pointer position"),
        None => Session::open(false, &cancelled)?,
    };
    ensure!(
        session.metadata,
        "Wayland portal does not expose cursor position"
    );
    for i in 0..client.displays.len() {
        ensure!(!cancelled(), "Wayland pointer query cancelled");
        if session.stream(&client, i).is_err() {
            continue;
        }
        let video = session.video(&client, i, true)?;
        if let Some(at) = video.sample_pointer(true)? {
            client.sync()?;
            session.check()?;
            let display = &client.displays[i];
            if let Ok(point) = display.desktop_point(at) {
                return Ok((point, Some(display.clone())));
            }
        }
    }
    bail!("no visible pointer on the shared Wayland monitors")
}

pub(crate) async fn query_pointer(grant: Option<Grant>) -> Result<(Point, Option<Display>)> {
    let (send, receive) = tokio::sync::oneshot::channel();
    tokio::task::spawn_blocking(move || {
        let result = read_pointer(grant, || send.is_closed());
        let _ = send.send(result);
    });
    receive.await.context("Wayland pointer reader stopped")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Computer, Options, operator::Backend};

    pub(super) fn output(name: &str, global: u32, origin: Point, mode: Point) -> Output {
        // An inert proxy keeps these tests independent of a live desktop.
        let connection = Connection::from_socket(UnixStream::pair().unwrap().0).unwrap();
        Output {
            object: wl_output::WlOutput::inert(connection.backend().downgrade()),
            global,
            name: name.into(),
            origin,
            mode,
            logical: None,
            scale: 1,
            transform: 0,
            cursor: None,
        }
    }

    #[tokio::test]
    async fn cancelling_one_waiter_does_not_restart_or_cancel_consent() {
        let (send, decision) = watch::channel(Decision::Pending);
        let access = WaylandAccess(Arc::new(Request {
            decision,
            stop: StopToken::default(),
            worker: None,
        }));
        assert_eq!(access.status(), WaylandStatus::Pending);
        let first = access.clone();
        tokio::select! {
            biased;
            _ = first.grant() => panic!("operation ran before consent"),
            _ = tokio::task::yield_now() => (),
        }
        drop(first);
        assert!(access.0.stop.check().is_ok());
        let (decision, ()) = tokio::join!(access.grant(), async move {
            send.send_replace(Decision::Denied);
        });
        assert!(matches!(decision, Err(e) if e.is::<Takeover>()));
        assert_eq!(access.status(), WaylandStatus::Unavailable);
        // A new conversation observes the same refusal after the
        // permission worker and every previous waiter have gone away.
        assert!(matches!(access.clone().grant().await, Err(e) if e.is::<Takeover>()));
    }

    #[tokio::test]
    #[ignore = "requires an isolated Wayland desktop with screen and input access"]
    async fn startup_grant_survives_new_controllers() -> Result<()> {
        ensure!(env::var("CYBERHAND_TEST_WAYLAND").as_deref() == Ok("1"));
        let home = tempfile::tempdir()?;
        let access = WaylandAccess::request()?;
        let initial = access.grant().await?;
        for _ in 0..2 {
            let computer = Computer::new(home.path().into())?
                .with_continuous_pointer()
                .with_wayland_access(access.clone());
            let mut options = Options::default();
            let origin = options.resolve()?;
            let mut info = serde_json::json!({});
            let task = computer
                .begin(&options, origin, Default::default(), None, &mut info)
                .await?;
            let Backend::Coordinate(device) = &task.operator.backend else {
                unreachable!()
            };
            // Switching from observation to control and opening a new
            // reader must preserve the exact grant, even across runs.
            let source = device.capture_source().await?;
            device.authorize_input().await?;
            match (&initial, &source.grant, device.wayland().unwrap().grant()) {
                (Grant::Direct, Some(Grant::Direct), None) => {
                    assert_eq!(access.status(), WaylandStatus::Direct);
                }
                (Grant::Shared(a), Some(Grant::Shared(b)), Some(c)) => {
                    assert!(Arc::ptr_eq(a, b) && Arc::ptr_eq(a, &c));
                    assert_eq!(access.status(), WaylandStatus::Shared);
                }
                _ => panic!("desktop authorization changed"),
            }
            assert!(!source.open()?.frame()?.is_empty());
            task.finish(Ok(()), &mut info).await?;
            computer.release_pointer()?;
        }
        Ok(())
    }
}
