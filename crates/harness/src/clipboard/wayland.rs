//! A data device belongs to the focused Wayland client. A second desktop
//! connection cannot read its offers. Use the window display with a separate
//! event queue, without requesting keyboard events or global data control.
use super::{Clip, MAX, TYPES, decode};
use anyhow::{Context, Result, ensure};
use rustix::event::{PollFd, PollFlags, poll};
use std::{
    io::Read,
    os::{fd::AsFd, unix::net::UnixStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    backend::Backend,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_data_device as device, wl_data_device_manager::WlDataDeviceManager,
        wl_data_offer as offer, wl_data_source as source, wl_pointer, wl_registry, wl_seat,
    },
};
use winit::{
    event_loop::OwnedDisplayHandle,
    raw_window_handle::{HasDisplayHandle, RawDisplayHandle},
};

pub(super) struct Clipboard {
    shared: Arc<Shared>,
    // Closing this end wakes the worker even when the editor is hidden.
    _cancel: UnixStream,
}

struct Shared {
    queue: Mutex<(EventQueue<State>, State)>,
    connection: Connection,
    // The borrowed display must outlive the guest backend and its queue.
    _display: OwnedDisplayHandle,
}

struct State {
    manager: WlDataDeviceManager,
    device: device::WlDataDevice,
    selection: Option<offer::WlDataOffer>,
    pointer: Option<wl_pointer::WlPointer>,
    click: Option<u32>,
    seat: u32,
    available: bool,
}

impl Clipboard {
    pub fn open(display: OwnedDisplayHandle) -> Result<Self> {
        let RawDisplayHandle::Wayland(raw) = display.display_handle()?.as_raw() else {
            anyhow::bail!("missing Wayland display")
        };
        // SAFETY: winit's owned display holds its connection alive. Shared
        // drops it last, after every object in the guest queue is gone.
        let backend = unsafe { Backend::from_foreign_display(raw.display.as_ptr().cast()) };
        let connection = Connection::from_backend(backend);
        let (globals, queue) = registry_queue_init::<State>(&connection)?;
        let handle = queue.handle();
        let manager: WlDataDeviceManager = globals.bind(&handle, 2..=3, ())?;
        let seat = globals
            .contents()
            .with_list(|list| {
                let mut seats = list.iter().filter(|g| g.interface == "wl_seat");
                let seat = seats.next()?;
                seats.next().is_none().then_some(seat.name)
            })
            .context("clipboard requires an unambiguous seat")?;
        let input: wl_seat::WlSeat = globals.bind(&handle, 5..=7, ())?;
        let state = State {
            device: manager.get_data_device(&input, &handle, ()),
            manager,
            seat,
            available: true,
            selection: None,
            pointer: None,
            click: None,
        };
        let shared = Arc::new(Shared {
            queue: Mutex::new((queue, state)),
            connection,
            _display: display,
        });
        let (cancel, stop) = UnixStream::pair()?;
        let worker = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || {
                if let Err(error) = worker.serve(stop) {
                    eprintln!("Wayland clipboard disconnected: {error:#}");
                }
            })?;
        Ok(Self {
            shared,
            _cancel: cancel,
        })
    }

    pub fn read(&self, text_only: bool) -> Result<Clip> {
        let (mut input, output) = UnixStream::pair()?;
        let name = self.shared.dispatch(|state, _| {
            let selection = state.selection.as_ref().context("empty clipboard")?;
            let types = selection
                .data::<AtomicU8>()
                .unwrap()
                .load(Ordering::Relaxed);
            let (_, &name) = TYPES
                .iter()
                .enumerate()
                .skip(if text_only { 2 } else { 0 })
                .find(|(i, _)| types & (1 << i) != 0)
                .context("unsupported clipboard content")?;
            selection.receive(name.into(), output.as_fd());
            Ok(name)
        })?;
        drop(output);
        // Never hold the queue lock while waiting for a foreign process.
        // The owner can also be this very application.
        let end = Instant::now() + Duration::from_secs(4);
        let mut block = [0u8; 16384];
        let mut data = Vec::new();
        loop {
            let left = end
                .checked_duration_since(Instant::now())
                .context("clipboard timeout")?;
            input.set_read_timeout(Some(left))?;
            let size = input.read(&mut block)?;
            if size == 0 {
                return decode(name, data);
            }
            ensure!(data.len() + size <= MAX, "clipboard exceeds 32 MiB");
            data.extend_from_slice(&block[..size]);
        }
    }

    pub fn copy(&self, text: &str) -> Result<()> {
        // A Linux path fits in one atomic pipe write. No slow reader can
        // hold up the compositor dispatch thread or the input editor.
        ensure!(text.len() <= 4096, "file path too long");
        self.shared.dispatch(|state, handle| {
            let serial = state.click.take().context("missing clipboard click")?;
            let source = state.manager.create_data_source(handle, text.to_owned());
            for mime in &TYPES[2..] {
                source.offer((*mime).into());
            }
            state.device.set_selection(Some(&source), serial);
            Ok(())
        })
    }
}

