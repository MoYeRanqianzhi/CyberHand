//! A scaled screen may have different video and portal input extents.
//! EIS identifies the authorized input region by its stream mapping ID.
//! Keep one connection per grant: the portal stops accepting all D-Bus
//! input (including keyboard events) as soon as ConnectToEIS succeeds.
use super::{Point, Takeover};
use anyhow::{Context, Result, bail, ensure};
use kbvm::{GroupIndex, Keycode, ModifierMask, lookup::LookupTable};
use reis::{
    ei::{self, button::ButtonState, keyboard::KeyState},
    event::{Connection, Device, DeviceCapability as Cap, EiEvent, Keymap, Region},
};
use rustix::time::{ClockId, clock_gettime};
use std::{
    fs::File,
    net::Shutdown,
    os::{
        fd::OwnedFd,
        unix::{fs::FileExt, net::UnixStream},
    },
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

// The input seat can change between operations. Only resumed devices
// may send events. An ambiguous mapping must never pick the first screen.
#[derive(Default)]
struct State {
    devices: Vec<Device>,
    started: Vec<Device>,
    sequence: u32,
    group: u32,
    locked: u32,
    layout: Option<LookupTable>,
    disconnected: bool,
}

pub(super) struct Input {
    state: Arc<Mutex<State>>,
    connection: Connection,
    listener: Listener,
}

// Device changes and ping requests also arrive between tasks. Block in
// the protocol reader while idle. Shutting down our own duplicate wakes
// the reader even if the peer stalled in the initial handshake.
struct Listener {
    socket: UnixStream,
    thread: Option<thread::JoinHandle<()>>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.socket.shutdown(Shutdown::Both);
        if let Some(worker) = self.thread.take() {
            let _ = worker.join();
        }
    }
}

fn receive(
    socket: UnixStream,
    state: &Mutex<State>,
    ready: &mut Option<mpsc::Sender<Result<Connection>>>,
) -> Result<()> {
    let ctx = ei::Context::new(socket)?;
    let (connection, events) =
        ctx.handshake_blocking("CyberHand", ei::handshake::ContextType::Sender)?;
    let mut seat = false;
    for event in events {
        let mut s = state.lock().unwrap();
        match event? {
            EiEvent::SeatAdded(e) => {
                ensure!(!seat, "ambiguous EIS input seat");
                seat = true;
                e.seat.bind_capabilities(
                    Cap::PointerAbsolute | Cap::Button | Cap::Scroll | Cap::Keyboard,
                );
                connection.flush()?;
            }
            EiEvent::DeviceResumed(e) => {
                ensure!(s.devices.len() < 64, "too many EIS devices");
                s.devices.push(e.device);
                if [Cap::PointerAbsolute, Cap::Button, Cap::Keyboard]
                    .iter()
                    .all(|&cap| s.devices.iter().any(|d| d.has_capability(cap)))
                    && let Some(sender) = ready.take()
                {
                    sender.send(Ok(connection.clone()))?;
                }
            }
            EiEvent::KeyboardModifiers(e) => {
                s.group = e.group;
                s.locked = e.locked;
            }
            EiEvent::DevicePaused(e) => s.remove(&e.device)?,
            EiEvent::DeviceRemoved(e) => s.remove(&e.device)?,
            EiEvent::SeatRemoved(_) | EiEvent::Disconnected(_) => break,
            _ => (),
        }
    }
    bail!("EIS input connection closed")
}

impl State {
    fn remove(&mut self, device: &Device) -> Result<()> {
        ensure!(
            !self.started.contains(device),
            "EIS device changed during input"
        );
        self.devices.retain(|d| d != device);
        if device.keymap().is_some() {
            self.layout = None;
            self.group = 0;
            self.locked = 0;
        }
        Ok(())
    }

