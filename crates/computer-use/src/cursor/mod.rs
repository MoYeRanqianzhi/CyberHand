//! One pointer follows the actual desktop during exclusive input. An
//! accessibility session gets an independently positioned, colored indicator.
mod labels;
pub use labels::{Labels, Language};
mod render;
#[cfg(target_os = "linux")]
pub(crate) use render::bgra;
pub(crate) use render::{FontFile, font};
pub use render::{PointerFrame, PointerPainter};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::Image;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos::Image;
#[cfg(target_os = "macos")]
pub(crate) use macos::{Wake, Window};
#[cfg(windows)]
pub use windows::Magnification;
#[cfg(windows)]
pub(crate) use windows::{Wake, Window};
#[cfg(target_os = "linux")]
mod linux;
use crate::{
    config::{self, Cursor, Detail, Input},
    desktop::Point,
    session::private_file,
};
use anyhow::{Context, Result, ensure};
#[cfg(target_os = "linux")]
use linux::Image;
#[cfg(target_os = "linux")]
pub(crate) use linux::{Wake, Window};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::HashSet,
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const PALETTE: [u32; 10] = [
    0x2563eb, 0xc2410c, 0x007963, 0x8743d2, 0xc52b65, 0x007b9d, 0x986300, 0x4656ae, 0x498023,
    0xaf3542,
];

pub fn parse_color(value: &str) -> Result<u32> {
    ensure!(
        value.len() == 7
            && value.starts_with('#')
            && value.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit),
        "cursor color must be #RRGGBB"
    );
    Ok(u32::from_str_radix(&value[1..], 16)?)
}

// Lock only this compact allocation log. Distinct tasks can render and act in
// parallel; restoring a task uses its last assignment, even across CLI calls.
pub(crate) async fn assign(home: &Path, id: &str, requested: Option<u32>) -> Result<u32> {
    let mut file = private_file(&home.join("cursor-colors"), false)?;
    // The desktop event loop also handles handoffs, disconnects and stop.
    // Never block it on a color writer in another process. The uncontended
    // path acquires immediately, without a timer or a worker thread.
    let mut delay = Duration::from_millis(1);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match file.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock) => {
                ensure!(Instant::now() < deadline, "cursor color store is busy");
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_millis(16));
            }
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
        }
    }
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    let mut used = HashSet::new();
    let mut saved = None;
    for row in text.lines() {
        let (sid, hex) = row.split_once(' ').context("invalid cursor color record")?;
        let color = parse_color(hex)?;
        used.insert(color);
        if sid == id {
            saved = Some(color)
        }
    }
    // Odd stride produces a full cycle in RGB after the hand-picked hues.
    let color = requested.or(saved).unwrap_or_else(|| {
        PALETTE
            .into_iter()
            .chain((1u32..=0xffffff).map(|i| i.wrapping_mul(0x9e3779) & 0xffffff))
            .find(|c| !used.contains(c))
            .unwrap_or(PALETTE[0])
    });
    if Some(color) != saved {
        writeln!(file, "{id} #{color:06x}")?;
    }
    Ok(color)
}

