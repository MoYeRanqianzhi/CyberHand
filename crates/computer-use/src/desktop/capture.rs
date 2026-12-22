//! The capture thread owns the native surface. Encoders borrow its pixels
//! during compression and keep bounded references only for quiet bands.
#[cfg(windows)]
use super::ScreenCapture;
use super::{Desktop, Display, Region};
use anyhow::{Context, Result};
use encode::Encoder;
use std::{
    sync::mpsc::{self, SyncSender, TrySendError},
    thread,
    time::Duration,
};
use tokio::sync::{Semaphore, oneshot};

mod encode;
#[cfg(windows)]
mod process;
#[cfg(windows)]
pub use process::capture_helper;

// A cancelled request cannot interrupt a native read or a running codec.
// Charge the entire worker lifetime, including its surface, against this
// limit instead of releasing the permit when the requesting future drops.
static SLOTS: Semaphore = Semaphore::const_new(2);
const IDLE: Duration = Duration::from_millis(500);

// The first reply releases the cursor as soon as the pixels are stable.
// The second delivers the image after encoding has finished.
type Encoding = oneshot::Receiver<Result<Vec<u8>>>;
type Request = oneshot::Sender<Result<Encoding>>;

// Desktop duplication needs fresh presentations to beat a direct GDI read.
// Two successive changes in JPEG length are a cheap hint of sustained motion.
// A single caret blink shouldn't load a graphics driver into a long-lived
// host. Equal lengths can defer acceleration but never skip a native read.
#[cfg(windows)]
#[derive(Default)]
struct Activity {
    last_len: Option<usize>,
    changed: bool,
}

#[cfg(windows)]
impl Activity {
    fn moving(&mut self, len: usize) -> bool {
        let changed = self.last_len.replace(len).is_some_and(|last| last != len);
        let moving = self.changed && changed;
        self.changed = changed;
        moving
    }
}

// In-process readers stay bound to one output. A crop may resize inside
// that binding. The isolated process can also switch between outputs.
pub(super) enum Worker {
    Local {
        display: Display,
        #[cfg(windows)]
        small_only: bool,
        send: SyncSender<(Region, Request)>,
    },
    #[cfg(windows)]
    Isolated(SyncSender<((Display, Region), Request)>),
    Pixels {
        display: Display,
        send: SyncSender<mpsc::Sender<Result<Vec<u8>>>>,
    },
}

impl Worker {
    fn submit(&self, display: &Display, region: Region, request: Request) -> Result<(), Request> {
        // A zero-capacity rendezvous can only succeed while the worker
        // is waiting. No request can land in an expiring worker's queue.
        fn submit_to<T>(
            send: &SyncSender<(T, Request)>,
            target: T,
            request: Request,
        ) -> Result<(), Request> {
            send.try_send((target, request)).map_err(|err| match err {
                TrySendError::Full((_, request)) | TrySendError::Disconnected((_, request)) => {
                    request
                }
            })
        }
        match self {
            #[cfg(windows)]
            Self::Isolated(send) => submit_to(send, (display.clone(), region), request),
            Self::Local {
                display: bound,
                #[cfg(windows)]
                small_only,
                send,
            } if bound == display => {
                // A thumbnail must never pull a later large GDI mapping
                // into the resident service. Route it through the helper.
                #[cfg(windows)]
                if *small_only && process::large(region) {
                    return Err(request);
                }
                submit_to(send, region, request)
            }
            _ => Err(request),
        }
    }
}