    fn device(&self, cap: Cap, mapping: Option<&str>) -> Result<&Device> {
        let mut candidates = self.devices.iter().filter(|d| {
            d.has_capability(cap)
                && mapping.is_none_or(|id| {
                    d.regions()
                        .iter()
                        .any(|region| region.mapping_id.as_deref() == Some(id))
                })
        });
        let device = candidates.next().context("EIS input device unavailable")?;
        ensure!(candidates.next().is_none(), "ambiguous EIS input device");
        Ok(device)
    }
}

impl Input {
    pub(super) fn open(fd: OwnedFd, revoked: Arc<tokio::sync::Notify>) -> Result<Self> {
        let socket = UnixStream::from(fd);
        let read = socket.try_clone()?;
        let state = Arc::new(Mutex::new(State::default()));
        let worker = state.clone();
        let (send, recv) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("wayland-eis".into())
            .spawn(move || {
                let mut ready = Some(send);
                let result = receive(read, &worker, &mut ready);
                worker.lock().unwrap().disconnected = true;
                // A failed handshake is an input error. Only the loss
                // of a previously active channel interrupts a task.
                if let Some(send) = ready {
                    if let Err(error) = result {
                        let _ = send.send(Err(error));
                    }
                } else {
                    revoked.notify_waiters();
                }
            })?;
        let listener = Listener {
            socket,
            thread: Some(thread),
        };
        let connection = recv
            .recv_timeout(Duration::from_secs(2))
            .context("waiting for Wayland EIS devices")??;
        Ok(Self {
            state,
            connection,
            listener,
        })
    }

    pub(super) fn disconnected(&self) -> bool {
        self.listener
            .thread
            .as_ref()
            .is_none_or(|worker| worker.is_finished())
            || self.state.lock().unwrap().disconnected
    }

    fn frame<I: ei::Interface>(
        &self,
        cap: Cap,
        mapping: Option<&str>,
        emit: impl FnOnce(&Device, I) -> Result<()>,
    ) -> Result<()> {
        let mut s = self.state.lock().unwrap();
        if s.disconnected {
            return Err(Takeover.into());
        }
        let device = s.device(cap, mapping)?.clone();
        let interface = device.interface::<I>().context("missing EIS interface")?;
        let serial = self.connection.serial();
        if !s.started.contains(&device) {
            s.sequence = s.sequence.wrapping_add(1);
            device.device().start_emulating(serial, s.sequence);
            s.started.push(device.clone());
        }
        emit(&device, interface)?;
        let ts = clock_gettime(ClockId::Monotonic);
        device.device().frame(
            serial,
            ts.tv_sec as u64 * 1_000_000 + ts.tv_nsec as u64 / 1_000,
        );
        self.connection.flush()?;
        Ok(())
    }

    // A completed operation never holds the virtual devices active while
    // the host is waiting for another request or a model response.
    pub(super) fn finish(&self) {
        let mut s = self.state.lock().unwrap();
        for d in s.started.drain(..) {
            d.device().stop_emulating(self.connection.serial());
        }
        let _ = self.connection.flush();
    }

    pub(super) fn motion(&self, mapping: &str, point: Point, size: Point) -> Result<()> {
        self.frame(
            Cap::PointerAbsolute,
            Some(mapping),
            |device, pointer: ei::PointerAbsolute| {
                let mut matches = device
                    .regions()
                    .iter()
                    .filter(|r| r.mapping_id.as_deref() == Some(mapping));
                let r = matches
                    .next()
                    .context("shared display has no EIS input region")?;
                ensure!(matches.next().is_none(), "ambiguous EIS input region");
                let [x, y] = coordinates(r, point, size)?;
                pointer.motion_absolute(x, y);
                Ok(())
            },
        )
    }

    pub(super) fn button(&self, code: u32, down: bool) -> Result<()> {
        self.frame(Cap::Button, None, |_, button: ei::Button| {
            button.button(
                code,
                if down {
                    ButtonState::Press
                } else {
                    ButtonState::Released
                },
            );
            Ok(())
        })
    }

