//! One bounded command queue and native owner thread per active board. An
//! idle host pays for neither a hook nor a window. The renderer can sleep on
//! native messages between edits, with deadlines only for effects and expiry.
use super::{Edit, Kind, render::Renderer, scene::Scope};
use crate::{
    config::Stop,
    cursor::{Wake, Window},
    desktop::{self, Display, Point, StopToken, Takeover},
    operator::Operator,
};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tiny_skia::Pixmap;
use tokio::sync::{oneshot, watch};

// Annotation surfaces have no pointer tracking or cursor ownership.
// Native Wayland has its own role and must never open an Xwayland window,
// even if the compositor also exports DISPLAY.
pub(crate) trait Overlay {
    fn alpha(&self) -> bool {
        true
    }
    fn pump(&self) {}
    fn wait(&mut self, wake: &Wake, deadline: Option<Instant>) -> Result<()>;
    fn hide(&mut self) -> Result<()>;
    fn present(&mut self, pixels: Pixmap, origin: Point) -> Result<()>;
}

impl Overlay for Window {
    fn alpha(&self) -> bool {
        self.alpha()
    }
    fn pump(&self) {
        self.pump()
    }
    fn wait(&mut self, wake: &Wake, deadline: Option<Instant>) -> Result<()> {
        self.wait(wake, deadline)
    }
    fn hide(&mut self) -> Result<()> {
        Window::hide(self, true)
    }
    fn present(&mut self, pixels: Pixmap, origin: Point) -> Result<()> {
        self.upload(pixels, origin)?;
        self.reveal(false)
    }
}

fn overlay(_display: &Display) -> Result<Box<dyn Overlay>> {
    #[cfg(target_os = "linux")]
    if desktop::is_wayland() {
        return Ok(Box::new(desktop::wayland::Layer::new(_display)?));
    }
    Ok(Box::new(Window::annotation()?))
}

/// A host may shade the freshly rasterized artwork without sampling screen
/// content, changing input regions or replacing the platform compositor.
/// RGBA channels are premultiplied. Keep the alpha invariant on output.
pub struct Frame<'a> {
    pub pixels: &'a mut [u8],
    pub width: usize,
    pub origin: Point,
    pub elapsed: Duration,
    /// Unstyled bitmap rectangles in frame-local pixels. A host can
    /// protect the exact colors of a pinned image from its material.
    pub pictures: &'a [desktop::Region],
}

