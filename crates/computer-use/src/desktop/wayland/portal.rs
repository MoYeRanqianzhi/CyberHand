//! ScreenCast and RemoteDesktop share one authorized session, never a
//! persistent permission or the unrestricted system PipeWire connection.
use super::{Client, Output, Point, eis, pipewire::Video};
use crate::desktop::Takeover;
use anyhow::{Context, Result, bail, ensure};
use dbus::{
    Message, MessageType, Path,
    arg::{AppendAll, ArgType, PropMap, RefArg, Variant, prop_cast},
    blocking::{SyncConnection, stdintf::org_freedesktop_dbus::Properties},
    channel::Channel,
};
use std::{
    env,
    os::fd::{BorrowedFd, OwnedFd},
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const NAME: &str = "org.freedesktop.portal.Desktop";
const OBJECT: &str = "/org/freedesktop/portal/desktop";
const CAST: &str = "org.freedesktop.portal.ScreenCast";
const REMOTE: &str = "org.freedesktop.portal.RemoteDesktop";
const REQUEST: &str = "org.freedesktop.portal.Request";
const SESSION: &str = "org.freedesktop.portal.Session";
const CALL: Duration = Duration::from_secs(3);
const DIALOG: Duration = Duration::from_secs(120);

fn option(options: &mut PropMap, name: &str, value: impl RefArg + 'static) {
    options.insert(name.into(), Variant(Box::new(value)));
}

fn token() -> String {
    format!("cyberhand_{}", uuid::Uuid::new_v4().simple())
}

// Pin the service owner throughout the exchange. The request path is
// unique per connection and operation. Responses may have arrived in
// libdbus's queue before the method reply is returned.
struct Bus {
    connection: SyncConnection,
    owner: String,
    socket: OwnedFd,
}
impl Bus {
    fn open() -> Result<Self> {
        let address = env::var("DBUS_SESSION_BUS_ADDRESS")
            .or_else(|_| env::var("XDG_RUNTIME_DIR").map(|p| format!("unix:path={p}/bus")))
            .context("Wayland portal requires a desktop session bus")?;
        ensure!(
            !address.contains([';', '\0'])
                && (address.starts_with("unix:path=") || address.starts_with("unix:abstract=")),
            "expected a local desktop D-Bus socket"
        );
        let mut channel = Channel::open_private(&address)?;
        channel.register()?;
        channel.set_watch_enabled(true);
        // SAFETY: the private channel is registered and still local. A
        // duplicate keeps the readiness registration valid even if libdbus
        // closes its original socket on a server disconnect.
        let socket = unsafe { BorrowedFd::borrow_raw(channel.watch().fd) }.try_clone_to_owned()?;
        let connection = SyncConnection::from(channel);
        // Reading the version activates the system portal if necessary.
        let _: u32 = connection
            .with_proxy(NAME, OBJECT, CALL)
            .get(CAST, "version")
            .context("desktop screen cast portal unavailable")?;
        let (owner,): (String,) = connection
            .with_proxy("org.freedesktop.DBus", "/org/freedesktop/DBus", CALL)
            .method_call("org.freedesktop.DBus", "GetNameOwner", (NAME,))?;
        for interface in [REQUEST, SESSION] {
            connection.add_match_no_cb(&format!(
                "type='signal',sender='{owner}',interface='{interface}'"
            ))?;
        }
        connection.add_match_no_cb(&format!("type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='{NAME}'"))?;
        Ok(Self {
            connection,
            owner,
            socket,
        })
    }

    fn proxy(&self) -> dbus::blocking::Proxy<'_, &SyncConnection> {
        self.connection
            .with_proxy(self.owner.as_str(), OBJECT, CALL)
    }

    fn signal(&self, m: &Message, path: &Path<'_>, interface: &str, member: &str) -> bool {
        m.msg_type() == MessageType::Signal
            && m.sender().as_deref() == Some(self.owner.as_str())
            && m.path().as_ref() == Some(path)
            && m.interface().as_deref() == Some(interface)
            && m.member().as_deref() == Some(member)
    }

    fn lost(&self, m: &Message) -> bool {
        m.sender().as_deref() == Some("org.freedesktop.DBus")
            && m.member().as_deref() == Some("NameOwnerChanged")
            && m.read3::<String, String, String>()
                .is_ok_and(|(name, old, _)| name == NAME && old == self.owner)
    }

    fn request<A: AppendAll>(
        &self,
        interface: &str,
        method: &str,
        mut options: PropMap,
        args: impl FnOnce(PropMap) -> A,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Message> {
        ensure!(!cancelled(), "desktop permission request cancelled");
        option(&mut options, "handle_token", token());
        let (path,): (Path<'static>,) = self
            .proxy()
            .method_call(interface, method, args(options))
            .with_context(|| format!("Wayland {interface}.{method}"))?;
        let end = Instant::now() + DIALOG;
        loop {
            if cancelled() || Instant::now() >= end {
                let _: Result<(), _> = self
                    .connection
                    .with_proxy(self.owner.as_str(), path, CALL)
                    .method_call(REQUEST, "Close", ());
                bail!("Wayland permission request cancelled or timed out");
            }
            let Some(m) = self
                .connection
                .channel()
                .blocking_pop_message(Duration::from_millis(125))?
            else {
                continue;
            };
            ensure!(
                !self.lost(&m),
                "desktop portal restarted during authorization"
            );
            if self.signal(&m, &path, REQUEST, "Response") {
                return match m.read1::<u32>()? {
                    0 => Ok(m),
                    // A cancelled prompt is an explicit user stop. Do
                    // not open another dialog for a buffered action.
                    1 => Err(Takeover.into()),
                    _ => bail!("Wayland desktop permission denied for {method}"),
                };
            }
        }
    }
}

#[derive(Debug)]
pub(super) struct Stream {
    pub node: u32,
    pub serial: Option<u64>,
    pub mapping: Option<String>,
    output: String,
    global: u32,
    origin: Point,
    logical: Point,
    pixels: Point,
    transform: u32,
}

// Portal positions refer to the logical layout at Start. Use that layout
// exactly once. The EIS mapping ID is opaque and need not be a connector
// name, and neither enumeration order nor resolution identifies a monitor.
fn shared_output(
    outputs: &[Output],
    origin: Option<Point>,
    size: Option<Point>,
) -> Result<&Output> {
    ensure!(
        origin.is_some() || outputs.len() == 1,
        "missing portal monitor position"
    );
    let mut matches = outputs.iter().filter(|o| {
        origin.is_none_or(|p| p == o.origin) && size.is_none_or(|s| s == o.logical_size())
    });
    let output = matches
        .next()
        .context("portal monitor does not match the Wayland layout")?;
    ensure!(
        matches.next().is_none(),
        "ambiguous portal monitor position"
    );
    Ok(output)
}

fn stream_for<'a>(streams: &'a [Stream], output: &Output) -> Result<&'a Stream> {
    let stream = streams
        .iter()
        .find(|s| s.output == output.name)
        .context("selected Wayland monitor was not shared")?;
    // A connector name can be reused after hotplug. A registry global
    // identifies the advertised output across connections to this
    // compositor, unlike the connection-local wl_output object ID.
    // PipeWire node numbers can also be recycled if a layout change
    // destroys the producer. Only a serial can pin a moved stream.
    ensure!(
        stream.global == output.global
            && stream.pixels == output.pixels()
            && stream.logical == output.logical_size()
            && stream.transform == output.transform
            && (stream.origin == output.origin || stream.serial.is_some()),
        "shared Wayland monitor changed. Share the display again"
    );
    Ok(stream)
}

