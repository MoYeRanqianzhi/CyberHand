//! A single video input port on the restricted remote returned by the
//! ScreenCast portal. It never opens the user's default PipeWire socket.
use super::{Point, portal::Stream};
use anyhow::{Context, Result, bail, ensure};
use std::os::fd::OwnedFd;

mod wire;
use wire::{BOOL, Fields, ID, INT, NONE, OBJECT, RECTANGLE, Wire};

const CORE: u32 = 0;
const CLIENT: u32 = 1;
const NODE: u32 = 2;
const FORMAT: u32 = 0x40003;
const VIDEO_FORMAT: u32 = 0x20001;
const VIDEO_SIZE: u32 = 0x20003;
const CURSOR: u32 = 5;
const IO_BUFFERS: u32 = 1;

fn connect(fd: OwnedFd, stream: &Stream) -> Result<Wire> {
    let mut wire = Wire::new(fd)?;
    wire.send(CORE, 1, |b| b.int(3))?;
    wire.send(CLIENT, 2, |b| b.dict(&[("application.name", "CyberHand")]))?;
    let (key, value) = match stream.serial {
        Some(serial) => ("target.object", serial.to_string()),
        None => ("node.target", stream.node.to_string()),
    };
    let props = [
        ("media.class", "Stream/Input/Video"),
        ("media.type", "Video"),
        ("media.category", "Capture"),
        ("media.name", "CyberHand monitor"),
        ("node.name", "cyberhand-screen"),
        ("node.want-driver", "true"),
        ("node.autoconnect", "true"),
        ("node.dont-reconnect", "true"),
        ("node.dont-fallback", "true"),
        ("stream.is-live", "true"),
        (key, &value),
    ];
    wire.send(CORE, 6, |b| {
        b.string("client-node");
        b.string("PipeWire:Interface:ClientNode");
        // Version 6 gives each client explicit ownership of the initial
        // activation transition, including when the driver is already live.
        b.int(6);
        b.dict(&props);
        b.int(NODE);
    })?;
    wire.send(NODE, 2, |b| {
        b.int(3);
        b.int(0);
        b.structure(|b| {
            b.int(1);
            b.int(0);
            b.long(7);
            b.long(1);
            b.int(props.len() as u32);
            for (k, v) in props {
                b.string(k);
                b.string(v);
            }
            b.int(0);
        });
    })?;
    port(&mut wire, None)?;
    Ok(wire)
}

// Each update is a complete description of input port 0. Only offer
// packed RGB in CPU-readable memory. In particular a DMA-BUF modifier
// must never be treated as though it described a linear memfd.
fn port(wire: &mut Wire, chosen: Option<&[u8]>) -> Result<()> {
    wire.send(NODE, 3, |b| {
        b.int(0);
        b.int(0);
        b.int(3);
        b.int(if chosen.is_some() { 5 } else { 4 });
        b.object(FORMAT, 3, |b| {
            b.property(1, |b| b.id(2));
            b.property(2, |b| b.id(1));
            b.property(VIDEO_FORMAT, |b| b.choice(3, ID, &[8, 8, 12, 7, 11]));
        });
        if let Some(format) = chosen {
            b.object(FORMAT, 4, |b| b.bytes(format));
        }
        b.object(0x40004, 5, |b| {
            b.property(1, |b| b.choice(1, INT, &[4, 2, 16]));
            b.property(2, |b| b.int(1));
            b.property(6, |b| b.choice(4, INT, &[1 << 2]));
        });
        b.object(0x40005, 6, |b| {
            b.property(1, |b| b.id(CURSOR));
            b.property(2, |b| {
                b.choice(1, INT, &[64 + 128 * 128 * 4, 64, 64 + 512 * 512 * 4])
            });
        });
        b.object(0x40006, 7, |b| {
            b.property(1, |b| b.id(IO_BUFFERS));
            b.property(2, |b| b.int(8));
        });
        b.structure(|b| {
            b.long(15);
            b.long(1 << 7);
            b.int(0);
            b.int(1);
            b.int(2);
            b.string("port.name");
            b.string("monitor");
            b.string("port.direction");
            b.string("in");
            b.int(5);
            for (id, flags) in [
                (3, 2),
                (4, if chosen.is_some() { 6 } else { 4 }),
                (5, 2),
                (6, 2),
                (7, 2),
            ] {
                b.id(id);
                b.int(flags);
            }
        });
    })
}