fn title(task: &str) -> (&'static str, &'static str) {
    if task.is_empty() {
        return ("直接操作", "Direct control");
    }
    let task = task.to_lowercase();
    for (label, terms) in [
        (
            ("整理邮件", "Managing email"),
            &["邮件", "邮箱", "email", "inbox"][..],
        ),
        (
            ("编辑表格", "Editing spreadsheet"),
            &["表格", "excel", "spreadsheet"],
        ),
        (
            ("处理文档", "Editing document"),
            &["文档", "编辑器", "记事本", "notepad", "document"],
        ),
        (
            ("管理文件", "Managing files"),
            &["文件", "目录", "file", "folder"],
        ),
        (
            ("搜索信息", "Searching"),
            &["搜索", "查询", "search", "look up"],
        ),
        (
            ("浏览网页", "Browsing the web"),
            &["网页", "浏览器", "网站", "browser", "website", "https://"],
        ),
        (
            ("操作游戏", "Playing game"),
            &["游戏", "通关", "minecraft", "game"],
        ),
        (
            ("检查界面", "Inspecting screen"),
            &["检查", "截图", "查看", "inspect", "screenshot", "verify"],
        ),
        (
            ("调整设置", "Changing settings"),
            &["设置", "配置", "settings", "configure"],
        ),
    ] {
        if terms.iter().any(|term| task.contains(term)) {
            return label;
        }
    }
    ("桌面任务", "Desktop task")
}
fn clean_name(s: &str) -> String {
    let name: String = s.split_whitespace().collect::<Vec<_>>().join(" ").chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(32).collect();
    if name.is_empty() {
        "CyberHand".into()
    } else {
        name
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct View {
    follow: bool,
    color: u32,
    name: String,
    title: String,
    summary: String,
    // Bound only to this renderer. Serialized helper messages carry a
    // resolved snapshot and cannot subscribe to an in-process handle.
    #[serde(skip)]
    live: Option<labels::Subscription>,
    at: Option<Point>,
    pulse: bool,
    hide: bool,
    // Only a local renderer can sleep between requests. The wake handle
    // never crosses a process boundary or enters a cursor marker.
    #[serde(skip)]
    idle: Option<Arc<Wake>>,
    // Model waits have no explicit idle command. Once the pointer settles,
    // use the same native event wait as a connected client.
    #[serde(skip)]
    settle: Option<Arc<Wake>>,
    #[serde(skip)]
    connected: bool,
    // Only the in-process renderer can select application artwork, and
    // only after confirming its native surface supports per-pixel alpha.
    #[serde(skip)]
    custom: bool,
}

// An embedded controller uses a native UI thread. The CLI can opt into
// a subprocess for a semantic badge that must outlive its short-lived parent.
enum Worker {
    Local {
        // None restores the system pointer and parks the native UI thread.
        send: mpsc::SyncSender<Option<View>>,
        ack: mpsc::Receiver<()>,
        thread: thread::JoinHandle<Result<()>>,
    },
    External {
        child: Child,
        input: ChildStdin,
        output: BufReader<ChildStdout>,
    },
}

/// Only the physical cursor is shared between actions on one controller.
/// Semantic badges have independent lifetimes and may be visible together.
#[derive(Default)]
pub(crate) struct Cache(RefCell<Option<Worker>>);

impl Drop for Cache {
    fn drop(&mut self) {
        if let Some(Worker::Local { send, thread, .. }) = self.0.get_mut().take() {
            drop(send);
            let _ = thread.join();
        }
    }
}

pub struct Overlay {
    pub(crate) language: Language,
    fallback: (&'static str, &'static str),
    pending: bool,
    worker: Option<Worker>,
    external: bool,
    marker: PathBuf,
    token: String,
    view: View,
    summarize: bool,
    wake: Option<Arc<Wake>>,
    pub(crate) painter: Option<PointerPainter>,
}

impl Overlay {
    pub fn new(
        home: &Path,
        id: &str,
        input: Input,
        style: &Cursor,
        active: bool,
        color: u32,
        goal: &str,
    ) -> Result<Self> {
        ensure!(
            Uuid::parse_str(id)?.to_string() == id,
            "invalid cursor task"
        );
        let marker = home.join("sessions").join(format!("{id}.cursor"));
        let token = Uuid::new_v4().to_string();
        // Supersede only this task's previous badge. Coordinate actions also
        // publish a fresh generation for observers waiting on a new action.
        crate::session::publish_cursor(&marker, &token)?;
        let mut view = View {
            follow: input == Input::Coordinate,
            color,
            ..View::default()
        };
        if active && style.detail != Detail::Pointer {
            view.name = clean_name(&style.name);
        }
        // Keep just the two fixed subjects, never the original request.
        // A live label source can be attached after the window is reused.
        let fallback = if active && matches!(style.detail, Detail::Title | Detail::Summary) {
            title(goal)
        } else {
            ("", "")
        };
        view.title = fallback.0.into();
        Ok(Self {
            language: Language::default(),
            fallback,
            pending: active,
            worker: None,
            external: false,
            marker,
            token,
            view,
            summarize: style.detail == Detail::Summary,
            wake: None,
            painter: None,
        })
    }
    pub(crate) fn use_cli_helper(&mut self) {
        self.external = true;
    }
    pub(crate) fn connected(&mut self) {
        self.view.connected = true;
    }

    pub(crate) fn subscribe(&mut self, labels: &Labels) {
        self.language = labels.language();
        self.view.title = self.language.text(self.fallback.0, self.fallback.1).into();
        self.view.live = Some(labels.subscribe(&self.view, self.summarize, self.wake.as_ref()));
    }

    /// Return the pointer's current caption handle, attaching one if needed.
    /// Binding a hidden or targetless overlay must not show it prematurely.
    pub fn labels(&mut self) -> Result<Labels> {
        if let Some(labels) = self.view.labels() {
            return Ok(labels);
        }
        let labels = Labels::default();
        self.subscribe(&labels);
        if self.worker.is_some() && !self.pending {
            self.update(self.view.idle.clone())?;
        }
        Ok(labels)
    }
    pub(crate) fn observe(&mut self) -> Result<()> {
        // The inherited worker may be asleep on the previous view's wake.
        // Its next model wait, a new command and teardown must all signal
        // the same native event, even after the idle tracking mode changes.
        self.view.settle = Some(self.wake_handle()?);
        Ok(())
    }
    fn wake_handle(&mut self) -> Result<Arc<Wake>> {
        if let Some(wake) = &self.wake {
            return Ok(wake.clone());
        }
        let wake = Arc::new(Wake::new()?);
        self.wake = Some(wake.clone());
        // An accessibility badge may be retained only after its first
        // target. Register the wake allocated at that point as well, so
        // updates still reach a worker blocked in the native wait.
        if let Some(labels) = self.view.labels() {
            self.subscribe(&labels);
        }
        Ok(wake)
    }
    pub(crate) fn reuse(&mut self, cache: &Cache) {
        if self.pending && self.view.follow && self.worker.is_none() {
            self.worker = cache.0.take();
        }
    }

    /// Keep the mapped surface but replace all task-specific text, color
    /// and targeting data. Captures must now hide an already visible view.
    pub(crate) fn inherit(&mut self, mut previous: Self) {
        self.worker = previous.worker.take();
        self.wake = previous.wake.take();
        self.view.idle = previous.view.idle.take();
        self.pending = false;
    }

    pub(crate) fn retain(&mut self) -> Result<bool> {
        if self.worker.is_none() || !self.view.follow && self.view.at.is_none() {
            return Ok(false);
        }
        let wake = self.wake_handle()?;
        if self.summarize {
            self.view.summary = self.language.text("等待指令", "Ready").into();
        }
        self.update(Some(wake))?;
        Ok(true)
    }
    pub(crate) fn park(&mut self, cache: &Cache) -> Result<()> {
        if self.view.follow
            && let Some(Worker::Local { send, ack, .. }) = &self.worker
        {
            // An acknowledgement means the native pointer is back. The
            // physical input lease must still be held until that point.
            let sent = send.send(None);
            if let Some(wake) = &self.wake {
                wake.notify();
            }
            if sent.is_err() || ack.recv().is_err() {
                self.finish()?;
                anyhow::bail!("could not restore the system cursor");
            }
            *cache.0.borrow_mut() = self.worker.take();
            Ok(())
        } else {
            self.finish()
        }
    }
    pub fn visible(&self) -> bool {
        self.pending || self.worker.is_some()
    }
    #[cfg(windows)]
    pub(crate) fn prepare_capture(&mut self) -> Result<()> {
        // Only a pending physical cursor can be prepared without a target.
        // No view is sent here, so a cancelled read cannot flash the overlay.
        if self.pending && self.view.follow && self.worker.is_none() {
            self.worker = Some(self.start()?);
        }
        Ok(())
    }
    fn start(&self) -> Result<Worker> {
        if self.external {
            let mut cmd = Command::new(std::env::current_exe()?);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                // The acknowledgement pipes are the only I/O this badge
                // needs. Avoid allocating a hidden console for its lifetime.
                cmd.creation_flags(windows_sys::Win32::System::Threading::DETACHED_PROCESS);
            }
            let id = self.marker.file_stem().context("missing cursor task")?;
            let mut child = cmd
                .args(["_cursor".as_ref(), id, self.token.as_ref()])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?;
            let input = child.stdin.take().unwrap();
            let output = BufReader::new(child.stdout.take().unwrap());
            Ok(Worker::External {
                child,
                input,
                output,
            })
        } else {
            let (send, rx) = mpsc::sync_channel(1);
            let (tx, ack) = mpsc::sync_channel(1);
            let marker = self.marker.clone();
            let token = self.token.clone();
            let painter = self.painter;
            #[cfg(windows)]
            let follow = self.view.follow;
            let thread = thread::Builder::new()
                .name("cyberhand-cursor".into())
                .spawn(move || {
                    #[cfg(windows)]
                    let initial = if follow {
                        let mut surface = Surface::new(painter)?;
                        surface.window.prepare_pointer()?;
                        Some(surface)
                    } else {
                        None
                    };
                    #[cfg(unix)]
                    let initial = None;
                    render_loop(rx, &marker, &token, initial, painter, || {
                        tx.send(()).context("cursor owner closed")
                    })
                })?;
            Ok(Worker::Local { send, ack, thread })
        }
    }
    pub fn show(&mut self, at: Option<Point>, summary: &str, pulse: bool) -> Result<()> {
        if self.summarize {
            self.view.summary = summary.into()
        }
        // A semantic operation with unknown bounds has no pointer target.
        // Neither a placeholder nor a previous control is a valid location.
        self.view.at = at;
        self.view.pulse = pulse;
        let sent = self.send(false);
        // A capture, label change or handoff can resend the same view.
        // The animated ring belongs only to the completed gesture.
        if self.painter.is_some() {
            self.view.pulse = false;
        }
        sent
    }
    pub fn send(&mut self, hide: bool) -> Result<()> {
        // Capture pixels before the first window is mapped. A tree read with
        // no target needs neither a renderer nor a placeholder cursor.
        if self.pending && hide {
            return Ok(());
        }
        if self.pending && (self.view.follow || self.view.at.is_some()) {
            if self.worker.is_none() {
                self.worker = Some(self.start()?);
            }
            self.pending = false;
        }
        self.view.hide = hide;
        self.update(None)
    }
    fn update(&mut self, idle: Option<Arc<Wake>>) -> Result<()> {
        // Enqueue before waking. The receiver may still be entering its
        // native wait, so the signal has to remain readable until drained.
        let sleeping = std::mem::replace(&mut self.view.idle, idle);
        match &mut self.worker {
            None => (),
            Some(Worker::Local { send, ack, .. }) => {
                let sent = send.send(Some(self.view.clone()));
                if let Some(wake) = sleeping.as_ref().or(self.view.settle.as_ref()) {
                    wake.notify();
                }
                if sent.is_err() || ack.recv().is_err() {
                    self.finish()?;
                    anyhow::bail!("cursor closed unexpectedly");
                }
            }
            Some(Worker::External { input, output, .. }) => {
                let mut view = self.view.clone();
                view.refresh_labels(true);
                writeln!(input, "{}", serde_json::to_string(&view)?)?;
                let mut reply = String::new();
                ensure!(
                    output.read_line(&mut reply)? > 0,
                    "cursor closed unexpectedly"
                );
                ensure!(reply.trim() == "ok", "cursor: {}", reply.trim());
            }
        }
        Ok(())
    }
    pub fn finish(&mut self) -> Result<()> {
        match self.worker.take() {
            None => (),
            Some(Worker::Local { send, thread, .. }) => {
                drop(send);
                if let Some(wake) = &self.wake {
                    wake.notify();
                }
                // A semantic badge owns no system pointer and may fade after
                // the action. Coordinate visibility is restored before unlock.
                if self.view.follow || self.view.connected || thread.is_finished() {
                    thread
                        .join()
                        .map_err(|_| anyhow::anyhow!("cursor thread panicked"))??;
                }
            }
            Some(Worker::External {
                mut child, input, ..
            }) => {
                drop(input);
                thread::spawn(move || {
                    let _ = child.wait();
                });
            }
        }
        Ok(())
    }
}
impl Drop for Overlay {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

pub fn helper(id: &str, token: &str) -> Result<()> {
    ensure!(
        Uuid::parse_str(id)?.to_string() == id,
        "invalid cursor task"
    );
    let marker = config::home()?
        .join("sessions")
        .join(format!("{id}.cursor"));
    ensure!(fs::read_to_string(&marker)? == token, "cursor superseded");
    let (tx, rx) = mpsc::sync_channel(1);
    thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            let Ok(view) = serde_json::from_str::<View>(&line) else {
                break;
            };
            if view.follow || tx.send(Some(view)).is_err() {
                break;
            }
        }
    });
    render_loop(rx, &marker, token, None, None, || {
        let mut out = io::stdout().lock();
        writeln!(out, "ok")?;
        out.flush()?;
        Ok(())
    })
}

