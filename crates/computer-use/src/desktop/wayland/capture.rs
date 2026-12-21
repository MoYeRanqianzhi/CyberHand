//! Copy the selected output into compositor-writable shared memory. A new
//! ext session guarantees a frame even on a completely static desktop.
//! Reuse the allocation and never attach a buffer still being written.
use super::{
    Client, CopyManager, Display, Events, Grant, Point, Region, Sources, pipewire::Video,
    portal::Session,
};
use anyhow::{Context, Result, ensure};
use memmap2::Mmap;
use rustix::fs::{MemfdFlags, memfd_create};
use std::{fs::File, os::fd::AsFd, sync::Arc};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop,
    protocol::{
        wl_buffer::WlBuffer,
        wl_shm::{Format, WlShm},
        wl_shm_pool::WlShmPool,
    },
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1 as frame, ext_image_copy_capture_manager_v1::Options,
    ext_image_copy_capture_session_v1 as session,
};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1 as legacy,
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1 as Screencopy,
};

#[derive(Default)]
pub(super) struct Frame {
    size: [u32; 2],
    stride: Option<u32>,
    format: Option<Format>,
    transform: u32,
    inverted: bool,
    configured: bool,
    ready: bool,
    failed: bool,
}

#[derive(PartialEq)]
struct Layout {
    size: Point,
    stride: i32,
    format: Format,
}

impl Frame {
    fn layout(&self) -> Result<Layout> {
        let [w, h] = self.size;
        ensure!(
            w > 0 && h > 0 && w <= 65535 && h <= 65535,
            "invalid Wayland frame size"
        );
        let stride = self.stride.unwrap_or(w * 4);
        ensure!(
            stride >= w * 4 && u64::from(stride) * u64::from(h) <= i32::MAX as u64,
            "invalid Wayland frame stride"
        );
        let format = self
            .format
            .filter(|v| supported(*v))
            .context("no supported Wayland shared memory format")?;
        Ok(Layout {
            size: [w as i32, h as i32],
            stride: stride as i32,
            format,
        })
    }
}

fn supported(format: Format) -> bool {
    matches!(
        format,
        Format::Argb8888 | Format::Xrgb8888 | Format::Abgr8888 | Format::Xbgr8888
    )
}

struct Buffer {
    layout: Layout,
    buffer: WlBuffer,
    data: Mmap,
}

impl Buffer {
    fn new(layout: Layout, shm: &WlShm, q: &QueueHandle<Events>) -> Result<Self> {
        let file = File::from(memfd_create(
            c"cyberhand-frame",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )?);
        let [w, h] = layout.size;
        let bytes = layout.stride * h;
        file.set_len(bytes as u64)?;
        rustix::fs::fcntl_add_seals(
            &file,
            rustix::fs::SealFlags::SHRINK | rustix::fs::SealFlags::GROW,
        )?;
        // SAFETY: the file is sealed against size changes. The compositor
        // receives a writable buffer only between copy and the ready event.
        // A new copy requires exclusive access to the frame reader.
        let data = unsafe { Mmap::map(&file)? };
        let pool = shm.create_pool(file.as_fd(), bytes, q, ());
        let buffer = pool.create_buffer(0, w, h, layout.stride, layout.format, q, ());
        pool.destroy();
        Ok(Self {
            layout,
            buffer,
            data,
        })
    }
}
impl Drop for Buffer {
    fn drop(&mut self) {
        self.buffer.destroy();
    }
}

pub(super) fn direct(c: &Client) -> bool {
    c.global::<Sources>().is_some() && c.global::<CopyManager>().is_some()
        || c.global::<Screencopy>().is_some()
}

enum Method {
    Portal {
        video: Arc<Video>,
        session: Arc<Session>,
        current: Arc<Vec<u8>>,
    },
    Ext(Sources, CopyManager),
    Wlr(Screencopy),
}

enum Pending {
    Ext(session::ExtImageCopyCaptureSessionV1),
    Wlr(legacy::ZwlrScreencopyFrameV1),
}
impl Drop for Pending {
    fn drop(&mut self) {
        match self {
            Self::Ext(s) => s.destroy(),
            Self::Wlr(f) => f.destroy(),
        }
    }
}