    pub(super) fn wheel(&self, horizontal: bool, delta: i32) -> Result<()> {
        let step = delta
            .checked_mul(120)
            .context("scroll amount out of range")?;
        self.frame(Cap::Scroll, None, |_, scroll: ei::Scroll| {
            if horizontal {
                scroll.scroll_discrete(step, 0)
            } else {
                scroll.scroll_discrete(0, step)
            }
            Ok(())
        })
    }

    pub(super) fn key(&self, code: u8, down: bool) -> Result<()> {
        self.frame(Cap::Keyboard, None, |_, keyboard: ei::Keyboard| {
            keyboard.key(
                code.into(),
                if down {
                    KeyState::Press
                } else {
                    KeyState::Released
                },
            );
            Ok(())
        })
    }

    // EIS keyboard events carry physical keycodes, not keysyms. Respect
    // the compositor's layout and lock state. Never guess a US key for
    // printable text on a non-US seat.
    pub(super) fn stroke(&self, symbol: u32) -> Result<(u8, bool)> {
        let mut s = self.state.lock().unwrap();
        if s.layout.is_none() {
            let map = s
                .device(Cap::Keyboard, None)?
                .keymap()
                .context("EIS keyboard has no keymap")?;
            s.layout = Some(layout(map)?);
        }
        let table = s.layout.as_ref().unwrap();
        for shift in [false, true] {
            let mods = ModifierMask(s.locked | u32::from(shift));
            for code in 1u8..=127 {
                let mut keys = table
                    .lookup(GroupIndex(s.group), mods, Keycode::from_evdev(code.into()))
                    .into_iter();
                if keys.next().is_some_and(|k| k.keysym().0 == symbol) && keys.next().is_none() {
                    return Ok((code, shift));
                }
            }
        }
        bail!("text is unavailable in the Wayland keyboard layout")
    }
}

fn coordinates(region: &Region, local: Point, pixels: Point) -> Result<[f32; 2]> {
    ensure!(region.width != 0 && region.height != 0, "empty EIS region");
    let axis = |i: usize, origin: u32, length: u32| {
        (origin as f64 + local[i] as f64 * length as f64 / pixels[i] as f64) as f32
    };
    Ok([
        axis(0, region.x, region.width),
        axis(1, region.y, region.height),
    ])
}

// The keymap is a self-contained XKB description supplied on the private
// channel. It has no reason to resolve includes in the host's filesystem.
fn layout(map: &Keymap) -> Result<LookupTable> {
    ensure!(
        (1..=4 << 20).contains(&map.size),
        "invalid EIS keyboard map size"
    );
    let mut bytes = vec![0; map.size as usize];
    File::from(map.fd.try_clone()?).read_exact_at(&mut bytes, 0)?;
    let mut builder = kbvm::xkb::Context::builder();
    builder.clear();
    let keymap = builder
        .build()
        .keymap_from_bytes(
            (Vec::new(), |_, _| false),
            None,
            bytes.strip_suffix(&[0]).unwrap_or(&bytes),
        )
        .map_err(|_| anyhow::anyhow!("cannot decode EIS keyboard map"))?;
    Ok(keymap.to_builder().build_lookup_table())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapped_motion_uses_the_stream_extent_and_keeps_subpixels() -> Result<()> {
        // The output's position is part of EIS coordinates, not of a
        // screenshot. The final physical pixel may be half a logical
        // pixel from the edge. Never round it onto the next display.
        let mut region = Region {
            x: 1920,
            y: 100,
            width: 1600,
            height: 1000,
            scale: 2.0,
            mapping_id: Some("display".into()),
        };
        assert_eq!(coordinates(&region, [0, 0], [3200, 2000])?, [1920.0, 100.0]);
        assert_eq!(
            coordinates(&region, [3199, 1999], [3200, 2000])?,
            [3519.5, 1099.5]
        );
        region.width = 1024;
        region.height = 640;
        region.scale = 1.25;
        assert_eq!(
            coordinates(&region, [510, 280], [1280, 800])?,
            [2328.0, 324.0]
        );
        region.width = 0;
        assert!(coordinates(&region, [510, 280], [1280, 800]).is_err());
        Ok(())
    }
}