/// Called on the native owner thread for a short burst after a change.
/// The final frame stays visible without scheduling periodic repaints.
pub type Painter = fn(&mut Frame<'_>);

const EFFECT: Duration = Duration::from_millis(900);
const STEP: Duration = Duration::from_millis(33);
const MAX_SCOPES: usize = 32;

/// User-facing summary. Excludes every path, label and pinned pixel.
/// Use the per-isolation list operation to inspect individual strokes.
#[derive(Debug, Serialize)]
pub struct Isolation {
    pub isolation: String,
    pub layers: Vec<LayerInfo>,
    pub undo: usize,
    pub redo: usize,
    pub saved: usize,
    pub can_restore: bool,
}

#[derive(Debug, Serialize)]
pub struct LayerInfo {
    pub layer: String,
    pub visible: bool,
    pub strokes: usize,
}

/// One drawing and the marks in the layer selected by the user. The
/// overview and details describe the same instant, even during edits.
pub struct Drawing {
    pub summary: Isolation,
    pub strokes: Vec<StrokeInfo>,
}

/// Identifying details for a local editor. A menu should not have to
/// hold image allocations or thousands of path vertices to delete a mark.
pub struct StrokeInfo {
    pub id: String,
    pub kind: Kind,
    pub display: String,
    pub start: Point,
    pub end: Point,
    pub text: Option<String>,
    pub image_size: Option<Point>,
}

enum Command {
    Apply {
        isolation: String,
        display: Option<String>,
        edits: Vec<Edit>,
        stop: Stop,
    },
    RestoreAll(Stop),
    StashAll,
    Overview(oneshot::Sender<Vec<Isolation>>),
    Inspect {
        isolation: String,
        layer: Option<String>,
        reply: oneshot::Sender<Option<Drawing>>,
    },
    Style(Option<Painter>),
    Capture,
}

struct Request {
    epoch: u64,
    command: Command,
    reply: oneshot::Sender<Result<Value>>,
}

struct Signal {
    wake: Wake,
    captures: Arc<AtomicUsize>,
    needs_hide: AtomicBool,
    stopped: watch::Sender<()>,
    // A stop must invalidate work already queued, including a long batch
    // that was still rasterizing when the user asked for a blank desktop.
    epoch: AtomicU64,
}

impl Signal {
    fn stop(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
        self.stopped.send_replace(());
        self.wake.notify();
    }
}

struct Worker {
    tx: Option<mpsc::SyncSender<Request>>,
    signal: Arc<Signal>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.tx.take();
        self.signal.wake.notify();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Worker {
    fn start(painter: Option<Painter>, captures: Arc<AtomicUsize>) -> Result<Self> {
        let (tx, rx) = mpsc::sync_channel(16);
        let signal = Arc::new(Signal {
            wake: Wake::new()?,
            captures,
            needs_hide: AtomicBool::new(false),
            stopped: watch::channel(()).0,
            epoch: AtomicU64::new(0),
        });
        let send = signal.clone();
        let thread = thread::Builder::new()
            .name("cyberhand-annotations".into())
            .spawn(move || {
                let mut engine = Engine::new(send, painter);
                engine.run(rx);
            })?;
        Ok(Self {
            tx: Some(tx),
            signal,
            thread: Some(thread),
        })
    }

    fn send(&self, command: Command) -> Result<oneshot::Receiver<Result<Value>>> {
        self.send_at(command, None)
    }

    fn send_at(
        &self,
        command: Command,
        issued: Option<u64>,
    ) -> Result<oneshot::Receiver<Result<Value>>> {
        let (reply, rx) = oneshot::channel();
        let epoch = issued.unwrap_or_else(|| self.signal.epoch.load(Ordering::Acquire));
        self.tx
            .as_ref()
            .unwrap()
            .try_send(Request {
                epoch,
                command,
                reply,
            })
            .map_err(|_| {
                anyhow::anyhow!("annotation queue unavailable. Check the drawing before retrying.")
            })?;
        self.signal.wake.notify();
        Ok(rx)
    }
}

#[derive(Default)]
struct Control {
    worker: Option<Worker>,
    painter: Option<Painter>,
    image_pixels: Arc<AtomicUsize>,
    captures: Arc<AtomicUsize>,
}

impl Control {
    fn worker(&mut self) -> Result<&Worker> {
        if self.worker.is_none() {
            self.worker = Some(Worker::start(self.painter, self.captures.clone())?);
        }
        Ok(self.worker.as_ref().unwrap())
    }
}

/// Clone this handle to share native resources between concurrent agents.
/// The last handle releases all windows, volatile checkpoints and listeners.
/// A stopped drawing can be restored only by a subsequent explicit command.
#[derive(Clone, Default)]
pub struct Board(Arc<Mutex<Control>>);

/// Hold through the native pixel read. Overlapping readers keep ink hidden
/// until the last guard drops, including on cancellation or an error.
#[must_use = "keep the guard alive until the screen has been read"]
pub struct CaptureGuard {
    board: Board,
    _peer: Option<crate::ipc::Client>,
}

impl Drop for CaptureGuard {
    fn drop(&mut self) {
        let c = self.board.0.lock().unwrap();
        // No blocking send in Drop. Even a full drawing queue must allow
        // a cancelled reader to release the overlay and the control lock.
        if c.captures.fetch_sub(1, Ordering::SeqCst) == 1
            && let Some(worker) = &c.worker
            && worker.signal.needs_hide.load(Ordering::SeqCst)
        {
            worker.signal.wake.notify();
        }
    }
}

impl Board {
    /// Subscribe before drawing to receive the next safety stop, even if
    /// the application is idle. This shares the board's keyboard listener.
    pub fn stop_events(&self) -> Result<watch::Receiver<()>> {
        Ok(self.0.lock().unwrap().worker()?.signal.stopped.subscribe())
    }

    /// Exclude this board from a custom screen reader. In-process hosts
    /// pass None. Only clients using a separate desktop service need its
    /// home path, and absence of a running peer never starts a service.
    pub async fn hide_for_capture(
        &self,
        service: Option<&std::path::Path>,
    ) -> Result<CaptureGuard> {
        let pending = {
            let c = self.0.lock().unwrap();
            // Publish the reader even before the first window exists.
            // A racing first paint publishes needs_hide before reading
            // this count. One side must observe the other in that order.
            c.captures.fetch_add(1, Ordering::SeqCst);
            c.worker
                .as_ref()
                .filter(|w| w.signal.needs_hide.load(Ordering::SeqCst))
                .map(|w| w.send(Command::Capture))
        };
        // Install before any fallible step so queue pressure and cancelled
        // acknowledgements release the same reservation as a normal read.
        let mut guard = CaptureGuard {
            board: self.clone(),
            _peer: None,
        };
        if let Some(rx) = pending {
            rx?.await.context("annotation renderer stopped")??;
        }
        if let Some(home) = service {
            guard._peer = crate::ipc::hide_annotations(home).await?;
        }
        Ok(guard)
    }
    fn send(&self, cmd: Command) -> Result<oneshot::Receiver<Result<Value>>> {
        self.0.lock().unwrap().worker()?.send(cmd)
    }

    /// Apply one atomic batch. An omitted display uses signed global pixels.
    /// The host binds isolation to a conversation UUID rather than trusting
    /// a model-supplied identity. No physical input lease is acquired.
    pub async fn apply(
        &self,
        isolation: &str,
        display: Option<&str>,
        edits: Vec<Edit>,
        stop: &Stop,
    ) -> Result<Value> {
        ensure!(
            crate::session::valid(isolation),
            "expected a conversation UUID for annotation isolation"
        );
        ensure!(
            (1..=256).contains(&edits.len()),
            "expected 1..256 annotation edits"
        );
        stop.validate()?;
        // Decoding can be slower than the safety shortcut. Keep it off the
        // native event loop and reject the result if a stop raced the decode.
        let (edits, decoded_epoch) = if edits.iter().any(|e| e.data.is_some()) {
            ensure!(
                edits
                    .iter()
                    .filter_map(|e| e.data.as_ref())
                    .map(super::Picture::encoded_len)
                    .sum::<usize>()
                    <= super::MAX_BYTES,
                "annotation images exceed 8 MiB per batch"
            );
            let (budget, epoch) = {
                let mut c = self.0.lock().unwrap();
                (
                    c.image_pixels.clone(),
                    c.worker()?.signal.epoch.load(Ordering::Acquire),
                )
            };
            let decode = move || -> Result<_> {
                let mut edits = edits;
                for e in &mut edits {
                    if let Some(picture) = &mut e.data {
                        ensure!(e.kind == Kind::Image, "data requires image");
                        picture.decode(&budget)?;
                    }
                }
                Ok(edits)
            };
            let decoded = if let Ok(rt) = tokio::runtime::Handle::try_current() {
                rt.spawn_blocking(decode).await??
            } else {
                decode()?
            };
            (decoded, Some(epoch))
        } else {
            (edits, None)
        };
        let request = Command::Apply {
            isolation: isolation.into(),
            display: display.map(str::to_owned),
            edits,
            stop: stop.clone(),
        };
        let result = self
            .0
            .lock()
            .unwrap()
            .worker()?
            .send_at(request, decoded_epoch)?;
        result.await.context("annotation renderer stopped")?
    }

    /// A trusted user control can withdraw all agents at once. This is a
    /// priority signal, so even a saturated command queue cannot delay it.
    pub fn safety_stop(&self) {
        if let Some(worker) = &self.0.lock().unwrap().worker {
            worker.signal.stop();
        }
    }

    /// List drawings with strokes (including hidden ones) or saved copies.
    /// A cleared drawing is still editable by its original UUID while its
    /// history is retained. The overview exposes no geometry or image data.
    pub async fn overview(&self) -> Result<Vec<Isolation>> {
        let (tx, rx) = oneshot::channel();
        let queued = {
            let c = self.0.lock().unwrap();
            let Some(worker) = &c.worker else {
                return Ok(Vec::new());
            };
            worker.send(Command::Overview(tx))?
        };
        queued.await.context("annotation renderer stopped")??;
        Ok(rx.await?)
    }

    /// Inspect a specific drawing for a trusted local UI. Omit the layer
    /// to get only the summary, including undo/redo after the last mark
    /// disappears. Unknown sessions return None without starting a worker.
    pub async fn inspect(&self, isolation: &str, layer: Option<&str>) -> Result<Option<Drawing>> {
        let (tx, rx) = oneshot::channel();
        let queued = {
            let c = self.0.lock().unwrap();
            let Some(worker) = &c.worker else {
                return Ok(None);
            };
            worker.send(Command::Inspect {
                isolation: isolation.into(),
                layer: layer.map(str::to_owned),
                reply: tx,
            })?
        };
        queued.await.context("annotation renderer stopped")??;
        Ok(rx.await?)
    }

    /// Withdraw all drawings without interrupting the running agent. Unlike
    /// a safety stop, this is ordered with ordinary edits on the same queue.
    pub async fn stash_all(&self) -> Result<Value> {
        self.send(Command::StashAll)?
            .await
            .context("annotation renderer stopped")?
    }

    /// Restore only empty isolations. Active drawings are never overwritten.
    /// Do not expose this cross-conversation operation to a model.
    pub async fn restore_all(&self, stop: &Stop) -> Result<Value> {
        stop.validate()?;
        self.send(Command::RestoreAll(stop.clone()))?
            .await
            .context("annotation renderer stopped")?
    }

    /// Retint the current board immediately, or remember the painter for its
    /// first use. This does not initialize a graphics device or open a window.
    pub async fn set_painter(&self, painter: Option<Painter>) -> Result<()> {
        let pending = {
            let mut c = self.0.lock().unwrap();
            if let Some(worker) = c.worker.as_ref() {
                Some(worker.send(Command::Style(painter))?)
            } else {
                c.painter = painter;
                None
            }
        };
        if let Some(rx) = pending {
            rx.await.context("annotation renderer stopped")??;
        }
        Ok(())
    }
}

// Keep listening when the originating CLI, model turn or pointer is idle.
// Wait for the native subscription before revealing even the first frame.
// A listener failure after admission is treated as a stop, never as consent
// to keep an uncontrollable overlay on the user's screen.
struct Guard {
    policy: Stop,
    close: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.close.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Guard {
    fn start(policy: Stop, signal: Arc<Signal>) -> Result<Self> {
        let config = policy.clone();
        let (ready, started) = mpsc::sync_channel(1);
        let (close, done) = oneshot::channel();
        let thread = thread::Builder::new()
            .name("cyberhand-annotation-stop".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = ready.send(Err(e.into()));
                        return;
                    }
                };
                runtime.block_on(async {
                    let listener = Operator::listen(&config, StopToken::default());
                    tokio::pin!(listener);
                    tokio::select! {
                        biased;
                        result=&mut listener=>{let _=ready.send(result);return;}
                        _=std::future::ready(())=>{if ready.send(Ok(())).is_err(){return;}}
                    }
                    tokio::select! {
                        biased;
                        _=listener=>signal.stop(),
                        _=done=>{}
                    }
                });
            })?;
        started.recv()??;
        Ok(Self {
            policy,
            close: Some(close),
            thread: Some(thread),
        })
    }
}