// DBus represents the streams as a nested array inside a variant. Decode
// that variant with its actual signature rather than relying on the crate's
// dynamically chosen representation of structs and empty dictionaries.
fn streams(reply: &Message, outputs: &[Output]) -> Result<Vec<Stream>> {
    let mut args = reply.iter_init();
    args.next();
    let mut entries = args
        .recurse(ArgType::Array)
        .context("missing portal response values")?;
    while let Some(mut entry) = entries.recurse(ArgType::DictEntry) {
        if entry.read::<&str>()? == "streams" {
            let values = entry.read::<Variant<Vec<(u32, PropMap)>>>()?.0;
            ensure!(
                (1..=128).contains(&values.len()),
                "no monitor shared with CyberHand"
            );
            let shared = values
                .into_iter()
                .map(|(node, props)| {
                    ensure!(
                        prop_cast::<u32>(&props, "source_type").is_none_or(|t| *t == 1),
                        "expected a monitor stream"
                    );
                    let pair = |key: &str| -> Result<Option<Point>> {
                        let Some(value) = props.get(key) else {
                            return Ok(None);
                        };
                        let mut values = value.0.as_iter().context("invalid portal coordinates")?;
                        let mut number = || {
                            values
                                .next()
                                .and_then(RefArg::as_i64)
                                .and_then(|v| v.try_into().ok())
                                .context("invalid portal coordinate")
                        };
                        Ok(Some([number()?, number()?]))
                    };
                    let output = shared_output(outputs, pair("position")?, pair("size")?)?;
                    Ok(Stream {
                        node,
                        serial: prop_cast::<u64>(&props, "pipewire-serial").copied(),
                        output: output.name.clone(),
                        global: output.global,
                        origin: output.origin,
                        logical: output.logical_size(),
                        pixels: output.pixels(),
                        transform: output.transform,
                        mapping: prop_cast::<String>(&props, "mapping_id")
                            .filter(|id| !id.is_empty())
                            .cloned(),
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            for (i, stream) in shared.iter().enumerate() {
                // Capture, legacy absolute motion and EIS identify a
                // target by different keys. None may alias another screen.
                ensure!(
                    shared[..i].iter().all(|s| {
                        s.global != stream.global
                            && s.node != stream.node
                            && (s.serial.is_none() || s.serial != stream.serial)
                            && (s.mapping.is_none() || s.mapping != stream.mapping)
                    }),
                    "ambiguous portal screen selection"
                );
            }
            return Ok(shared);
        }
        if !entries.next() {
            break;
        }
    }
    bail!("portal did not return monitor streams")
}

pub(crate) struct Session {
    bus: Bus,
    path: Path<'static>,
    revoked: AtomicBool,
    pub(super) revocation: Arc<tokio::sync::Notify>,
    input: OnceLock<Result<eis::Input, String>>,
    streams: Vec<Stream>,
    pub control: bool,
    pub metadata: bool,
    videos: Mutex<std::collections::HashMap<u32, Weak<Video>>>,
}

impl Session {
    pub fn open(control: bool, cancelled: impl Fn() -> bool) -> Result<Arc<Self>> {
        let bus = Bus::open()?;
        let interface = if control { REMOTE } else { CAST };
        let mut opts = PropMap::new();
        option(&mut opts, "session_handle_token", token());
        let response = bus.request(interface, "CreateSession", opts, |o| (o,), &cancelled)?;
        let (_, props): (u32, PropMap) = response.read2()?;
        let session = props
            .get("session_handle")
            .and_then(|v| v.0.as_str())
            .context("portal returned no session handle")?;
        let path = Path::new(session.to_owned()).map_err(anyhow::Error::msg)?;
        // CreateSession already allocated a resource. Keep Close armed
        // while selecting devices and sources, including user cancellation
        // of the final dialog or a failure to parse the returned streams.
        let mut session = Self {
            bus,
            path,
            streams: Vec::new(),
            control,
            metadata: false,
            videos: Mutex::default(),
            revoked: AtomicBool::new(false),
            revocation: Default::default(),
            input: OnceLock::new(),
        };
        let bus = &session.bus;
        let path = &session.path;
        if control {
            let mut input = PropMap::new();
            option(&mut input, "types", 3u32);
            bus.request(REMOTE, "SelectDevices", input, |o| (path, o), &cancelled)?;
        }
        let modes: u32 = bus.proxy().get(CAST, "AvailableCursorModes").unwrap_or(1);
        let metadata = modes & 4 != 0;
        let mut screen = PropMap::new();
        option(&mut screen, "types", 1u32);
        option(&mut screen, "multiple", true);
        option(&mut screen, "cursor_mode", if metadata { 4u32 } else { 1 });
        bus.request(CAST, "SelectSources", screen, |o| (path, o), &cancelled)?;
        // Keep a registry subscription across the dialog. A fresh
        // snapshot taken after Start could already show the next layout.
        // Reject a concurrent reconfiguration before publishing the grant.
        let mut desktop = Client::open()?;
        let reply = bus.request(
            interface,
            "Start",
            PropMap::new(),
            |o| (path, "", o),
            &cancelled,
        )?;
        if control {
            let (_, properties): (u32, PropMap) = reply.read2()?;
            ensure!(
                prop_cast::<u32>(&properties, "devices").is_some_and(|n| n & 3 == 3),
                "desktop did not grant both keyboard and pointer control"
            );
        }
        desktop.sync()?;
        session.streams = streams(&reply, &desktop.events.outputs)?;
        session.metadata = metadata;
        session.check()?;
        Ok(Arc::new(session))
    }

    pub(super) fn stream(&self, client: &Client, index: usize) -> Result<&Stream> {
        stream_for(&self.streams, &client.events.outputs[index])
    }

    // Sharing lives only inside the grant. When the last reader drops,
    // no idle video client keeps the compositor producing frames.
    pub(super) fn video(
        &self,
        client: &Client,
        index: usize,
        cursor_only: bool,
    ) -> Result<Arc<Video>> {
        self.check()?;
        let stream = self.stream(client, index)?;
        let mut videos = self.videos.lock().unwrap();
        if let Some(reader) = videos.get(&stream.node).and_then(Weak::upgrade) {
            return Ok(reader);
        }
        let reader = Arc::new(Video::open(
            self.pipewire()?,
            stream,
            client.displays[index].size(),
            cursor_only,
        )?);
        // A full stream can also serve a pointer observer, but never
        // present a metadata-only connection as an image source.
        if !cursor_only {
            videos.insert(stream.node, Arc::downgrade(&reader));
        }
        Ok(reader)
    }

    // RemoteDesktop can deliver a move before PipeWire publishes the
    // leave on the old monitor. A reader shared across controllers may
    // already have a frame, so waiting for its first frame is no barrier.
    // Discard conflicting observations immediately. Only the compositor
    // can report a new position, including on the destination itself.
    pub(super) fn moved_to(&self, stream: &Stream) {
        for (&node, video) in self.videos.lock().unwrap().iter() {
            if node != stream.node
                && let Some(video) = video.upgrade()
            {
                video.forget_pointer();
            }
        }
    }

    fn pipewire(&self) -> Result<OwnedFd> {
        self.check()?;
        let (fd,): (OwnedFd,) = self.bus.proxy().method_call(
            CAST,
            "OpenPipeWireRemote",
            (&self.path, PropMap::new()),
        )?;
        Ok(fd)
    }

    pub(super) fn socket(&self) -> &OwnedFd {
        &self.bus.socket
    }

    // Legacy absolute motion may be checked against logical portal
    // bounds but interpreted as video pixels by the compositor. A new
    // keyboard also needs EIS on an empty seat. Both changes retire all
    // D-Bus input, so keep the pointer usable by requiring a mapping ID.
    pub(super) fn needs_eis(&self, client: &Client, pointer: bool, new_keyboard: bool) -> bool {
        self.control
            && self.input.get().is_none()
            && client.events.outputs.iter().enumerate().any(|(i, o)| {
                (new_keyboard || (pointer && o.pixels() != o.logical_size()))
                    && self.stream(client, i).is_ok_and(|s| s.mapping.is_some())
            })
    }

    pub(super) fn connect_input(&self) -> Result<()> {
        self.input.get_or_init(|| {
            let open = || -> Result<eis::Input> {
                self.check()?;
                let (fd,): (OwnedFd,) = self.bus.proxy().method_call(
                    REMOTE,
                    "ConnectToEIS",
                    (&self.path, PropMap::new()),
                )?;
                eis::Input::open(fd, self.revocation.clone())
            };
            open().map_err(|e| format!("{e:#}"))
        });
        self.input().map(|_| ())
    }

    pub(super) fn input(&self) -> Result<Option<&eis::Input>> {
        match self.input.get() {
            None => Ok(None),
            Some(Ok(input)) => Ok(Some(input)),
            Some(Err(e)) => bail!("Wayland input unavailable: {e}"),
        }
    }

    // A status query, a capture thread and an input monitor can read
    // the same private bus. Exactly one of them consumes the signal, so
    // also wake observers whose socket may no longer look readable.
    fn revoke(&self) -> anyhow::Error {
        if !self.revoked.swap(true, Ordering::AcqRel) {
            self.revocation.notify_waiters();
        }
        Takeover.into()
    }

    pub fn check(&self) -> Result<()> {
        if self.revoked.load(Ordering::Acquire) {
            return Err(Takeover.into());
        }
        let channel = self.bus.connection.channel();
        while let Some(m) = channel
            .blocking_pop_message(Duration::ZERO)
            .map_err(|_| self.revoke())?
        {
            if self.bus.signal(&m, &self.path, SESSION, "Closed") || self.bus.lost(&m) {
                return Err(self.revoke());
            }
        }
        if !channel.is_connected() || self.revoked.load(Ordering::Acquire) {
            return Err(self.revoke());
        }
        // A failed input channel can leave a working capture grant.
        // Still close that grant explicitly when the owner exits.
        if let Some(Ok(input)) = self.input.get()
            && input.disconnected()
        {
            return Err(Takeover.into());
        }
        Ok(())
    }

    pub fn notify<A: AppendAll>(
        &self,
        method: &str,
        args: impl FnOnce(Path<'static>, PropMap) -> A,
    ) -> Result<()> {
        ensure!(self.control, "read-only Wayland session");
        ensure!(self.input.get().is_none(), "desktop input is bound to EIS");
        self.check()?;
        self.bus
            .proxy()
            .method_call::<(), _, _, _>(REMOTE, method, args(self.path.clone(), PropMap::new()))
            .with_context(|| format!("Wayland {method}"))?;
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // The private connection also revokes the grant when closed,
        // including on failures during the permission dialog.
        if !self.revoked.load(Ordering::Acquire) {
            let _: Result<(), _> = self
                .bus
                .connection
                .with_proxy(
                    self.bus.owner.as_str(),
                    self.path.clone(),
                    Duration::from_millis(250),
                )
                .method_call(SESSION, "Close", ());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;
    use wayland_client::{Connection, Proxy, protocol::wl_output::WlOutput};

    fn output(name: &str, global: u32, origin: Point, mode: Point) -> Output {
        // Only registry identity and geometry are used for a binding.
        // An inert proxy keeps these tests independent of a live desktop.
        let connection = Connection::from_socket(UnixStream::pair().unwrap().0).unwrap();
        Output {
            object: WlOutput::inert(connection.backend().downgrade()),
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

    fn response(entries: Vec<(u32, PropMap)>) -> Message {
        let mut result = PropMap::new();
        option(&mut result, "streams", entries);
        Message::new_signal(OBJECT, REQUEST, "Response")
            .unwrap()
            .append2(0u32, result)
    }

    #[test]
    fn stream_identity_includes_negative_logical_origin_and_serial() -> Result<()> {
        let mut monitor = output("DP-1", 20, [-1536, 20], [1920, 1080]);
        monitor.logical = Some([1536, 864]);
        let mut props = PropMap::new();
        option(&mut props, "size", (1536i32, 864i32));
        option(&mut props, "position", (-1536i32, 20i32));
        option(&mut props, "pipewire-serial", u64::from(u32::MAX) + 1);
        option(&mut props, "source_type", 1u32);
        option(&mut props, "mapping_id", "output-a".to_owned());
        let stream = streams(&response(vec![(57, props)]), &[monitor])?
            .pop()
            .unwrap();
        assert_eq!(stream.node, 57);
        assert_eq!(stream.mapping.as_deref(), Some("output-a"));
        assert_eq!(stream.serial, Some(1 << 32));
        assert_eq!(stream.output, "DP-1");
        assert_eq!(stream.origin, [-1536, 20]);
        assert_eq!(stream.logical, [1536, 864]);
        assert_eq!(stream.pixels, [1920, 1080]);
        Ok(())
    }

    #[test]
    fn one_grant_tracks_equal_sized_outputs_across_a_swap() -> Result<()> {
        let mut outputs = [
            output("red", 20, [0, 0], [1280, 800]),
            output("blue", 21, [1280, 0], [1280, 800]),
        ];
        let source = |x: i32, serial: u64, mapping: &str| {
            let mut props = PropMap::new();
            option(&mut props, "position", (x, 0i32));
            option(&mut props, "size", (1280i32, 800i32));
            option(&mut props, "pipewire-serial", serial);
            option(&mut props, "mapping_id", mapping.to_owned());
            props
        };
        let reply = response(vec![(45, source(1280, 47, "b")), (43, source(0, 45, "a"))]);
        let shared = streams(&reply, &outputs)?;
        for (node, serial, mapping) in [(43, 47, "b"), (45, 45, "b"), (45, 47, "a")] {
            let alias = response(vec![
                (43, source(0, 45, "a")),
                (node, source(1280, serial, mapping)),
            ]);
            assert!(streams(&alias, &outputs).is_err());
        }
        assert_eq!(stream_for(&shared, &outputs[0])?.node, 43);
        outputs[0].origin = [1280, 0];
        outputs[1].origin = [0, 0];
        outputs.swap(0, 1);
        for (o, node, serial, mapping) in [(&outputs[0], 45, 47, "b"), (&outputs[1], 43, 45, "a")] {
            let stream = stream_for(&shared, o)?;
            assert_eq!(
                (stream.node, stream.serial, stream.mapping.as_deref()),
                (node, Some(serial), Some(mapping))
            );
        }
        outputs[1].global += 10;
        assert!(stream_for(&shared, &outputs[1]).is_err());
        outputs[0].transform = 2;
        assert!(stream_for(&shared, &outputs[0]).is_err());
        Ok(())
    }

    #[test]
    fn an_unidentified_stream_cannot_follow_an_old_origin() -> Result<()> {
        let mut a = output("A", 20, [0, 0], [1280, 800]);
        let b = output("B", 21, [0, 0], [1280, 800]);
        let reply = response(vec![(43, PropMap::new())]);
        let shared = streams(&reply, std::slice::from_ref(&a))?;
        assert!(stream_for(&shared, &b).is_err());
        a.origin = [1280, 0];
        assert!(stream_for(&shared, &a).is_err());
        let mut outputs = [a, b];
        assert!(streams(&reply, &outputs).is_err());
        outputs[0].origin = [0, 0];
        assert!(shared_output(&outputs, Some([0, 0]), Some([1280, 800])).is_err());
        let duplicate = response(vec![(43, PropMap::new()), (44, PropMap::new())]);
        assert!(streams(&duplicate, &outputs[..1]).is_err());
        Ok(())
    }
}
