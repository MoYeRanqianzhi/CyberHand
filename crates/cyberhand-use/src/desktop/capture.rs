//! Keep the native surface and JPEG encoder on the same thread. A frame can
//! then go directly from GDI or MIT-SHM to the codec without a BGRA copy.
use super::{Desktop, Display, ScreenCapture, jpeg};
use anyhow::{Context, Result};
use std::{
    sync::mpsc::{self, SyncSender, TrySendError},
    thread,
    time::Duration,
};
use tokio::sync::{Semaphore, oneshot};

// A cancelled request cannot interrupt a native read or a running codec.
// Charge the entire worker lifetime, including its surface, against this
// limit instead of releasing the permit when the requesting future drops.
static SLOTS: Semaphore = Semaphore::const_new(2);
const IDLE: Duration = Duration::from_millis(500);

// The first reply releases the cursor as soon as the pixels are stable.
// The second delivers the image after encoding has finished.
type Encoding = oneshot::Receiver<Result<Vec<u8>>>;
type Request = oneshot::Sender<Result<Encoding>>;

pub(super) struct Worker {
    display: Display,
    request: SyncSender<Request>,
}

impl Desktop {
    pub(crate) async fn capture_jpeg(&self) -> Result<Encoding> {
        let display = self.capture_display();
        let (mut request, ready) = oneshot::channel();
        if let Some(worker) = self.screenshots.take().filter(|w| w.display == *display) {
            // A zero-capacity rendezvous can only succeed while the worker
            // is waiting. No request can land in an expiring worker's queue.
            match worker.request.try_send(request) {
                Ok(()) => {
                    self.screenshots.set(Some(worker));
                    return ready.await.context("screenshot worker stopped")?;
                }
                Err(TrySendError::Full(r) | TrySendError::Disconnected(r)) => request = r,
            }
        }

        let permit = SLOTS.acquire().await?;
        let (send, receive) = mpsc::sync_channel(0);
        let output = display.clone();
        thread::Builder::new()
            .name("cyberhand-screenshot".into())
            .spawn(move || {
                let _permit = permit;
                let mut screen = match ScreenCapture::for_display(&output) {
                    Ok(screen) => screen,
                    Err(e) => {
                        let _ = request.send(Err(e));
                        return;
                    }
                };
                loop {
                    if request.is_closed() {
                        break;
                    }
                    let pixels = match screen.frame() {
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
                    if image.send(jpeg(pixels, output.size())).is_err() {
                        break;
                    }
                    // A burst may reuse one surface. Keep the other slot
                    // available for another controller or a cancelled encode.
                    if SLOTS.available_permits() == 0 {
                        break;
                    }
                    let Ok(next) = receive.recv_timeout(IDLE) else {
                        break;
                    };
                    request = next;
                }
            })?;
        self.screenshots.set(Some(Worker {
            display: display.clone(),
            request: send,
        }));
        ready.await.context("screenshot worker stopped")?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::timeout;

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
        let mut desktop = Desktop::open()?;
        let encoded = desktop.capture_jpeg().await?.await??;
        assert!(encoded.starts_with(&[0xff, 0xd8]) && encoded.ends_with(&[0xff, 0xd9]));
        released().await?;

        // Exercise cancellation while the native read is in flight and
        // while the encoder already owns the captured frame.
        for _ in 0..8 {
            tokio::select! {
                biased;
                result = desktop.capture_jpeg() => drop(result?),
                () = tokio::task::yield_now() => {}
            }
        }
        drop(desktop.capture_jpeg().await?);
        released().await?;

        // A warm capture for another output must never supply this image.
        desktop.capture_jpeg().await?.await??;
        let mut missing = desktop.capture_display().clone();
        missing.id.push_str("-unavailable");
        desktop.selected = Some(missing);
        assert!(desktop.capture_jpeg().await.is_err());
        released().await
    }
}