struct Engine {
    scopes: BTreeMap<String, Scope>,
    displays: Vec<Display>,
    windows: BTreeMap<String, Box<dyn Overlay>>,
    renderer: Renderer,
    painter: Option<Painter>,
    started: Instant,
    next: Option<Instant>,
    hidden: bool,
    signal: Arc<Signal>,
    epoch: u64,
    stop: Stop,
    guard: Option<Guard>,
}

impl Engine {
    fn new(signal: Arc<Signal>, painter: Option<Painter>) -> Self {
        Self {
            scopes: BTreeMap::new(),
            displays: Vec::new(),
            windows: BTreeMap::new(),
            renderer: Renderer::default(),
            painter,
            started: Instant::now(),
            next: None,
            hidden: false,
            signal,
            epoch: 0,
            stop: Stop::default(),
            guard: None,
        }
    }

    fn check(&self) -> Result<()> {
        if self.epoch != self.signal.epoch.load(Ordering::Acquire) {
            return Err(Takeover.into());
        }
        Ok(())
    }

    fn withdraw(&mut self) {
        self.windows.clear();
        self.hidden = false;
        self.signal.needs_hide.store(false, Ordering::SeqCst);
        self.guard = None;
        self.epoch = self.signal.epoch.load(Ordering::Acquire);
        for scope in self.scopes.values_mut() {
            scope.stash();
        }
        self.next = None;
        self.renderer = Renderer::default();
    }