impl Desktop {
    // Keep native frame storage on a short-lived reader so a synchronous
    // host can reuse a DIB or MIT-SHM surface without managing a thread,
    // a runtime or the lifetime of the mapped pixels.
    pub(super) fn owned_frame(&self, display: &Display) -> Result<Vec<u8>> {
        let (mut reply, result) = mpsc::channel();
        if let Some(worker) = self.screenshots.take()
            && let Worker::Pixels {
                display: bound,
                send,
            } = &worker
            && bound == display
        {
            // The previous synchronous read has already returned. Wait
            // for its reader to enter recv_timeout instead of losing the
            // warm surface when the host wakes first. Send transfers the
            // only reply handle, so a failed reader disconnects the host.
            match send.send(reply) {
                Ok(()) => {
                    self.screenshots.set(Some(worker));
                    return result.recv().context("pixel reader stopped")?;
                }
                Err(unsent) => reply = unsent.0,
            }
        }

        // This synchronous entry point must never wait on an async task
        // holding a slot on the same thread. Under contention just take one
        // frame directly and release the native resources on return.
        let source = self.bound_source(display)?;
        let once = || source.open()?.owned_frame();
        let Ok(permit) = SLOTS.try_acquire() else {
            return once();
        };
        let output = source.clone();
        let (send, receive) = mpsc::sync_channel(0);
        let reader = thread::Builder::new()
            .name("cyberhand-pixels".into())
            .spawn(move || {
                let _permit = permit;
                let mut screen = match output.open() {
                    Ok(screen) => screen,
                    Err(error) => {
                        let _ = reply.send(Err(error));
                        return;
                    }
                };
                let mut reply = reply;
                #[cfg(windows)]
                let mut reads = 0u8;
                loop {
                    let frame = screen.owned_frame();
                    let failed = frame.is_err();
                    if reply.send(frame).is_err() || failed || SLOTS.available_permits() == 0 {
                        break;
                    }
                    let Ok(next) = receive.recv_timeout(IDLE) else {
                        break;
                    };
                    // Raw frames have no compressed length to signal motion.
                    // Wait for a fourth read on the same output before
                    // loading a driver. An abandoned burst never starts it.
                    #[cfg(windows)]
                    {
                        reads = reads.saturating_add(1);
                        if reads == 3 {
                            screen.prepare_stream();
                        }
                    }
                    reply = next;
                }
            });
        if reader.is_err() {
            return once();
        }
        self.screenshots.set(Some(Worker::Pixels {
            display: display.clone(),
            send,
        }));
        result.recv().context("pixel reader stopped")?
    }

