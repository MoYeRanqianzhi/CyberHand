//! Click-through ink above one native output. A layer surface carries no
//! keyboard focus, exclusive work area or pointer region. Its connection is
//! independent of the agent's capture/input grant and any Xwayland server.
use super::{Client, Display, Events, Point};
use crate::{
    annotation::Overlay,
    cursor::{Wake, bgra},
};
use anyhow::{Context, Result, ensure};
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
use std::{fs::File, io::Write, os::fd::AsFd, time::Instant};
use tiny_skia::{Pixmap, Transform};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, delegate_noop,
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
    zwlr_layer_shell_v1::{Layer as Position, ZwlrLayerShellV1 as Shell},
    zwlr_layer_surface_v1::{
        self as layer, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1 as Role,
    },
};

#[derive(Default)]
pub(super) struct State {
    configured: bool,
    closed: bool,
}

impl Dispatch<Role, ()> for Events {
    fn event(
        s: &mut Self,
        role: &Role,
        event: layer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            layer::Event::Configure { serial, .. } => {
                role.ack_configure(serial);
                s.layer.configured = true;
            }
            layer::Event::Closed => s.layer.closed = true,
            _ => (),
        }
    }
}

delegate_noop!(Events: ignore WlCompositor);
delegate_noop!(Events: ignore WlRegion);
delegate_noop!(Events: ignore WlSurface);
delegate_noop!(Events: ignore Shell);
delegate_noop!(Events: ignore WpViewporter);
delegate_noop!(Events: ignore WpViewport);

struct Surface {
    object: WlSurface,
    role: Role,
    viewport: Option<WpViewport>,
}

impl Drop for Surface {
    fn drop(&mut self) {
        if let Some(v) = &self.viewport {
            v.destroy();
        }
        self.role.destroy();
        self.object.destroy();
    }
}

/// A crop can start between two logical pixels. Round both logical edges
/// outwards and pad with transparent *physical* pixels. Merely rounding the
/// origin shifts a thin line and stretching the crop distorts pinned images.
#[derive(Debug, PartialEq)]
struct Axis {
    start: i32,
    extent: i32,
    padding: i32,
    pixels: i32,
}

fn axis(at: i32, size: i32, pixels: i32, logical: i32) -> Axis {
    let p = i64::from(pixels);
    let l = i64::from(logical);
    let start = i64::from(at) * l / p;
    let end = (i64::from(at + size) * l + p - 1) / p;
    let physical = |x: i64| ((x * p + l / 2) / l) as i32;
    Axis {
        start: start as i32,
        extent: (end - start) as i32,
        padding: at - physical(start),
        pixels: physical(end) - physical(start),
    }
}

pub(crate) struct Layer {
    client: Client,
    index: usize,
    shell: Shell,
    compositor: WlCompositor,
    shm: WlShm,
    viewporter: Option<WpViewporter>,
    surface: Option<Surface>,
}

impl Layer {
    pub(crate) fn new(display: &Display) -> Result<Self> {
        let client = Client::open()?;
        let index = client.index(display)?;
        Ok(Self {
            shell: client
                .bind(4)
                .context("screen annotations require Wayland layer-shell")?,
            compositor: client.bind(4).context("missing wl_compositor")?,
            shm: client.bind(1).context("missing wl_shm")?,
            viewporter: client.bind(1),
            client,
            index,
            surface: None,
        })
    }

    fn check(&self) -> Result<()> {
        ensure!(
            !self.client.events.changed && !self.client.events.layer.closed,
            "Wayland annotation output closed or changed"
        );
        Ok(())
    }