// Keep at most one native surface and two fonts during a burst,
// independent of the number of tasks or captions.
struct Surface {
    window: Window,
    renderers: [Option<render::Renderer>; 3],
    placement: Option<render::Placement>,
    captions: render::Captions<Image>,
    animation: Option<render::Animation>,
    last: Option<Point>,
}

impl Surface {
    fn new(painter: Option<PointerPainter>) -> Result<Self> {
        #[cfg(windows)]
        let window = Window::new()?;
        #[cfg(unix)]
        let window = Window::new(painter.is_some())?;
        Ok(Self {
            animation: painter
                .filter(|_| window.alpha())
                .map(render::Animation::new),
            window,
            renderers: Default::default(),
            placement: None,
            captions: render::Captions::default(),
            last: None,
        })
    }
    fn display(&mut self, view: &mut View, resume: bool) -> Result<()> {
        // Capture exclusion keeps the mapped pointer out of the image.
        // Continue following motion and desktop switches during the read,
        // even if the capture itself takes several display refreshes.
        #[cfg(windows)]
        if view.hide && view.follow && self.window.excluded() {
            view.hide = false;
        }
        if view.hide || !view.follow && view.at.is_none() {
            if self.last.take().is_some() {
                self.window.hide(view.hide)?;
            }
            return Ok(());
        }
        let refresh = self.last.is_none() || resume;
        let at = if view.follow {
            #[cfg(windows)]
            let Some(position) = self.window.follow_point()? else {
                self.last = None;
                // A suspended surface has no frame to animate. A desktop
                // or input event wakes it when we can follow the user again.
                if let Some(animation) = &mut self.animation {
                    animation.next = None;
                }
                return Ok(());
            };
            // A model can observe the desktop immediately after any action.
            // On bare X11, protect the pixels under that pointer just as for
            // a connected client's next screenshot.
            #[cfg(unix)]
            let position = self
                .window
                .point(view.connected || view.settle.is_some(), refresh)?;
            position
        } else {
            view.at.expect("visible semantic cursors have a target")
        };
        if self.window.layout(at, refresh)? {
            // Keep the loaded fonts across monitors. Only the rasterized
            // surface and its rounded hotspot depend on scale and edges.
            self.placement = None;
            self.captions = render::Captions::default();
        }
        view.custom = self.animation.is_some();
        if let Some(animation) = &mut self.animation {
            let now = Instant::now();
            let pressed = std::mem::take(&mut view.pulse);
            let moved = self.last != Some(at);
            let due = animation.due(at, moved, pressed, now);
            let layout = self
                .placement
                .as_ref()
                .and_then(|p| p.reuse(view, at))
                .is_none();
            if layout {
                let renderer = self.renderers[render::Renderer::slot(view)]
                    .get_or_insert_with(|| render::Renderer::new(self.window.scale, view));
                renderer.scale = self.window.scale;
                let (base, placement) = renderer.render(view, at, self.window.edge())?;
                animation.layer = Some(base);
                self.placement = Some(placement);
            }
            let placement = self.placement.as_ref().unwrap();
            if due || layout {
                let image = animation.frame(placement, at, self.window.scale, now);
                self.window.upload(image, placement.origin(at))?;
            } else if resume || moved {
                self.window.reposition(placement.origin(at))?;
            }
        } else if let Some(origin) = self.placement.as_ref().and_then(|p| p.reuse(view, at)) {
            if resume || self.last != Some(at) {
                self.window.reposition(origin)?;
            }
        } else {
            let (image, placement) = match self.captions.take(view, at) {
                Some((image, placement)) => {
                    self.window.paint(&image, placement.origin(at))?;
                    (image, placement)
                }
                None => {
                    let renderer = self.renderers[render::Renderer::slot(view)]
                        .get_or_insert_with(|| render::Renderer::new(self.window.scale, view));
                    renderer.scale = self.window.scale;
                    let (pix, placement) = renderer.render(view, at, self.window.edge())?;
                    let image = self.window.upload(pix, placement.origin(at))?;
                    (image, placement)
                }
            };
            let bytes = image.bytes();
            self.captions
                .record(view, image, bytes, self.placement.replace(placement));
        }
        // Painting and moving both preserve the native mapping. Only a
        // first presentation, a capture or a park can require a new map.
        // Always finish drawing before replacing the system pointer.
        if self.last.is_none() {
            self.window.reveal(view.follow)?;
        }
        #[cfg(windows)]
        if view.follow {
            self.window.maintain_pointer(at, self.last != Some(at))?;
        }
        self.last = Some(at);
        Ok(())
    }
}