    pub(crate) async fn capture_jpeg(&self, display: &Display, region: Region) -> Result<Encoding> {
        let (mut request, ready) = oneshot::channel();
        if let Some(worker) = self.screenshots.take() {
            match worker.submit(display, region, request) {
                Ok(()) => {
                    self.screenshots.set(Some(worker));
                    return ready.await.context("screenshot worker stopped")?;
                }
                Err(unsent) => request = unsent,
            }
        }

        let source = self.source(display).await?;
        let permit = SLOTS.acquire().await?;
        #[cfg(windows)]
        let output = display.clone();
        let thread = thread::Builder::new().name("cyberhand-screenshot".into());
        #[cfg(windows)]
        if self.isolate_capture && process::large(region) {
            let (send, receive) = mpsc::sync_channel(0);
            thread.spawn(move || {
                let _permit = permit;
                process::serve((output, region), request, receive);
            })?;
            self.screenshots.set(Some(Worker::Isolated(send)));
            return ready.await.context("screenshot worker stopped")?;
        }

        let (send, receive) = mpsc::sync_channel::<(Region, Request)>(0);
        thread.spawn(move || {
            let _permit = permit;
            let setup = source
                .region(region)
                .and_then(|screen| Ok((screen, Encoder::new(region.size)?)));
            let (mut screen, mut encoder) = match setup {
                Ok(pair) => pair,
                Err(e) => {
                    let _ = request.send(Err(e));
                    return;
                }
            };
            let mut at = region.at;
            #[cfg(windows)]
            let mut activity = Activity::default();
            loop {
                if request.is_closed() {
                    break;
                }
                let pixels = match screen.frame_at(at) {
                    Ok(frame) => frame,
                    Err(e) => {
                        let _ = request.send(Err(e));
                        break;
                    }
                };
                let (image, result) = oneshot::channel();
                if request.send(Ok(result)).is_err() || image.is_closed() {
                    break;
                }
                let encoded = encoder.compress(pixels).map(|jpeg| jpeg.into_owned());
                #[cfg(windows)]
                let moving = encoded
                    .as_ref()
                    .is_ok_and(|jpeg| activity.moving(jpeg.len()));
                // A failed codec need not be reusable. Retire it along
                // with the surface after delivering the error.
                let failed = encoded.is_err();
                if image.send(encoded).is_err() || failed {
                    break;
                }
                // A burst may reuse one surface. Keep the other slot
                // available for another controller or a cancelled encode.
                if SLOTS.available_permits() == 0 {
                    break;
                }
                let Ok((region, next)) = receive.recv_timeout(IDLE) else {
                    break;
                };
                if next.is_closed() {
                    break;
                }
                // Validate a new size on the bound output before allocating
                // bands. A different stride invalidates all reference pixels
                // and compressed lengths, even for an equal pixel count.
                let resized = screen.size() != region.size;
                if resized {
                    match screen
                        .resize(region)
                        .and_then(|()| Encoder::new(region.size))
                    {
                        Ok(new) => encoder = new,
                        Err(error) => {
                            let _ = next.send(Err(error));
                            break;
                        }
                    }
                }
                #[cfg(windows)]
                if resized {
                    activity = Activity::default();
                } else if moving {
                    screen.prepare_stream();
                }
                at = region.at;
                request = next;
            }
        })?;
        self.screenshots.set(Some(Worker::Local {
            display: display.clone(),
            #[cfg(windows)]
            small_only: self.isolate_capture,
            send,
        }));
        ready.await.context("screenshot worker stopped")?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::timeout;

    #[cfg(windows)]
    #[test]
    fn warm_thumbnail_cannot_bypass_capture_isolation() {
        let display = Display {
            id: "test".into(),
            origin: [0, 0],
            width: 1920,
            height: 1080,
            primary: true,
        };
        // Leave room in the channel to distinguish a policy rejection
        // from an unavailable reader, without starting a native capture.
        let (send, receive) = mpsc::sync_channel(1);
        let worker = Worker::Local {
            display: display.clone(),
            small_only: true,
            send,
        };
        let (request, _ready) = oneshot::channel();
        let request = worker
            .submit(&display, display.bounds(), request)
            .unwrap_err();
        let crop = Region {
            at: [1, 3],
            size: [321, 201],
        };
        assert!(worker.submit(&display, crop, request).is_ok());
        assert_eq!(receive.try_recv().unwrap().0, crop);
    }

    #[cfg(windows)]
    #[test]
    fn duplication_waits_for_sustained_changes() {
        let mut activity = Activity::default();
        for len in [100, 100, 105, 105, 105, 100] {
            assert!(!activity.moving(len));
        }
        assert!(activity.moving(110));
        assert!(!activity.moving(110));
        assert!(!activity.moving(120));
        assert!(activity.moving(110));
    }

    // Run with cargo test --release -p cyberhand-computer-use --lib
    // measure_jpeg_reuse -- --ignored --nocapture --test-threads=1
    #[cfg(not(debug_assertions))]
    #[test]
    #[ignore = "compares JPEG allocation strategies on synthetic frames"]
    fn measure_jpeg_reuse() -> Result<()> {
        use crate::desktop::{JpegEncoder, bgra, jpeg};
        use std::{hint::black_box, time::Instant};

        for size @ [w, h] in [[320, 200], [1280, 800], [2560, 1600]] {
            let mut encoder = JpegEncoder::new()?;
            let mut pixels = vec![245; (w * h * 4) as usize];
            // Text-sized features and a gradient exercise buffer growth.
            // The solid frame exposes any extra overhead on tiny outputs.
            for pattern in ["solid", "mixed"] {
                if pattern == "mixed" {
                    for (i, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                        let (x, y) = (i % w as usize, i / w as usize);
                        if x < w as usize / 2 {
                            if x % 9 < 5 && y % 15 < 10 {
                                p[..3].fill(27);
                            }
                        } else {
                            let fine = (i.wrapping_mul(2_654_435_761) >> 24) & 31;
                            p[..3].copy_from_slice(&[(x / 3 + fine) as u8, (y / 2) as u8, 95]);
                        }
                    }
                }
                let reference = jpeg(&pixels, size)?;
                assert_eq!(encoder.encode(bgra(&pixels, size)?)?, reference);
                let mut times = [Vec::new(), Vec::new()];
                for _ in 0..20 {
                    for i in [0, 1, 1, 0] {
                        let start = Instant::now();
                        let result = if i == 0 {
                            jpeg(black_box(&pixels), size)?
                        } else {
                            encoder.encode(bgra(black_box(&pixels), size)?)?
                        };
                        times[i].push(start.elapsed());
                        assert_eq!(result, reference);
                    }
                }
                for (label, mut samples) in ["fresh", "reuse"].into_iter().zip(times) {
                    samples.sort_unstable();
                    let ms = |i: usize| samples[i].as_secs_f64() * 1000.;
                    println!(
                        "{w}x{h} {pattern} {label} bytes={} n=40 p50_ms={:.3} p95_ms={:.3}",
                        reference.len(),
                        ms(19),
                        ms(37)
                    );
                }
            }
        }
        Ok(())
    }

    // The controller stays alive throughout. Recovering both permits proves
    // that an idle or abandoned worker dropped its surface, even if a stale
    // sender is still cached for the next request.
    async fn released() -> Result<()> {
        let _both = timeout(Duration::from_secs(5), SLOTS.acquire_many(2)).await??;
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires an interactive desktop"]
    async fn screenshot_workers_release_and_revalidate() -> Result<()> {
        let desktop = Desktop::open()?;
        let display = desktop.capture_display();
        {
            let len = display.width as usize * display.height as usize * 4;
            let first = desktop.pixels()?;
            assert_eq!(first.len(), len);
            for _ in 0..5 {
                let next = desktop.pixels()?;
                assert_eq!(next.len(), len);
                assert_ne!(next.as_ptr(), first.as_ptr());
            }
            released().await?;
            // Neither slot can make progress until the synchronous call
            // returns. It must still be able to read a fresh owned frame.
            let _both = SLOTS.acquire_many(2).await?;
            assert_eq!(desktop.pixels()?.len(), len);
        }
        let capture = || desktop.capture_jpeg(display, display.bounds());
        let encoded = capture().await?.await??;
        assert!(encoded.starts_with(&[0xff, 0xd8]) && encoded.ends_with(&[0xff, 0xd9]));
        // A burst may launch device initialization. Even if that overlaps
        // the last read, the idle worker must give up its slot.
        for _ in 0..3 {
            capture().await?.await??;
        }
        released().await?;

        // Alternate the stride without changing the pixel count, grow to
        // the full output, then shrink to an odd crop. Neither stride nor
        // JPEG headers may survive a change of shape.
        for size in [[3, 5], [5, 3], display.size(), [7, 3]] {
            let region = Region {
                at: display.origin,
                size,
            };
            let bytes = desktop.capture_jpeg(display, region).await?.await??;
            let header = turbojpeg::read_header(&bytes)?;
            assert_eq!([header.width as i32, header.height as i32], size);
        }

        // A reused surface must check the full rectangle, even when its
        // first pixel is on the original display and its size is unchanged.
        let mut crop = Region {
            at: display.origin,
            size: [2, 2],
        };
        desktop.capture_jpeg(display, crop).await?.await??;
        crop.at = display.desktop_point([display.width - 1, 0])?;
        assert!(desktop.capture_jpeg(display, crop).await.is_err());
        released().await?;

        // Exercise cancellation while the native read is in flight and
        // while the encoder already owns the captured frame.
        for _ in 0..8 {
            tokio::select! {
                biased;
                result = capture() => drop(result?),
                () = tokio::task::yield_now() => {}
            }
        }
        drop(capture().await?);
        released().await?;

        // A warm capture for another output must never supply this image.
        capture().await?.await??;
        let mut missing = desktop.capture_display().clone();
        missing.id.push_str("-unavailable");
        assert!(
            desktop
                .capture_jpeg(&missing, missing.bounds())
                .await
                .is_err()
        );
        released().await
    }
}