impl Shared {
    // Drain offers and button serials before handling the matching winit
    // event. Never consume events from the window system's own queue.
    fn dispatch<T>(
        &self,
        action: impl FnOnce(&mut State, &QueueHandle<State>) -> Result<T>,
    ) -> Result<T> {
        let mut guard = self.queue.lock().unwrap();
        let (queue, state) = &mut *guard;
        queue.dispatch_pending(state)?;
        ensure!(state.available, "clipboard seat changed");
        let result = action(state, &queue.handle());
        queue.flush()?;
        result
    }

    // A source must answer requests after the result window is gone.
    // libwayland coordinates concurrent reads with the GUI event loop.
    fn serve(&self, stop: UnixStream) -> Result<()> {
        loop {
            self.dispatch(|_, _| Ok(()))?;
            let Some(guard) = self.connection.prepare_read() else {
                continue;
            };
            let mut fds = [
                PollFd::new(&self.connection, PollFlags::IN),
                PollFd::new(&stop, PollFlags::IN),
            ];
            match poll(&mut fds, None) {
                Err(rustix::io::Errno::INTR) => continue,
                result => {
                    result?;
                }
            }
            if !fds[1].revents().is_empty() {
                return Ok(());
            }
            guard.read()?;
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self,
        _: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::GlobalRemove { name } if name == state.seat => {
                state.available = false
            }
            wl_registry::Event::Global { interface, .. } if interface == "wl_seat" => {
                state.available = false
            }
            _ => {}
        }
    }
}
wayland_client::delegate_noop!(State: ignore WlDataDeviceManager);

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities { capabilities } = event {
            let present = u32::from(capabilities) & wl_seat::Capability::Pointer.bits() != 0;
            if present && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(handle, ()));
            } else if !present && let Some(pointer) = state.pointer.take() {
                pointer.release();
                state.click = None;
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            // BTN_LEFT is the only button that can copy a result path.
            wl_pointer::Event::Button {
                serial,
                button: 0x110,
                ..
            } => state.click = Some(serial),
            wl_pointer::Event::Leave { .. } => state.click = None,
            _ => {}
        }
    }
}

impl Dispatch<device::WlDataDevice, ()> for State {
    fn event(
        state: &mut Self,
        _: &device::WlDataDevice,
        event: device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            device::Event::Selection { id } => {
                if let Some(old) = std::mem::replace(&mut state.selection, id) {
                    old.destroy();
                }
            }
            // Drag offers are independent of explicit clipboard pastes.
            device::Event::Enter {
                id: Some(offer), ..
            } => offer.destroy(),
            _ => {}
        }
    }
    wayland_client::event_created_child!(State, device::WlDataDevice, [
        device::EVT_DATA_OFFER_OPCODE => (offer::WlDataOffer, AtomicU8::new(0)),
    ]);
}

impl Dispatch<offer::WlDataOffer, AtomicU8> for State {
    fn event(
        _: &mut Self,
        _: &offer::WlDataOffer,
        event: offer::Event,
        types: &AtomicU8,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let offer::Event::Offer { mime_type } = event
            && let Some(i) = TYPES.iter().position(|&name| name == mime_type)
        {
            types.fetch_or(1 << i, Ordering::Relaxed);
        }
    }
}

impl Dispatch<source::WlDataSource, String> for State {
    fn event(
        _: &mut Self,
        source: &source::WlDataSource,
        event: source::Event,
        text: &String,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            source::Event::Cancelled => source.destroy(),
            source::Event::Send { mime_type, fd } if TYPES[2..].contains(&mime_type.as_str()) => {
                use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
                if let Ok(flags) = fcntl_getfl(&fd)
                    && fcntl_setfl(&fd, flags | OFlags::NONBLOCK).is_ok()
                {
                    let _ = rustix::io::write(fd, text.as_bytes());
                }
            }
            _ => {}
        }
    }
}