pub(in crate::desktop) struct Capture {
    client: Client,
    index: usize,
    region: Region,
    method: Method,
    shm: WlShm,
    buffer: Option<Buffer>,
    packed: Vec<u8>,
}

impl Capture {
    pub(in crate::desktop) fn open(
        selected: Option<(&Display, Region)>,
        grant: Option<Grant>,
    ) -> Result<Self> {
        let client = Client::open()?;
        let (display, region) = selected.unwrap_or_else(|| {
            let d = client.primary();
            (d, d.bounds())
        });
        display.check_region(region)?;
        let index = client.index(display)?;
        let granted = match grant {
            Some(Grant::Shared(session)) => Some(session),
            None if !direct(&client) => Some(Session::open(false, || false)?),
            _ => None,
        };
        let method = if let Some(session) = granted {
            let video = session.video(&client, index, false)?;
            Method::Portal {
                session,
                video,
                current: Arc::default(),
            }
        } else {
            match (client.bind::<Sources>(1), client.bind::<CopyManager>(1)) {
                (Some(sources), Some(copy)) => Method::Ext(sources, copy),
                _ => Method::Wlr(
                    client
                        .bind::<Screencopy>(3)
                        .context("Wayland capture protocol no longer available")?,
                ),
            }
        };
        let shm = client
            .bind::<WlShm>(1)
            .context("Wayland shared memory unavailable")?;
        Ok(Self {
            client,
            index,
            region,
            method,
            shm,
            buffer: None,
            packed: Vec::new(),
        })
    }
    pub(in crate::desktop) fn frame(&mut self) -> Result<&[u8]> {
        self.frame_at(self.region.at)
    }
    pub(in crate::desktop) fn size(&self) -> Point {
        self.region.size
    }
    pub(in crate::desktop) fn resize(&mut self, region: Region) -> Result<()> {
        self.client.displays[self.index].check_region(region)?;
        self.region = region;
        Ok(())
    }
    pub(in crate::desktop) fn frame_at(&mut self, origin: Point) -> Result<&[u8]> {
        let c = &mut self.client;
        let area = Region {
            at: origin,
            size: self.region.size,
        };
        let display = &c.displays[self.index];
        display.check_region(area)?;
        let offset = display.local_point(origin)?;
        let pixels = display.size();
        let output = &c.events.outputs[self.index];
        let q = c.queue.handle();
        c.events.frame = Frame::default();
        let pending = match &mut self.method {
            Method::Portal {
                session,
                video,
                current,
            } => {
                session.check()?;
                *current = video.frame()?;
                // A frozen last image must never survive a revoked grant
                // or a monitor reconfiguration during negotiation.
                c.sync()?;
                session.check()?;
                return convert(
                    current,
                    pixels,
                    pixels[0] as usize * 4,
                    pixels,
                    Region {
                        at: offset,
                        size: area.size,
                    },
                    0,
                    false,
                    false,
                    &mut self.packed,
                );
            }
            Method::Ext(manager, copy) => {
                let source = manager.create_source(&output.object, &q, ());
                let session = copy.create_session(&source, Options::empty(), &q, ());
                source.destroy();
                Pending::Ext(session)
            }
            Method::Wlr(manager) => {
                c.events.frame.transform = output.transform;
                Pending::Wlr(manager.capture_output(0, &output.object, &q, ()))
            }
        };
        c.wait(|e| e.frame.configured || e.frame.failed)?;
        ensure!(!c.events.frame.failed, "Wayland output capture rejected");
        let layout = c.events.frame.layout()?;
        if self.buffer.as_ref().is_none_or(|b| b.layout != layout) {
            self.buffer = Some(Buffer::new(layout, &self.shm, &q)?);
        }
        let buffer = self.buffer.as_ref().unwrap();
        let frame = match &pending {
            Pending::Wlr(f) => {
                f.copy(&buffer.buffer);
                None
            }
            Pending::Ext(session) => {
                let f = session.create_frame(&q, ());
                f.attach_buffer(&buffer.buffer);
                f.damage_buffer(0, 0, buffer.layout.size[0], buffer.layout.size[1]);
                f.capture();
                Some(f)
            }
        };
        let result = c.wait(|e| e.frame.ready || e.frame.failed);
        if let Some(f) = frame {
            f.destroy()
        }
        drop(pending);
        if result.is_err() || c.events.frame.failed {
            // A timed-out write has no completion fence. Retire both the
            // mapping and its wl_buffer before allowing another request.
            self.buffer = None;
            result?;
            anyhow::bail!("Wayland compositor failed to copy the screen")
        }
        let b = self.buffer.as_ref().unwrap();
        let frame = &c.events.frame;
        let swap = matches!(b.layout.format, Format::Abgr8888 | Format::Xbgr8888);
        convert(
            &b.data,
            b.layout.size,
            b.layout.stride as usize,
            pixels,
            Region {
                at: offset,
                size: area.size,
            },
            frame.transform,
            frame.inverted,
            swap,
            &mut self.packed,
        )
    }
}