#[derive(Clone, Copy, Debug)]
struct Format {
    size: Point,
    rgb: bool,
}

fn set_format(wire: &mut Wire, mut args: Fields<'_>) -> Result<Option<Format>> {
    let (kind, mut object) = args.pod()?;
    if kind == NONE {
        port(wire, None)?;
        return Ok(None);
    }
    ensure!(
        kind == OBJECT && object.word()? == FORMAT,
        "expected a PipeWire video format"
    );
    object.word()?;
    let properties = object.0;
    let mut size = None;
    let mut rgb = None;
    while !object.0.is_empty() {
        let key = object.word()?;
        object.word()?;
        let (ty, mut val) = object.value()?;
        match (key, ty) {
            (VIDEO_FORMAT, ID) => {
                rgb = Some(match val.word()? {
                    8 | 12 => false,
                    7 | 11 => true,
                    _ => bail!("unsupported PipeWire pixel format"),
                })
            }
            (VIDEO_SIZE, RECTANGLE) => {
                let [w, h] = [val.word()?, val.word()?];
                ensure!(
                    w > 0 && h > 0 && u64::from(w) * u64::from(h) <= 128 * 1024 * 1024,
                    "invalid PipeWire video dimensions"
                );
                size = Some([w as i32, h as i32]);
            }
            (0x20002, _) => bail!("cannot read a tiled PipeWire buffer"),
            _ => (),
        }
    }
    let format = Format {
        size: size.context("no PipeWire frame size")?,
        rgb: rgb.context("no PipeWire RGB format")?,
    };
    port(wire, Some(properties))?;
    Ok(Some(format))
}

mod buffers;
use buffers::{Activation, Area, Buffer, Memory};
use rustix::event::{PollFd, PollFlags, poll};
use std::{
    collections::HashMap,
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::{Arc, Condvar, Mutex, atomic::Ordering},
    thread::{self, JoinHandle},
    time::Duration,
};

// At most one current image, one in progress, and the image borrowed
// by the consumer. Back pressure never holds a compositor buffer hostage.
#[derive(Default)]
struct Image {
    ready: bool,
    pixels: Option<Arc<Vec<u8>>>,
    error: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Cursor {
    #[default]
    Unknown,
    Leaving,
    Visible(Point),
}

impl Cursor {
    fn position(self) -> Option<Point> {
        match self {
            Self::Visible(at) => Some(at),
            Self::Unknown | Self::Leaving => None,
        }
    }
}

#[derive(Default)]
struct Latest {
    image: Mutex<Image>,
    changed: Condvar,
    pointer: tokio::sync::watch::Sender<Cursor>,
}

impl Latest {
    // A zero cursor ID carries no usable position. In particular, after
    // leaving an output the old x/y can still be present in the buffer.
    // Publish loss of evidence even on a cursor-only update, without
    // waking an observer again for every identical video frame.
    fn update_pointer(&self, at: Option<Point>) {
        self.pointer.send_if_modified(|old| {
            let next = match (*old, at) {
                (Cursor::Leaving, Some(_)) => return false,
                (_, None) => Cursor::Unknown,
                (_, Some(point)) => Cursor::Visible(point),
            };
            std::mem::replace(old, next) != next
        });
    }