    fn configure(&mut self, x: &Axis, y: &Axis) -> Result<()> {
        let c = &mut self.client;
        let output = &c.events.outputs[self.index];
        let new = self.surface.is_none();
        if new {
            c.events.layer = State::default();
            let q = &c.queue.handle();
            let object = self.compositor.create_surface(q, ());
            let role = self.shell.get_layer_surface(
                &object,
                Some(&output.object),
                Position::Overlay,
                "cyberhand-annotations".into(),
                q,
                (),
            );
            role.set_anchor(Anchor::Top | Anchor::Left);
            role.set_exclusive_zone(-1);
            role.set_keyboard_interactivity(KeyboardInteractivity::None);
            let empty = self.compositor.create_region(q, ());
            object.set_input_region(Some(&empty));
            empty.destroy();
            let viewport = self
                .viewporter
                .as_ref()
                .map(|v| v.get_viewport(&object, q, ()));
            self.surface = Some(Surface {
                object,
                role,
                viewport,
            });
        }
        let s = self.surface.as_ref().unwrap();
        s.role.set_size(x.extent as u32, y.extent as u32);
        s.role.set_margin(y.start, 0, 0, x.start);
        if let Some(viewport) = &s.viewport {
            viewport.set_destination(x.extent, y.extent);
        } else {
            let scale = output.scale;
            ensure!(
                i64::from(x.extent) * i64::from(scale) == i64::from(x.pixels)
                    && i64::from(y.extent) * i64::from(scale) == i64::from(y.pixels)
                    && (scale == 1 || s.object.version() >= 3),
                "scaled Wayland annotations require wp_viewporter"
            );
            if scale != 1 {
                s.object.set_buffer_scale(scale);
            }
        }
        if new {
            // Layer shell forbids attaching even an empty image before the
            // initial configure. The dispatch handler acknowledges the serial.
            s.object.commit();
            c.wait(|e| e.layer.configured || e.layer.closed)?;
        }
        self.check()
    }
}

impl Overlay for Layer {
    fn wait(&mut self, wake: &Wake, deadline: Option<Instant>) -> Result<()> {
        let c = &mut self.client;
        c.queue.flush()?;
        if let Some(read) = c.queue.prepare_read()
            && wake.wait_with(&c.queue, deadline)?
        {
            read.read()?;
        }
        c.queue.dispatch_pending(&mut c.events)?;
        self.check()
    }

    fn hide(&mut self) -> Result<()> {
        // Retire the role as well as the buffer. Mapping a layer again
        // requires the initial bufferless commit and configure handshake.
        self.surface.take();
        self.client.sync()
    }

    fn present(&mut self, pix: Pixmap, origin: Point) -> Result<()> {
        let display = &self.client.displays[self.index];
        let [left, top] = display.local_point(origin)?;
        let [w, h] = self.client.events.outputs[self.index].logical_size();
        let x = axis(left, pix.width() as i32, display.width, w);
        let y = axis(top, pix.height() as i32, display.height, h);
        let pix = if x.pixels == pix.width() as i32 && y.pixels == pix.height() as i32 {
            pix
        } else {
            ensure!(
                i64::from(x.pixels) * i64::from(y.pixels) <= 20 * 1024 * 1024,
                "scaled Wayland annotation area too large"
            );
            let mut padded = Pixmap::new(x.pixels as u32, y.pixels as u32)
                .context("invalid Wayland annotation size")?;
            padded.draw_pixmap(
                x.padding,
                y.padding,
                pix.as_ref(),
                &Default::default(),
                Transform::identity(),
                None,
            );
            padded
        };
        self.configure(&x, &y)?;
        // Each commit owns immutable storage. No memory can be reused
        // while a deferred compositor frame may still read that storage.
        let mut file = File::from(memfd_create(
            c"cyberhand-ink",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )?);
        let bytes = bgra(pix);
        file.write_all(&bytes)?;
        fcntl_add_seals(&file, SealFlags::SHRINK | SealFlags::GROW)?;
        let q = self.client.queue.handle();
        let pool = self
            .shm
            .create_pool(file.as_fd(), bytes.len().try_into()?, &q, ());
        let buffer = pool.create_buffer(
            0,
            x.pixels,
            y.pixels,
            x.pixels * 4,
            Format::Argb8888,
            &q,
            (),
        );
        pool.destroy();
        let surface = &self.surface.as_ref().unwrap().object;
        surface.attach(Some(&buffer), 0, 0);
        surface.damage(0, 0, x.extent, y.extent);
        surface.commit();
        buffer.destroy();
        self.client.sync()?;
        self.check()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn odd_physical_origins_preserve_every_source_pixel() {
        assert_eq!(
            axis(301, 44, 1280, 640),
            Axis {
                start: 150,
                extent: 23,
                padding: 1,
                pixels: 46
            }
        );
        for logical in [1280, 1024, 853, 640, 427] {
            for at in 0..1280 {
                for size in [1, (1280 - at).min(37), 1280 - at] {
                    let x = axis(at, size, 1280, logical);
                    assert!(x.start >= 0 && x.start + x.extent <= logical);
                    assert!(x.padding >= 0 && x.pixels >= x.padding + size);
                }
            }
        }
    }
}