// Convert the compositor's buffer orientation into the same pixel grid
// exposed by Display. A tightly packed unrotated image can be borrowed
// directly, including a crop spanning complete scanlines.
#[allow(clippy::too_many_arguments)]
fn convert<'a>(
    data: &'a [u8],
    [w, h]: Point,
    stride: usize,
    display: Point,
    area: Region,
    transform: u32,
    inverted: bool,
    swap: bool,
    packed: &'a mut Vec<u8>,
) -> Result<&'a [u8]> {
    let [left, top] = area.at;
    let [width, height] = area.size;
    ensure!(
        transform <= 7 && (if transform & 1 != 0 { [h, w] } else { [w, h] }) == display,
        "Wayland capture dimensions changed"
    );
    let pitch = width as usize * 4;
    let bytes = pitch * height as usize;
    if transform == 0 && !inverted && !swap && pitch == stride {
        let start = top as usize * stride;
        return Ok(&data[start..start + bytes]);
    }
    packed.resize(bytes, 0);
    for (y, row) in packed.chunks_exact_mut(pitch).enumerate() {
        let y = y as i32 + top;
        if transform == 0 {
            let sy = if inverted { h - 1 - y } else { y };
            let start = sy as usize * stride + left as usize * 4;
            row.copy_from_slice(&data[start..start + pitch]);
        } else {
            for (x, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let x = x as i32 + left;
                // The event reports the transform already applied to the
                // buffer. Look up each display pixel in that orientation.
                // A reflection is applied before the rotation.
                let x = if transform & 4 != 0 {
                    display[0] - 1 - x
                } else {
                    x
                };
                let (sx, mut sy) = match transform & 3 {
                    0 => (x, y),
                    1 => (y, h - 1 - x),
                    2 => (w - 1 - x, h - 1 - y),
                    _ => (w - 1 - y, x),
                };
                if inverted {
                    sy = h - 1 - sy;
                }
                let i = sy as usize * stride + sx as usize * 4;
                p.copy_from_slice(&data[i..i + 4]);
            }
        }
        if swap {
            for p in row.as_chunks_mut::<4>().0 {
                p.swap(0, 2)
            }
        }
    }
    Ok(packed)
}

delegate_noop!(Events: ignore WlBuffer);
delegate_noop!(Events: ignore WlShm);
delegate_noop!(Events: ignore WlShmPool);
delegate_noop!(Events: ignore Screencopy);