    // A frame already queued before a cross-output move can arrive
    // after its input acknowledgement. Keep that stream unconfirmed
    // until the producer has reported the intervening cursor loss.
    // Serialize both transitions through the same watch write lock.
    fn leaving(&self) {
        self.pointer.send_if_modified(|old| {
            if matches!(old, Cursor::Visible(_)) {
                *old = Cursor::Leaving;
                true
            } else {
                false
            }
        });
    }
}

struct Node {
    wire: Wire,
    memory: Memory,
    own: Option<u32>,
    activation: Option<Activation>,
    targets: HashMap<u32, Activation>,
    io: Option<Area>,
    buffers: Vec<Buffer>,
    format: Option<Format>,
    size: Point,
    cursor_only: bool,
    back: Vec<u8>,
    spare: Option<Arc<Vec<u8>>>,
}

impl Node {
    fn new(wire: Wire, size: Point, cursor_only: bool) -> Self {
        Self {
            wire,
            memory: Memory::new(),
            own: None,
            activation: None,
            targets: HashMap::new(),
            io: None,
            buffers: Vec::new(),
            format: None,
            size,
            cursor_only,
            back: Vec::new(),
            spare: None,
        }
    }

    fn message(&mut self) -> Result<()> {
        let mut message = self.wire.receive()?;
        let event = (message.id, message.opcode);
        let (mut args, fds) = message.parts()?;
        match event {
            (CORE, 2) => self.wire.send(CORE, 3, |b| b.bytes(args.0))?,
            (CORE, 3) => {
                let id = args.int()?;
                let seq = args.int()?;
                let code = args.int()? as i32;
                bail!(
                    "PipeWire object {id} request {seq} ({code}): {}",
                    args.string()?
                );
            }
            (CORE, 4) if args.int()? == NODE => bail!("PipeWire monitor disconnected"),
            (CORE, 5) if args.int()? == NODE => self.own = Some(args.int()?),
            (CORE, 6) => {
                let id = args.int()?;
                let ty = args.id()?;
                let fd = args.fd(fds)?.context("missing PipeWire memfd")?;
                ensure!(
                    ty == 2 && self.memory.len() < 128,
                    "unsupported PipeWire shared memory"
                );
                self.memory.insert(id, fd);
            }
            (CORE, 7) => {
                self.memory.remove(&args.int()?);
            }
            // The portal can leave Registry.Global (also object 2,
            // opcode 0) queued on the restricted socket. Core.BoundId
            // establishes when this local ID belongs to our ClientNode.
            // After that boundary a malformed Transport must still fail.
            (NODE, 0) if self.own.is_some() => {
                let signal = args.fd(fds)?.context("missing PipeWire eventfd")?;
                let _profiler = args.fd(fds)?;
                let state = Area::control(&self.memory, &mut args, 560)?
                    .context("missing PipeWire activation")?;
                let activation = Activation { signal, state };
                activation.attach()?;
                self.activation = Some(activation);
                self.wire.send(NODE, 4, |b| b.pod(BOOL, |b| b.word(1)))?;
            }
            (NODE, 2) if args.id()? == 7 => {
                // SPA_IO_Position is inside the current driver's activation
                // block. The server may set driver_id only after Start.
                let memory = args.int()?;
                if let Some(activation) = &self.activation
                    && let Some((&id, _)) = self.targets.iter().find(|(_, t)| t.memory() == memory)
                {
                    activation.set_driver(id);
                }
            }
            (NODE, 4) => {
                let mut command = args.typed(OBJECT)?;
                if command.word()? == 0x30002 && command.word()? == 2 {
                    self.activation
                        .as_ref()
                        .context("missing PipeWire transport")?
                        .start();
                }
            }
            (NODE, 7..=9) => {
                ensure!(
                    args.int()? == 0 && args.int()? == 0,
                    "unexpected PipeWire port"
                );
                match event.1 {
                    7 => {
                        let param = args.id()?;
                        let _flags = args.int()?;
                        if param == 4 {
                            self.format = set_format(&mut self.wire, args)?;
                            if let Some(format) = self.format {
                                ensure!(
                                    format.size == self.size,
                                    "PipeWire stream {:?} does not match monitor {:?}",
                                    format.size,
                                    self.size
                                );
                            }
                        }
                    }
                    8 => {
                        let _mix = args.int()?;
                        let flags = args.int()?;
                        let count = args.int()?;
                        ensure!(
                            count <= 32 && flags & 1 == 0,
                            "unsupported PipeWire buffer allocation"
                        );
                        self.buffers.clear();
                        for _ in 0..count {
                            self.buffers.push(Buffer::import(
                                &self.memory,
                                &mut args,
                                self.cursor_only,
                            )?);
                        }
                    }
                    _ => {
                        let _mix = args.int()?;
                        if args.id()? == IO_BUFFERS {
                            self.io = Area::control(&self.memory, &mut args, 8)?;
                        }
                    }
                }
            }
            (NODE, 10) => {
                let id = args.int()?;
                if let Some(signal) = args.fd(fds)? {
                    let state = Area::control(&self.memory, &mut args, 32)?
                        .context("missing PipeWire peer activation")?;
                    ensure!(self.targets.len() < 32, "too many PipeWire peers");
                    self.targets.insert(id, Activation { signal, state });
                } else {
                    self.targets.remove(&id);
                }
            }
            _ => (),
        }
        Ok(())
    }

