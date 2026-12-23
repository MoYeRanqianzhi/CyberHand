//! An input-transparent layer on the exact output used for observation.
//! The overlay is positioned in logical space, with a physical-pixel
//! buffer mapped through the compositor's viewport for fractional scales.
use super::{Client, Display, Events, Point};
use anyhow::{Context, Result, ensure};
use rustix::{
    event::{PollFd, PollFlags, poll},
    fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create},
};
use std::{
    fs::File,
    io::Write,
    os::fd::{AsFd, OwnedFd},
};
use tiny_skia::Pixmap;
use wayland_client::{
    Connection, Dispatch, QueueHandle, delegate_noop,
    protocol::{
        wl_compositor::WlCompositor,
        wl_region::WlRegion,
        wl_shm::{Format, WlShm},
        wl_surface::WlSurface,
    },
};
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{Layer as Level, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{Anchor, Event, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};

delegate_noop!(Events: ignore WlCompositor);
delegate_noop!(Events: ignore WlSurface);
delegate_noop!(Events: ignore WlRegion);
delegate_noop!(Events: ignore WpViewporter);
delegate_noop!(Events: ignore WpViewport);
delegate_noop!(Events: ignore ZwlrLayerShellV1);

impl Dispatch<ZwlrLayerSurfaceV1, ()> for Events {
    fn event(
        s: &mut Self,
        role: &ZwlrLayerSurfaceV1,
        event: Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            Event::Configure { serial, .. } => {
                role.ack_configure(serial);
                s.layer_ready = true;
            }
            // Closing an overlay is a revocation. Never recreate it on a
            // different output in response to a stale update.
            Event::Closed => s.changed = true,
            _ => {}
        }
    }
}

struct Surface {
    surface: WlSurface,
    role: ZwlrLayerSurfaceV1,
    viewport: Option<WpViewport>,
}

impl Drop for Surface {
    fn drop(&mut self) {
        if let Some(viewport) = &self.viewport {
            viewport.destroy();
        }
        self.role.destroy();
        self.surface.destroy();
    }
}

pub(crate) struct Layer {
    client: Client,
    index: usize,
    compositor: WlCompositor,
    shell: ZwlrLayerShellV1,
    shm: WlShm,
    viewporter: Option<WpViewporter>,
    current: Option<Surface>,
}

impl Layer {
    pub(crate) fn open(display: &Display) -> Result<Self> {
        let client = Client::open()?;
        let index = client.index(display)?;
        let output = &client.events.outputs[index];
        let viewporter = client.bind::<WpViewporter>(1);
        ensure!(
            viewporter.is_some() || output.logical_size() == display.size(),
            "scaled annotations need wp_viewporter"
        );
        Ok(Self {
            compositor: client.bind(4).context("missing Wayland compositor")?,
            shell: client.bind(4).context("annotations need wlr-layer-shell")?,
            shm: client.bind(1).context("missing Wayland shared memory")?,
            viewporter,
            client,
            index,
            current: None,
        })
    }

    pub(crate) fn paint(&mut self, image: Option<(Point, Pixmap)>) -> Result<()> {
        let c = &mut self.client;
        let Some((at, pixels)) = image else {
            self.current = None;
            return c.sync();
        };
        let q = c.queue.handle();
        let output = &c.events.outputs[self.index];
        let physical = output.pixels();
        let logical = output.logical_size();
        let convert = |axis: usize, n: i32| {
            (f64::from(n) * f64::from(logical[axis]) / f64::from(physical[axis])).round() as i32
        };
        let (w, h) = (pixels.width() as i32, pixels.height() as i32);
        let x = convert(0, at[0]).min(logical[0] - 1);
        let y = convert(1, at[1]).min(logical[1] - 1);
        let width = (convert(0, at[0] + w) - x).max(1);
        let height = (convert(1, at[1] + h) - y).max(1);
        if self.current.is_none() {
            let surface = self.compositor.create_surface(&q, ());
            let input = self.compositor.create_region(&q, ());
            surface.set_input_region(Some(&input));
            input.destroy();
            let role = self.shell.get_layer_surface(
                &surface,
                Some(&output.object),
                Level::Overlay,
                "cyberhand-annotation".into(),
                &q,
                (),
            );
            role.set_anchor(Anchor::Top | Anchor::Left);
            role.set_exclusive_zone(-1);
            role.set_keyboard_interactivity(KeyboardInteractivity::None);
            let viewport = self
                .viewporter
                .as_ref()
                .map(|v| v.get_viewport(&surface, &q, ()));
            c.events.layer_ready = false;
            self.current = Some(Surface {
                surface,
                role,
                viewport,
            });
        }
        let view = self.current.as_ref().unwrap();
        view.role.set_margin(y, 0, 0, x);
        view.role.set_size(width as u32, height as u32);
        if !c.events.layer_ready {
            // Attaching before the initial configure is a protocol error.
            view.surface.commit();
            c.wait(|e| e.layer_ready)?;
        }
        if let Some(viewport) = &view.viewport {
            viewport.set_destination(width, height);
        }

        // Only seal the size. Some wl_shm implementations request a writable
        // mapping. Each update owns a fresh file which we never read back.
        let mut file = File::from(memfd_create(
            c"cyberhand-ink",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )?);
        let bytes = crate::cursor::bgra(pixels);
        file.write_all(&bytes)?;
        fcntl_add_seals(&file, SealFlags::SHRINK | SealFlags::GROW)?;
        let pool = self
            .shm
            .create_pool(file.as_fd(), bytes.len().try_into()?, &q, ());
        let buffer = pool.create_buffer(0, w, h, w * 4, Format::Argb8888, &q, ());
        pool.destroy();
        view.surface.attach(Some(&buffer), 0, 0);
        view.surface.damage(0, 0, width, height);
        view.surface.commit();
        buffer.destroy();
        c.sync()
    }

    pub(crate) fn wait(&mut self, wake: &OwnedFd) -> Result<()> {
        let c = &mut self.client;
        loop {
            c.queue.dispatch_pending(&mut c.events)?;
            ensure!(!c.events.changed, "annotation output changed");
            c.queue.flush()?;
            let Some(guard) = c.queue.prepare_read() else {
                continue;
            };
            let mut fds = [
                PollFd::new(wake, PollFlags::IN),
                PollFd::new(&c.queue, PollFlags::IN),
            ];
            match poll(&mut fds, None) {
                Err(rustix::io::Errno::INTR) => continue,
                result => {
                    result?;
                }
            }
            if fds[0].revents().contains(PollFlags::IN) {
                rustix::io::read(wake, &mut [0; 8])?;
                return Ok(());
            }
            guard.read()?;
        }
    }
}