impl Dispatch<session::ExtImageCopyCaptureSessionV1, ()> for Events {
    fn event(
        s: &mut Self,
        _: &session::ExtImageCopyCaptureSessionV1,
        event: session::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let f = &mut s.frame;
        match event {
            session::Event::BufferSize { width, height } => f.size = [width, height],
            session::Event::ShmFormat {
                format: WEnum::Value(format),
            } if supported(format)
                && (f.format.is_none()
                    || matches!(format, Format::Argb8888 | Format::Xrgb8888)) =>
            {
                f.format = Some(format)
            }
            session::Event::Done => f.configured = true,
            session::Event::Stopped => f.failed = true,
            _ => (),
        }
    }
}
impl Dispatch<frame::ExtImageCopyCaptureFrameV1, ()> for Events {
    fn event(
        s: &mut Self,
        _: &frame::ExtImageCopyCaptureFrameV1,
        event: frame::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            frame::Event::Transform { transform } => s.frame.transform = transform.into(),
            frame::Event::Ready => s.frame.ready = true,
            frame::Event::Failed { .. } => s.frame.failed = true,
            _ => (),
        }
    }
}
impl Dispatch<legacy::ZwlrScreencopyFrameV1, ()> for Events {
    fn event(
        s: &mut Self,
        object: &legacy::ZwlrScreencopyFrameV1,
        event: legacy::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let f = &mut s.frame;
        match event {
            legacy::Event::Buffer {
                format,
                width,
                height,
                stride,
            } => {
                f.size = [width, height];
                f.stride = Some(stride);
                f.format = format.into_result().ok();
                f.configured = object.version() < 3;
            }
            legacy::Event::BufferDone => f.configured = true,
            legacy::Event::Flags { flags } => f.inverted = u32::from(flags) & 1 != 0,
            legacy::Event::Ready { .. } => f.ready = true,
            legacy::Event::Failed => f.failed = true,
            _ => (),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padded_and_rotated_tiles_keep_their_channels() -> Result<()> {
        // Two rows of three pixels. The last four bytes of each row are
        // padding and must never be exposed to the image encoder.
        let data: Vec<_> = [1, 2, 3, 9, 4, 5, 6, 9]
            .into_iter()
            .flat_map(|x| [x, 0, 7, 0])
            .collect();
        let mut packed = Vec::new();
        for (transform, expected) in [
            (0, [1, 2, 3, 4, 5, 6]),
            (1, [4, 1, 5, 2, 6, 3]),
            (2, [6, 5, 4, 3, 2, 1]),
            (3, [3, 6, 2, 5, 1, 4]),
            (4, [3, 2, 1, 6, 5, 4]),
            (5, [1, 4, 2, 5, 3, 6]),
            (6, [4, 5, 6, 1, 2, 3]),
            (7, [6, 3, 5, 2, 4, 1]),
        ] {
            let size = if transform & 1 == 0 { [3, 2] } else { [2, 3] };
            let pixels = convert(
                &data,
                [3, 2],
                16,
                size,
                Region { at: [0, 0], size },
                transform,
                false,
                true,
                &mut packed,
            )?;
            for (pixel, n) in pixels.as_chunks::<4>().0.iter().zip(expected) {
                assert_eq!(*pixel, [7, 0, n, 0]);
            }
        }
        assert_eq!(
            convert(
                &data,
                [3, 2],
                16,
                [3, 2],
                Region {
                    at: [1, 0],
                    size: [2, 1]
                },
                0,
                true,
                false,
                &mut packed
            )?,
            &[5, 0, 7, 0, 6, 0, 7, 0]
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires an isolated Wayland output displaying red/green/blue/yellow quadrants"]
    fn compositor_frames() -> Result<()> {
        ensure!(std::env::var("CYBERHAND_TEST_WAYLAND").as_deref() == Ok("1"));
        for legacy in [false, true] {
            let mut c = Capture::open(None, None)?;
            if legacy {
                let Some(manager) = c.client.bind::<Screencopy>(3) else {
                    continue;
                };
                c.method = Method::Wlr(manager);
            }
            let [w, h] = c.size();
            let origin = c.region.at;
            for _ in 0..3 {
                let bytes = c.frame()?;
                assert_eq!(bytes.len(), (w * h * 4) as usize);
                for (x, y, bgr) in [
                    (1, 1, [0, 0, 255]),
                    (3, 1, [0, 255, 0]),
                    (1, 3, [255, 0, 0]),
                    (3, 3, [0, 255, 255]),
                ] {
                    let i = ((y * h / 4 * w + x * w / 4) * 4) as usize;
                    assert_eq!(bytes[i..i + 3], bgr, "legacy={legacy} at {x},{y}");
                }
            }
            c.resize(Region {
                at: [origin[0] + w / 2 + 3, origin[1] + h / 2 + 3],
                size: [13, 7],
            })?;
            assert!(
                c.frame()?
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|p| p[..3] == [0, 255, 255])
            );
        }
        Ok(())
    }
}