    fn process(&mut self, latest: &Latest) -> Result<()> {
        let Some(activation) = &self.activation else {
            return Ok(());
        };
        if !activation.wake()? {
            return Ok(());
        }
        if let (Some(format), Some(io)) = (self.format, &self.io)
            && io.atom(0).load(Ordering::Acquire) == 2
        {
            let index = io.atom(4).load(Ordering::Relaxed) as usize;
            let buffer = self.buffers.get(index).context("unknown PipeWire buffer")?;
            latest.update_pointer(buffer.position());
            let updated = buffer.copy(format, &mut self.back)?;
            io.atom(0).store(1, Ordering::Release);
            if updated {
                let front = Arc::new(std::mem::take(&mut self.back));
                let old = {
                    let mut image = latest.image.lock().unwrap();
                    image.ready = true;
                    image.pixels.replace(front)
                };
                latest.changed.notify_all();
                // The previous frame can still be borrowed by a JPEG or
                // H.264 encoder. Give it another cycle before recycling.
                if let Some(old) = old {
                    match Arc::try_unwrap(old) {
                        Ok(bytes) => self.back = bytes,
                        Err(busy) => {
                            self.back = self
                                .spare
                                .replace(busy)
                                .and_then(Arc::into_inner)
                                .unwrap_or_default()
                        }
                    }
                }
            } else if self.cursor_only {
                let mut image = latest.image.lock().unwrap();
                if !image.ready {
                    image.ready = true;
                    latest.changed.notify_all();
                }
            }
        }
        activation.finish();
        for (&id, peer) in &self.targets {
            if Some(id) != self.own {
                peer.trigger()?
            }
        }
        Ok(())
    }

    fn run(&mut self, latest: &Latest) -> Result<()> {
        loop {
            let mut fds = [
                PollFd::new(&self.wire.socket, PollFlags::IN),
                self.activation.as_ref().map_or_else(
                    || PollFd::new(&self.wire.socket, PollFlags::empty()),
                    |a| PollFd::new(&a.signal, PollFlags::IN),
                ),
            ];
            match poll(&mut fds, None) {
                Err(rustix::io::Errno::INTR) => continue,
                result => {
                    result?;
                }
            }
            // Apply reconfiguration before using any buffer index. A new
            // transport has its own eventfd, so poll again after changes.
            if !fds[0].revents().is_empty() {
                self.message()?;
            } else if !fds[1].revents().is_empty() {
                self.process(latest)?;
            }
        }
    }
}

pub(super) struct Video {
    latest: Arc<Latest>,
    socket: UnixStream,
    worker: Option<JoinHandle<()>>,
}

impl Video {
    pub fn open(fd: OwnedFd, stream: &Stream, size: Point, cursor_only: bool) -> Result<Self> {
        let wire = connect(fd, stream)?;
        let socket = wire.socket.try_clone()?;
        let mut node = Node::new(wire, size, cursor_only);
        let latest = Arc::new(Latest::default());
        let shared = latest.clone();
        let worker = thread::Builder::new()
            .name("cyberhand-pipewire".into())
            .spawn(move || {
                if let Err(error) = node.run(&shared) {
                    shared.image.lock().unwrap().error = Some(format!("{error:#}"));
                    shared.changed.notify_all();
                    shared.pointer.send_replace(Cursor::Unknown);
                }
            })?;
        Ok(Self {
            latest,
            socket,
            worker: Some(worker),
        })
    }

