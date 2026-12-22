//! ScreenCast and RemoteDesktop share one authorized session, never a
//! persistent permission or the unrestricted system PipeWire connection.
use super::{Client, Point, eis, pipewire::Video};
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

#[derive(Clone, Debug)]
pub(super) struct Stream {
    pub node: u32,
    pub serial: Option<u64>,
    pub origin: Option<Point>,
    pub size: Option<Point>,
    pub mapping: Option<String>,
}

// DBus represents the streams as a nested array inside a variant. Decode
// that variant with its actual signature rather than relying on the crate's
// dynamically chosen representation of structs and empty dictionaries.
fn streams(reply: &Message) -> Result<Vec<Stream>> {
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
            return values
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
                    Ok(Stream {
                        node,
                        serial: prop_cast::<u64>(&props, "pipewire-serial").copied(),
                        origin: pair("position")?,
                        size: pair("size")?,
                        mapping: prop_cast::<String>(&props, "mapping_id")
                            .filter(|id| !id.is_empty())
                            .cloned(),
                    })
                })
                .collect();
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
        session.streams = streams(&reply)?;
        session.metadata = metadata;
        session.check()?;
        Ok(Arc::new(session))
    }

    // Never guess the binding from a stream's enumeration order or a
    // matching resolution alone. Mirrored and unidentified outputs must
    // be unambiguous, even on a desktop that shares just one monitor.
    pub(super) fn stream(&self, client: &Client, index: usize) -> Result<&Stream> {
        let mut selected = None;
        for stream in &self.streams {
            if stream.origin.is_none() && client.displays.len() != 1 {
                continue;
            }
            let mut matches = client.events.outputs.iter().enumerate().filter(|(_, o)| {
                stream.origin.is_none_or(|p| p == o.origin)
                    && stream.size.is_none_or(|s| s == o.logical_size())
            });
            if matches.next().is_some_and(|(i, _)| i == index) && matches.next().is_none() {
                ensure!(selected.is_none(), "ambiguous portal screen selection");
                selected = Some(stream);
            }
        }
        selected.context("selected Wayland monitor was not shared or could not be identified")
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

    #[test]
    fn stream_identity_includes_negative_logical_origin_and_serial() -> Result<()> {
        let mut props = PropMap::new();
        option(&mut props, "size", (1536i32, 864i32));
        option(&mut props, "position", (-1536i32, 20i32));
        option(&mut props, "pipewire-serial", u64::from(u32::MAX) + 1);
        option(&mut props, "source_type", 1u32);
        option(&mut props, "mapping_id", "output-a".to_owned());
        let mut result = PropMap::new();
        option(&mut result, "streams", vec![(57u32, props)]);
        let response = Message::new_signal(OBJECT, REQUEST, "Response")
            .unwrap()
            .append2(0u32, result);
        let stream = streams(&response)?.pop().unwrap();
        assert_eq!(stream.node, 57);
        assert_eq!(stream.mapping.as_deref(), Some("output-a"));
        assert_eq!(stream.serial, Some(1 << 32));
        assert_eq!(stream.origin, Some([-1536, 20]));
        assert_eq!(stream.size, Some([1536, 864]));
        Ok(())
    }
}