fn render_loop(
    rx: mpsc::Receiver<Option<View>>,
    marker: &Path,
    token: &str,
    mut surface: Option<Surface>,
    painter: Option<PointerPainter>,
    mut acknowledge: impl FnMut() -> Result<()>,
) -> Result<()> {
    use mpsc::RecvTimeoutError::{Disconnected, Timeout};
    let mut active = false;
    let mut v = View::default();
    let mut pulse = Instant::now();
    let mut changed = pulse;
    let mut settled = false;
    loop {
        let event = if active {
            let current = surface.as_mut().unwrap();
            let window = &mut current.window;
            let rest = !v.hide
                && v.settle.is_some()
                && v.idle.is_none()
                && changed.elapsed() >= Duration::from_millis(1250);
            if rest && !settled {
                // Subscribe before sampling once more. Otherwise a move
                // in the gap between the last poll and the subscription
                // would leave the overlay behind until a second motion.
                window.track(true)?;
                settled = true;
                Err(Timeout)
            } else if let Some(wake) = v.idle.as_ref().or(v.settle.as_ref().filter(|_| rest)) {
                let frame = current.animation.as_ref().and_then(|a| a.next);
                window.wait(wake, v.pulse.then_some(pulse).or(frame))?;
                rx.try_recv().map_err(|e| match e {
                    mpsc::TryRecvError::Empty => Timeout,
                    mpsc::TryRecvError::Disconnected => Disconnected,
                })
            } else {
                if settled {
                    window.track(false)?;
                    settled = false;
                }
                window.pump();
                rx.recv_timeout(Duration::from_millis(8))
            }
        } else if surface.is_some() {
            // A single idle deadline drops the native window and fonts. No
            // periodic pointer checks or message polling while parked.
            rx.recv_timeout(Duration::from_secs(2))
        } else {
            rx.recv().map_err(|_| Disconnected)
        };
        let mut resume = false;
        let update = match event {
            Ok(Some(view)) => {
                if !active {
                    // A display mode or DPI change invalidates the old layout.
                    if !surface
                        .as_mut()
                        .is_some_and(|s| s.window.current().unwrap_or(false))
                    {
                        surface = Some(Surface::new(painter)?);
                    }
                    active = true;
                }
                resume = (settled || v.idle.is_some()) && view.idle.is_none();
                if (settled || v.idle.is_some()) != view.idle.is_some() && view.follow {
                    surface
                        .as_mut()
                        .unwrap()
                        .window
                        .track(view.idle.is_some())?;
                }
                settled = false;
                v = view;
                if v.pulse {
                    pulse = Instant::now() + Duration::from_millis(150)
                }
                true
            }
            Ok(None) => {
                if let Some(s) = &mut surface {
                    if settled {
                        s.window.track(false)?;
                        settled = false;
                    }
                    s.window.park()?;
                    s.captions = render::Captions::default();
                    if s.animation.is_some() {
                        s.animation = painter.map(render::Animation::new);
                        s.placement = None;
                    }
                    s.last = None;
                }
                v = View::default();
                active = false;
                acknowledge()?;
                continue;
            }
            Err(Timeout) if !active => {
                surface = None;
                continue;
            }
            Err(Timeout) => false,
            Err(Disconnected) => {
                // Cancellation can disconnect during capture while the
                // overlay itself is hidden. Restore independently of the
                // last view and return any failure through the thread join.
                #[cfg(windows)]
                if let Some(s) = &mut surface {
                    s.window.restore_pointer()?;
                }
                if !v.connected
                    && !v.follow
                    && let Some(s) = &surface
                    && s.last.is_some()
                    && !v.hide
                {
                    let end = Instant::now() + Duration::from_millis(650);
                    while Instant::now() < end
                        && fs::read_to_string(marker).is_ok_and(|s| s == token)
                    {
                        s.window.pump();
                        thread::sleep(Duration::from_millis(20));
                    }
                }
                return Ok(());
            }
        };
        let clear = v.pulse && Instant::now() >= pulse;
        if clear {
            v.pulse = false;
        }
        // A caption wake carries no desktop command or acknowledgement.
        // In particular it must not replay a pulse, restart the settle
        // timer or undo a capture's hidden state.
        let relabel = v.refresh_labels(update);
        if update || clear || relabel || (v.follow || v.idle.is_some()) && !v.hide {
            #[cfg(target_os = "linux")]
            if painter.is_some() && surface.as_mut().unwrap().window.compositor_changed()? {
                // A visual's depth is immutable. Replace it when a desktop
                // compositor comes or goes, before hiding the native pointer.
                let mut replacement = Surface::new(painter)?;
                replacement.window.track(settled || v.idle.is_some())?;
                surface = Some(replacement);
            }
            let current = surface.as_mut().unwrap();
            let previous = current.last;
            current.display(&mut v, resume)?;
            if v.settle.is_some() && (update || current.last != previous) {
                changed = Instant::now();
            }
        }
        if update {
            acknowledge()?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn translated_subjects_and_idle_captions_do_not_override_explicit_text() -> Result<()> {
        let home = tempfile::tempdir()?;
        fs::create_dir(home.path().join("sessions"))?;
        let mut ui = Overlay::new(
            home.path(),
            &Uuid::new_v4().to_string(),
            Input::Accessibility,
            &Cursor {
                detail: Detail::Summary,
                ..Default::default()
            },
            true,
            PALETTE[0],
            "inspect",
        )?;
        let labels = Labels::new(Language::English);
        ui.subscribe(&labels);
        assert_eq!(ui.view.title, "Inspecting screen");
        labels.set_title(Some("季度报表"));
        assert!(ui.view.refresh_labels(true));
        assert_eq!(ui.view.title, "季度报表");
        labels.set_title(None);
        assert!(ui.view.refresh_labels(false));
        assert_eq!(ui.view.title, "Inspecting screen");
        Ok(())
    }

    #[test]
    fn an_observation_without_a_target_never_spawns_a_pointer() -> Result<()> {
        let home = tempfile::tempdir()?;
        fs::create_dir(home.path().join("sessions"))?;
        let mut ui = Overlay::new(
            home.path(),
            &Uuid::new_v4().to_string(),
            Input::Accessibility,
            &Cursor::default(),
            true,
            PALETTE[0],
            "inspect",
        )?;
        ui.show(None, "查看控件", false)?;
        assert!(ui.visible() && ui.worker.is_none());
        Ok(())
    }
    #[test]
    fn first_capture_keeps_the_pointer_pending_until_pixels_are_read() -> Result<()> {
        let home = tempfile::tempdir()?;
        fs::create_dir(home.path().join("sessions"))?;
        let mut ui = Overlay::new(
            home.path(),
            &Uuid::new_v4().to_string(),
            Input::Coordinate,
            &Cursor::default(),
            true,
            0,
            "",
        )?;
        ui.send(true)?;
        // The configured pointer still has to appear after the screen read.
        assert!(ui.pending && ui.worker.is_none());
        Ok(())
    }
    #[tokio::test]
    async fn color_lock_contention_yields_and_can_be_cancelled() -> Result<()> {
        let home = tempfile::tempdir()?;
        let owner = private_file(&home.path().join("cursor-colors"), false)?;
        owner.try_lock()?;
        let pending = assign(home.path(), "first", None);
        assert!(
            tokio::time::timeout(Duration::from_millis(30), pending)
                .await
                .is_err()
        );
        drop(owner);
        assert_eq!(assign(home.path(), "second", None).await?, PALETTE[0]);
        Ok(())
    }

    #[tokio::test]
    async fn concurrent_colors_and_override() -> Result<()> {
        let home = tempfile::tempdir()?;
        let colors = thread::scope(|s| {
            let jobs: Vec<_> = (0..16)
                .map(|i| {
                    let path = home.path();
                    s.spawn(move || {
                        tokio::runtime::Builder::new_current_thread()
                            .enable_time()
                            .build()
                            .unwrap()
                            .block_on(assign(path, &i.to_string(), None))
                            .unwrap()
                    })
                })
                .collect();
            jobs.into_iter()
                .map(|j| j.join().unwrap())
                .collect::<HashSet<_>>()
        });
        assert_eq!(colors.len(), 16);
        assert!(!colors.contains(&0));
        assert!(colors.contains(&assign(home.path(), "1", None).await?));
        assign(home.path(), "1", Some(parse_color("#DE30b5")?)).await?;
        assert_eq!(assign(home.path(), "1", None).await?, 0xde30b5);
        for bad in ["blue", "#123", "112233", "#+12345", "#112233ff"] {
            assert!(parse_color(bad).is_err())
        }
        assert_eq!(clean_name("A\u{202e}B"), "AB");
        assert_eq!(title("please search for secret"), ("搜索信息", "Searching"));
        Ok(())
    }
}