    fn first(&self) -> Result<std::sync::MutexGuard<'_, Image>> {
        let (image, _) = self
            .latest
            .changed
            .wait_timeout_while(
                self.latest.image.lock().unwrap(),
                Duration::from_secs(4),
                |i| !i.ready && i.error.is_none(),
            )
            .unwrap();
        if let Some(error) = &image.error {
            bail!("PipeWire: {error}")
        }
        ensure!(
            image.ready,
            "timed out waiting for a PipeWire monitor frame"
        );
        Ok(image)
    }
    pub fn initial_pointer(&self) -> Result<Option<Point>> {
        drop(self.first()?);
        Ok(self.pointer())
    }
    pub fn frame(&self) -> Result<Arc<Vec<u8>>> {
        self.first()?
            .pixels
            .clone()
            .context("this PipeWire stream has only cursor metadata")
    }

    pub fn check(&self) -> Result<()> {
        if let Some(e) = &self.latest.image.lock().unwrap().error {
            bail!("PipeWire: {e}")
        }
        Ok(())
    }
    pub fn pointer(&self) -> Option<Point> {
        self.latest.pointer.borrow().position()
    }
    pub fn forget_pointer(&self) {
        self.latest.leaving();
    }
    pub fn positions(&self) -> tokio::sync::watch::Receiver<Cursor> {
        self.latest.pointer.subscribe()
    }
}
impl Drop for Video {
    fn drop(&mut self) {
        // Wake a worker sleeping on either the control socket or a
        // partial message. It owns all activation and image mappings.
        let _ = self.socket.shutdown(Shutdown::Both);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_live_reader_forgets_the_pointer_when_it_leaves() {
        let latest = Latest::default();
        let mut positions = latest.pointer.subscribe();
        let at = Some([377, 242]);
        latest.update_pointer(at);
        assert_eq!(positions.borrow_and_update().position(), at);
        latest.update_pointer(at);
        assert!(!positions.has_changed().unwrap());
        latest.update_pointer(None);
        assert!(positions.has_changed().unwrap());
        assert_eq!(positions.borrow_and_update().position(), None);
        assert_eq!(latest.pointer.subscribe().borrow().position(), None);
        latest.update_pointer(None);
        assert!(!positions.has_changed().unwrap());
        latest.update_pointer(at);
        assert_eq!(positions.borrow().position(), at);
    }

    #[test]
    fn queued_frames_cannot_restore_a_departing_pointer() {
        let latest = Latest::default();
        latest.update_pointer(Some([377, 242]));
        latest.leaving();
        for at in [[377, 242], [378, 242]] {
            latest.update_pointer(Some(at));
            assert_eq!(latest.pointer.borrow().position(), None);
        }
        latest.update_pointer(None);
        // A leave can also arrive before acknowledgement. Do not
        // suppress a real re-entry while waiting for a second leave.
        latest.leaving();
        latest.update_pointer(Some([377, 242]));
        assert_eq!(latest.pointer.borrow().position(), Some([377, 242]));
    }

    #[test]
    fn only_the_bound_node_decodes_transport() -> Result<()> {
        let (client, server) = UnixStream::pair()?;
        let mut node = Node::new(Wire::new(client.into())?, [1280, 800], true);
        let mut server = Wire::new(server.into())?;
        let global = |b: &mut wire::Builder| {
            b.int(2);
            b.int(510);
            b.string("PipeWire:Interface:SecurityContext");
            b.int(3);
            b.dict(&[]);
        };
        for id in [CLIENT, NODE] {
            server.send(NODE, 0, global)?;
            node.message()?;
            server.send(CORE, 5, |b| {
                b.int(id);
                b.int(46 + id);
            })?;
            node.message()?;
        }
        assert_eq!(node.own, Some(48));
        assert!(node.activation.is_none());
        server.send(NODE, 0, global)?;
        let error = node.message().unwrap_err();
        assert!(error.to_string().contains("expected SPA type 18, got 4"));
        Ok(())
    }
}