    fn run(&mut self, rx: mpsc::Receiver<Request>) {
        loop {
            if self.check().is_err() {
                self.withdraw();
            }
            let resume = self.hidden && self.signal.captures.load(Ordering::SeqCst) == 0;
            if (resume || self.next.is_some_and(|t| t <= Instant::now())) && self.refresh().is_err()
            {
                self.withdraw();
            }
            let input = if let Some(window) = self.windows.values_mut().next() {
                // Windows must also dispatch synchronous window messages.
                // Do not let a stream of edit requests starve its queue.
                window.pump();
                match rx.try_recv() {
                    Ok(r) => r,
                    Err(mpsc::TryRecvError::Disconnected) => return,
                    Err(mpsc::TryRecvError::Empty) => {
                        if window.wait(&self.signal.wake, self.next).is_err() {
                            self.withdraw();
                        }
                        continue;
                    }
                }
            } else if let Some(end) = self.next {
                match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                    Ok(r) => r,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                }
            } else {
                let Ok(r) = rx.recv() else { return };
                r
            };
            if self.check().is_err() {
                self.withdraw();
            }
            // A cancelled caller no longer wants its queued drawing.
            if input.reply.is_closed()
                && matches!(
                    input.command,
                    Command::Apply { .. } | Command::RestoreAll(_) | Command::StashAll
                )
            {
                continue;
            }
            let result = if input.epoch != self.epoch && !matches!(input.command, Command::Capture)
            {
                Err(Takeover.into())
            } else {
                self.command(input.command)
            };
            let _ = input.reply.send(result);
        }
    }

    fn conceal(&mut self) -> Result<()> {
        if !self.hidden && !self.windows.is_empty() {
            for window in self.windows.values_mut() {
                if let Err(error) = window.hide() {
                    // A partially concealed desktop must not be sampled.
                    // Preserve the drawings for recovery on a stable screen.
                    self.withdraw();
                    return Err(error);
                }
            }
            self.hidden = true;
        }
        Ok(())
    }

    fn command(&mut self, cmd: Command) -> Result<Value> {
        if matches!(cmd, Command::Capture) {
            if self.signal.captures.load(Ordering::SeqCst) > 0 {
                self.conceal()?;
            }
            return Ok(Value::Null);
        }
        // Queries do not repaint or mutate history. Avoid cloning every
        // undo stack merely to count the marks on the current sheets.
        if let Command::Overview(reply) = cmd {
            let drawings = self
                .scopes
                .iter()
                .filter(|(_, scope)| !scope.cleared())
                .map(|(id, scope)| scope.summary(id))
                .collect();
            let _ = reply.send(drawings);
            return Ok(Value::Null);
        }
        if let Command::Inspect {
            isolation,
            layer,
            reply,
        } = cmd
        {
            let drawing = self
                .scopes
                .get(&isolation)
                .map(|scope| scope.inspect(&isolation, layer.as_deref()));
            let _ = reply.send(drawing);
            return Ok(Value::Null);
        }
        let mut results = Vec::new();
        let mut result = json!({});
        // Shallow snapshots make the display commit reversible. In particular
        // a disconnected display must not consume its only recovery copy.
        let previous = self.scopes.clone();
        let painter = self.painter;
        let stop = self.stop.clone();
        let started = self.started;
        match cmd {
            Command::StashAll => {
                let mut count = 0;
                for scope in self.scopes.values_mut() {
                    count += usize::from(scope.stash());
                }
                result["stashed"] = json!(count);
            }
            Command::Capture | Command::Overview(_) | Command::Inspect { .. } => unreachable!(),
            Command::Style(painter) => {
                self.painter = painter;
                self.started = Instant::now();
            }
            Command::RestoreAll(stop) => {
                self.displays = desktop::displays()?;
                self.stop = stop;
                let mut count = 0;
                for scope in self.scopes.values_mut().filter(|s| s.can_restore()) {
                    scope.restore()?;
                    count += 1;
                }
                ensure!(
                    count > 0,
                    "no saved drawings available for empty isolations"
                );
                result["restored"] = json!(count);
                self.started = Instant::now();
            }
            Command::Apply {
                isolation,
                display,
                edits,
                stop,
            } => {
                let listing = edits.len() == 1 && edits[0].kind == Kind::List;
                if !listing {
                    self.displays = desktop::displays()?;
                    if let Some(id) = &display {
                        ensure!(
                            self.displays.iter().any(|d| d.id == *id),
                            "unknown display. Use list-displays."
                        );
                    }
                }
                let pressure = edits
                    .iter()
                    .filter_map(|edit| edit.data.as_ref())
                    .any(super::Picture::under_pressure);
                let scope = self.scopes.get(&isolation);
                let (mut next, values) = scope.unwrap_or(&Scope::default()).prepare(
                    edits,
                    &self.displays,
                    display.as_deref(),
                    Instant::now(),
                )?;
                results = values;
                if listing {
                    let mut summary = results.pop().unwrap();
                    summary["isolation"] = json!(isolation);
                    return Ok(summary);
                }
                if pressure {
                    let others = self
                        .scopes
                        .iter()
                        .filter_map(|(id, s)| (id != &isolation).then_some(s));
                    let dropped = next.fit_images(others, super::picture::RETAINED_PIXELS)?;
                    if dropped > 0 {
                        result["undo_evicted"] = json!(dropped);
                    }
                }
                if scope.is_none() && self.scopes.len() >= MAX_SCOPES {
                    let vacant = self
                        .scopes
                        .iter()
                        .find_map(|(id, s)| s.cleared().then(|| id.clone()))
                        .context("annotation isolation limit reached. Clear an unused drawing.")?;
                    self.scopes.remove(&vacant);
                }
                self.stop = stop;
                self.started = Instant::now();
                result["isolation"] = json!(isolation);
                // Another agent's overlay must never keep this drawing's
                // connection armed after its last stroke was removed.
                result["visible"] = json!(next.visible(&self.displays));
                self.scopes.insert(isolation, next);
            }
        }
        if let Err(error) = self.refresh() {
            self.scopes = previous;
            self.painter = painter;
            self.stop = stop;
            self.started = started;
            if self.check().is_err() || self.refresh().is_err() {
                self.withdraw();
            }
            return Err(error);
        }
        if result.get("visible").is_none() {
            result["visible"] = json!(!self.windows.is_empty() && !self.hidden);
        }
        if !results.is_empty() {
            result["results"] = Value::Array(results);
        }
        Ok(result)
    }

    fn refresh(&mut self) -> Result<()> {
        self.check()?;
        let now = Instant::now();
        self.scopes.retain(|_, s| {
            s.expire(now);
            !s.empty()
        });
        // A hidden layer can still contain a timed mark. Its expiry must
        // release the object even if the user never opens that layer again.
        let mut next = None;
        let mut animate = false;
        for layer in self.scopes.values().flat_map(|s| s.active.sheet.0.iter()) {
            for mark in &layer.marks {
                if let Some(end) = mark.end {
                    next = Some(next.map_or(end, |old: Instant| old.min(end)));
                    animate |= layer.visible && mark.edit.kind == Kind::Laser;
                }
            }
        }
        self.next = next;
        if self.hidden {
            if self.signal.captures.load(Ordering::SeqCst) > 0 {
                return Ok(());
            }
            self.hidden = false;
        }
        let mut keep = Vec::new();
        let mut effect = false;
        for display in &self.displays {
            let Some(mut image) = self.renderer.compose(&self.scopes, display, now)? else {
                continue;
            };
            self.check()?;
            if self.guard.as_ref().is_none_or(|g| g.policy != self.stop) {
                self.guard = Some(Guard::start(self.stop.clone(), self.signal.clone())?);
            }
            let origin = display.desktop_point(image.offset)?;
            let entry = self.windows.entry(display.id.clone());
            let window = match entry {
                std::collections::btree_map::Entry::Vacant(v) => v.insert(overlay(display)?),
                std::collections::btree_map::Entry::Occupied(o) => o.into_mut(),
            };
            let elapsed = now.saturating_duration_since(self.started);
            if !window.alpha() {
                image.binary_alpha();
            } else if let Some(paint) = self.painter
                && image.has_ink
            {
                let width = image.pixels.width() as usize;
                // A full-display spotlight has no moving content of its
                // own. Leave very large surfaces at the settled material.
                let small = image.pixels.data().len() <= 4 * 1024 * 1024;
                effect |= small && elapsed < EFFECT;
                paint(&mut Frame {
                    width,
                    pixels: image.pixels.data_mut(),
                    origin,
                    elapsed: if small { elapsed.min(EFFECT) } else { EFFECT },
                    pictures: &image.pictures,
                });
            }
            // Only an explicit host guard requests a clean frame. Publish
            // the pending surface before checking for such a reader so a
            // concurrent first paint cannot slip through its reservation.
            self.signal.needs_hide.store(true, Ordering::SeqCst);
            if self.signal.captures.load(Ordering::SeqCst) > 0 {
                return self.conceal();
            }
            if self.epoch != self.signal.epoch.load(Ordering::Acquire) {
                return Err(Takeover.into());
            }
            window.present(image.pixels, origin)?;
            keep.push(display.id.as_str());
        }
        self.check()?;
        self.windows.retain(|key, _| keep.contains(&key.as_str()));
        if self.windows.is_empty() {
            self.signal.needs_hide.store(false, Ordering::SeqCst);
            self.guard = None;
            self.renderer = Renderer::default();
        } else if animate || effect {
            let frame = Instant::now() + STEP;
            self.next = Some(next.map_or(frame, |end| end.min(frame)));
        }
        Ok(())
    }
}
