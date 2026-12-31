//! Native, task-scoped accessibility. A control reference selects a live
//! semantic element and never grants authority to inject physical input.
#[cfg(windows)]
#[path = "access/windows.rs"]
mod native;
#[cfg(target_os = "linux")]
#[path = "access/linux.rs"]
mod native;
#[cfg(target_os = "macos")]
#[path = "access/macos.rs"]
mod native;
#[cfg(target_os = "macos")]
pub use native::selected_files;
pub use native::selected_text;

use crate::{
    cursor::Overlay,
    desktop::{Point, StopSource, StopToken},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{Semaphore, oneshot},
    time::timeout,
};

/// A conjunctive search of a fresh, window-scoped accessibility tree.
/// Match the public role exactly and the accessible name by substring,
/// both case-insensitively. Values and password names are never searched.
#[derive(Debug, Clone, Default, Serialize, Deserialize, clap::Parser)]
#[command(name = "find", disable_help_flag = true)]
#[serde(default, deny_unknown_fields)]
pub struct Query {
    #[arg(long)]
    pub role: Option<String>,
    #[arg(long)]
    pub name: Option<String>,
    #[arg(long)]
    pub focused: bool,
}

impl Query {
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            self.role.is_some() || self.name.is_some() || self.focused,
            "find requires --role, --name or --focused"
        );
        for term in self.role.iter().chain(&self.name) {
            ensure!(
                !term.trim().is_empty() && term.len() <= SUMMARY_LIMIT && !term.contains('\0'),
                "invalid control query"
            );
        }
        Ok(())
    }

    fn matches(&self, role: &str, name: Option<&str>, focused: bool) -> bool {
        (!self.focused || focused)
            && self
                .role
                .as_ref()
                .is_none_or(|r| role.eq_ignore_ascii_case(r))
            && self.name.as_ref().is_none_or(|needle| {
                name.is_some_and(|name| short(name).to_lowercase().contains(needle))
            })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Action {
    /// Publish a new generation of references for matching controls only.
    Find(Query),
    /// Read the current properties of a verified control, preserving refs.
    Read {
        r#ref: String,
    },
    /// Move keyboard focus within the existing foreground window.
    Focus {
        r#ref: String,
    },
    /// Select this item, retaining existing choices in multi-select lists.
    Select {
        r#ref: String,
    },
    Click {
        r#ref: String,
    },
    SetValue {
        r#ref: String,
        text: String,
    },
    Toggle {
        r#ref: String,
    },
    Check {
        r#ref: String,
    },
    Uncheck {
        r#ref: String,
    },
    Expand {
        r#ref: String,
    },
    Collapse {
        r#ref: String,
    },
    ScrollTo {
        r#ref: String,
    },
    Scroll {
        r#ref: String,
        direction: String,
        amount: u8,
    },
}

impl Action {
    fn args(&self, language: crate::cursor::Language) -> Result<(&str, &str, &str)> {
        let (op, id, label) = match self {
            Self::Find(_) => anyhow::bail!("find does not use a control ref"),
            Self::Read { r#ref } => ("read", r#ref, language.text("读取控件", "Reading control")),
            Self::Focus { r#ref } => (
                "focus",
                r#ref,
                language.text("聚焦控件", "Focusing control"),
            ),
            Self::Select { r#ref } => {
                ("select", r#ref, language.text("选择项目", "Selecting item"))
            }
            Self::Click { r#ref } => (
                "click",
                r#ref,
                language.text("单击控件", "Clicking control"),
            ),
            Self::SetValue { r#ref, text } => {
                ensure!(
                    text.len() <= READ_LIMIT && !text.contains('\0'),
                    "invalid field text"
                );
                (
                    "set-value",
                    r#ref,
                    language.text("填写控件", "Filling control"),
                )
            }
            Self::Check { r#ref } => ("check", r#ref, language.text("勾选", "Checking")),
            Self::Uncheck { r#ref } => ("uncheck", r#ref, language.text("取消勾选", "Unchecking")),
            Self::Toggle { r#ref } => ("toggle", r#ref, language.text("切换", "Toggling")),
            Self::Expand { r#ref } => ("expand", r#ref, language.text("展开", "Expanding")),
            Self::Collapse { r#ref } => ("collapse", r#ref, language.text("折叠", "Collapsing")),
            Self::ScrollTo { r#ref } => (
                "scroll-to",
                r#ref,
                language.text("滚动到控件", "Scrolling to control"),
            ),
            Self::Scroll {
                r#ref,
                direction,
                amount,
            } => {
                ensure!(
                    matches!(direction.as_str(), "left" | "right" | "up" | "down")
                        && (1..=100).contains(amount),
                    "invalid scroll direction or amount"
                );
                (
                    "scroll",
                    r#ref,
                    language.text("滚动控件", "Scrolling control"),
                )
            }
        };
        let (snapshot, index) = id
            .strip_prefix("@s")
            .and_then(|s| s.split_once(":e"))
            .context("expected a qualified @s…:e… control ref")?;
        ensure!(
            id.len() <= 128
                && !snapshot.is_empty()
                && snapshot.bytes().all(|b| b.is_ascii_alphanumeric())
                && !index.is_empty()
                && index.bytes().all(|b| b.is_ascii_digit()),
            "invalid control ref"
        );
        Ok((op, id, label))
    }
    pub fn summary(&self) -> Result<String> {
        if let Self::Find(query) = self {
            query.validate()?;
            // A query can itself contain private UI text. Session history
            // records only the operation, as it does for unfiltered trees.
            return Ok(r#"{"type":"find"}"#.into());
        }
        let (op, id, _) = self.args(Default::default())?;
        Ok(serde_json::json!({"type":op,"ref":id}).to_string())
    }
}

/// Window IDs are opaque and belong to one native desktop. Resolve the
/// selector only on observation. An action always uses the snapshot owner,
/// even when a different window has since become active.
#[derive(Clone, Default)]
struct Target {
    app: Option<String>,
    window: Option<String>,
}
#[derive(Serialize)]
struct Window {
    id: String,
    title: String,
    app: String,
    active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    bounds: Option<Value>,
}
impl Target {
    fn matches(&self, w: &Window) -> bool {
        self.window.as_ref().is_none_or(|id| id == &w.id)
            && self.app.as_ref().is_none_or(|s| {
                let needle = s.to_lowercase();
                w.app.to_lowercase().trim_end_matches(".exe") == needle.trim_end_matches(".exe")
                    || w.title.to_lowercase().contains(&needle)
            })
    }

    fn select<T>(&self, windows: Vec<(Window, T)>) -> Result<(Window, T)> {
        let mut candidates = windows.into_iter().filter(|(w, _)| {
            if self.window.is_none() && self.app.is_none() {
                w.active
            } else {
                self.matches(w)
            }
        });
        let first = candidates
            .next()
            .context("no matching accessible window. Use list-windows and --window-id")?;
        ensure!(
            candidates.next().is_none(),
            "ambiguous target. Choose --window-id"
        );
        Ok(first)
    }
}

const MAX_CONTROLS: usize = 4096;
const MAX_DEPTH: usize = 64;
const MAX_INDEX: usize = 4 << 20;
const DEADLINE: Duration = Duration::from_secs(15);

// Only the latest generation of opaque native identities survives a CLI
// exit. Titles, field values, names and screen rectangles stay in memory.
#[derive(Serialize, Deserialize)]
struct Index {
    snapshot: String,
    owner: native::Owner,
    keys: Vec<native::Key>,
}

impl Index {
    fn resolve(mut self, id: &str) -> Result<(native::Owner, native::Key)> {
        let (snapshot, index) = id
            .strip_prefix('@')
            .and_then(|s| s.split_once(":e"))
            .context("invalid control ref")?;
        ensure!(
            snapshot == self.snapshot,
            "stale or foreign control ref. Take a new snapshot"
        );
        let n: usize = index.parse()?;
        ensure!((1..=self.keys.len()).contains(&n), "unknown control ref");
        Ok((self.owner, self.keys.swap_remove(n - 1)))
    }
}

struct Snapshot {
    window: Window,
    nodes: Vec<Value>,
    index: Index,
    truncated: bool,
    query: Option<Query>,
    visited: usize,
}
impl Snapshot {
    fn new(window: Window, owner: native::Owner, query: Option<Query>) -> Self {
        // Normalize the search term once, before visiting any controls.
        let query = query.map(|mut q| {
            q.name = q.name.map(|s| s.to_lowercase());
            q
        });
        Self {
            window,
            nodes: Vec::new(),
            index: Index {
                snapshot: format!("s{}", uuid::Uuid::new_v4().simple()),
                owner,
                keys: Vec::new(),
            },
            truncated: false,
            query,
            visited: 0,
        }
    }

    // Bound the walk by the number examined, even for a query with no
    // matches. Filter before fetching values, bounds and native identities.
    fn accepts(&mut self, role: &str, name: Option<&str>, focused: bool) -> bool {
        self.visited += 1;
        self.query
            .as_ref()
            .is_none_or(|q| q.matches(role, name, focused))
    }

    fn push(&mut self, mut node: Value, key: Option<native::Key>, depth: usize) {
        if let Some(key) = key {
            self.index.keys.push(key);
            node["ref_id"] = json!(format!(
                "@{}:e{}",
                self.index.snapshot,
                self.index.keys.len()
            ));
        }
        node["depth"] = json!(depth);
        self.nodes.push(node);
    }

    fn publish(self, path: &Path) -> Result<Value> {
        // The task writer lock excludes other observers and actions. A
        // partial write fails closed on the next lookup. Never truncate
        // the old generation until all serialization checks have passed.
        let bytes = serde_json::to_vec(&self.index)?;
        ensure!(bytes.len() <= MAX_INDEX, "accessibility index too large");
        let mut file = crate::session::private_file(path, false)?;
        file.set_len(0)?;
        file.write_all(&bytes)?;
        let mut data = json!({"snapshot_id": self.index.snapshot, "window":self.window,
            "truncated":self.truncated});
        data["nodes"] = Value::Array(self.nodes);
        Ok(data)
    }
}

fn short(text: &str) -> &str {
    &text[..text.floor_char_boundary(SUMMARY_LIMIT)]
}

// Keep trees compact. An explicit read can retrieve as much text as one
// set-value request writes. A partial value is never presented as complete.
const READ_LIMIT: usize = 65536;
const SUMMARY_LIMIT: usize = 1024;
fn text_value(node: &mut Value, text: &str, detail: bool) {
    let limit = if detail { READ_LIMIT } else { SUMMARY_LIMIT };
    let end = text.floor_char_boundary(limit);
    node["value"] = json!(&text[..end]);
    if end < text.len() {
        node["value_truncated"] = json!(true);
    }
}

// A provider call already in flight cannot always be interrupted. Bound
// concurrency across cancelled requests and check again immediately before
// every mutating call, including repeated scroll steps.
struct Job {
    cancelled: Arc<AtomicBool>,
    stop: StopToken,
}
impl Job {
    fn check(&self) -> Result<()> {
        self.stop.check()?;
        ensure!(
            !self.cancelled.load(Ordering::Acquire),
            "accessibility operation cancelled"
        );
        Ok(())
    }

    // Providers may queue a toolkit event and return before its UI thread
    // has processed it. Poll only the resulting state, never repeat input.
    fn confirm(&self, mut observed: impl FnMut() -> Result<bool>) -> Result<()> {
        for delay in [0, 2, 4, 8, 16, 32, 64, 128] {
            self.check()?;
            if delay != 0 {
                std::thread::sleep(Duration::from_millis(delay));
                self.check()?;
            }
            if observed()? {
                return Ok(());
            }
        }
        anyhow::bail!("requested state unconfirmed. Inspect before retrying")
    }
}

struct Cancel(Arc<AtomicBool>);
impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

async fn native_call<T: Send + 'static>(
    stop: StopToken,
    f: impl FnOnce(&native::Backend, &Job) -> Result<T> + Send + 'static,
) -> Result<T> {
    static SLOTS: Semaphore = Semaphore::const_new(4);
    thread_local! {
        // A native connection belongs to one blocking thread. Tokio retires
        // idle workers, releasing COM or the bus without a permanent poller.
        static CONNECTION: RefCell<Option<native::Backend>> = const { RefCell::new(None) };
    }
    let cancel = Cancel(Arc::new(AtomicBool::new(false)));
    let job = Job {
        cancelled: cancel.0.clone(),
        stop,
    };
    timeout(DEADLINE, async move {
        let slot = SLOTS.acquire().await?;
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            job.check()?;
            CONNECTION.with(|state| {
                let mut state = state.borrow_mut();
                if state.is_none() {
                    *state = Some(native::Backend::open()?);
                }
                let result = f(state.as_ref().unwrap(), &job);
                // Never retry a failed action. A stale bus or provider is
                // discarded so a later independent request can reconnect.
                if result.is_err() {
                    *state = None;
                }
                result
            })
        })
        .await?
    })
    .await
    .context("accessibility timed out. Inspect the control before retrying")?
}

// Keep the resolved element on the native thread while the overlay draws.
// A disconnected caller cannot authorize a pending operation. There is no
// second lookup by name, cached rectangle or physical pointer fallback.
struct Preview {
    point: oneshot::Sender<Option<Point>>,
    shown: std::sync::mpsc::Receiver<()>,
}
impl Preview {
    fn show(self, point: Option<Point>) -> Result<()> {
        self.point
            .send(point)
            .map_err(|_| anyhow::anyhow!("cursor owner closed"))?;
        self.shown
            .recv_timeout(DEADLINE)
            .context("cursor unavailable")?;
        Ok(())
    }
}

pub struct Client {
    index: PathBuf,
    target: Target,
    pub(crate) interrupt: StopSource,
    // Only focus needs to coordinate with a visible physical pointer.
    // A semantic client must never extend the lifetime of that pointer.
    pub(crate) pointer: std::sync::Weak<crate::connected::Presentation>,
}
impl Client {
    pub async fn new(
        home: &Path,
        session: &str,
        app: Option<&str>,
        window: Option<&str>,
    ) -> Result<Self> {
        ensure!(
            crate::session::valid(session),
            "invalid accessibility session ID"
        );
        ensure!(
            app.is_none() || window.is_none(),
            "choose --app or --window-id"
        );
        ensure!(
            app.into_iter()
                .chain(window)
                .all(|s| !s.trim().is_empty() && s.len() <= 4096 && !s.contains('\0')),
            "invalid window selector"
        );
        Ok(Self {
            index: home.join("sessions").join(format!("{session}.refs")),
            interrupt: StopSource::default(),
            pointer: Default::default(),
            target: Target {
                app: app.map(str::to_owned),
                window: window.map(str::to_owned),
            },
        })
    }
    pub async fn snapshot(&self) -> Result<Value> {
        self.observe(None).await
    }
    async fn observe(&self, query: Option<Query>) -> Result<Value> {
        let target = self.target.clone();
        let snapshot = native_call(self.interrupt.token(), move |backend, job| {
            backend.snapshot(&target, query, job)
        })
        .await?;
        self.interrupt.check()?;
        snapshot.publish(&self.index)
    }
    pub async fn windows(&self) -> Result<Value> {
        let target = self.target.clone();
        native_call(self.interrupt.token(), move |backend, job| {
            let windows = backend
                .windows(job)?
                .into_iter()
                .map(|(w, _)| w)
                .filter(|w| target.matches(w))
                .collect::<Vec<_>>();
            Ok(json!({"windows": windows}))
        })
        .await
    }
    pub async fn act(&self, action: &Action, ui: &mut Overlay) -> Result<Value> {
        if let Action::Find(query) = action {
            query.validate()?;
            return self.observe(Some(query.clone())).await;
        }
        let (op, id, label) = action.args(ui.language)?;
        let file = crate::session::private_file(&self.index, false)?;
        let mut bytes = Vec::new();
        file.take(MAX_INDEX as u64 + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= MAX_INDEX, "invalid control index");
        let index: Index = serde_json::from_slice(&bytes)
            .context("missing or invalid snapshot. Take a new snapshot")?;
        let (owner, key) = index.resolve(id)?;
        let target = self.target.clone();
        if matches!(action, Action::Read { .. }) {
            let mut node = native_call(self.interrupt.token(), move |backend, job| {
                backend.read(&target, &owner, &key, job)
            })
            .await?;
            node["ref_id"] = json!(id);
            let mut data = json!({"action": op, "ref_id": id});
            data["node"] = node;
            return Ok(data);
        }
        let action = action.clone();
        let (point, position) = oneshot::channel();
        let (ack, shown) = std::sync::mpsc::sync_channel(1);
        let preview = ui.visible().then_some(Preview { point, shown });
        let pointer = self.pointer.clone();
        let operation = native_call(self.interrupt.token(), move |backend, job| {
            // Focus redirects keyboard input. Keep the physical lease in
            // the worker until the provider returns, even if the calling
            // future is cancelled while a native request is in flight.
            let _lease = matches!(action, Action::Focus { .. })
                .then(|| crate::connected::Presentation::focus(&pointer))
                .transpose()?;
            backend.act(&target, &owner, &key, &action, preview, job)
        });
        tokio::pin!(operation);
        tokio::select! {
            result = &mut operation => result?,
            result = position => {
                if let Ok(at) = result {
                    ui.show(at, label, true)?;
                    ack.send(()).context("accessibility worker closed")?;
                }
                operation.await?;
            }
        }
        Ok(json!({"action": op, "ref_id": id}))
    }
}

fn cursor_point(v: &Value, role: &str, _owner: Option<isize>) -> Option<Point> {
    let (x, y, w, h) = (
        v["x"].as_f64()?,
        v["y"].as_f64()?,
        v["width"].as_f64()?,
        v["height"].as_f64()?,
    );
    if w <= 0. || h <= 0. {
        return None;
    }
    // A checkbox or radio can own the entire row, including blank space
    // beyond its text. Aim at its indicator. Ordinary buttons, switches and
    // fields have no separate glyph, so their center remains the target.
    let center = [(x + w / 2.).floor() as i32, (y + h / 2.).floor() as i32];
    if !matches!(role, "checkbox" | "radiobutton") {
        return Some(center);
    }
    #[cfg(windows)]
    let Some((extent, right)) = indicator_layout(center, [w, h], role, _owner) else {
        return Some(center);
    };
    #[cfg(target_os = "linux")]
    // AT-SPI includes the label in a GTK check button's allocation. Its
    // leading square includes the indicator and the theme's outer padding.
    let (extent, right) = (24., false);
    // AX checkboxes on macOS include their label. Bound the inset by
    // the physical row height so Retina indicators scale with the control.
    #[cfg(target_os = "macos")]
    let (extent, right) = (h, false);
    let inset = w.min(h).min(extent) / 2.;
    let tip = if right { x + w - inset } else { x + inset };
    Some([tip.floor() as i32, center[1]])
}

#[cfg(windows)]
fn indicator_layout(
    [x, y]: Point,
    [width, height]: [f64; 2],
    role: &str,
    owner: Option<isize>,
) -> Option<(f64, bool)> {
    use std::ptr::{null, null_mut};
    use windows_sys::{
        Win32::{
            Foundation::{HWND, POINT, RECT, SIZE},
            Graphics::Gdi::ScreenToClient,
            UI::{
                Controls::*,
                HiDpi::{GetDpiForWindow, OpenThemeDataForDpi},
                WindowsAndMessaging::*,
            },
        },
        core::w,
    };
    // SAFETY: the point is already in physical pixels. These queries neither
    // focus the window nor send input. A disappearing HWND yields no style.
    unsafe {
        // UIA bounds are physical. A DPI-virtualized caller can hit a different
        // child (or even a different window) at a scaled desktop position.
        let _physical = crate::desktop::windows::PhysicalPixels::enter().ok()?;
        let hwnd = if let Some(owner) = owner {
            // Walk the snapshot's window even if another app is in front.
            // This is a read-only style lookup, independent of input delivery.
            let mut parent = owner as HWND;
            for _ in 0..32 {
                let mut point = POINT { x, y };
                if ScreenToClient(parent, &mut point) == 0 {
                    break;
                }
                let child =
                    ChildWindowFromPointEx(parent, point, CWP_SKIPINVISIBLE | CWP_SKIPTRANSPARENT);
                if child.is_null() || child == parent {
                    break;
                }
                parent = child;
            }
            parent
        } else {
            WindowFromPoint(POINT { x, y })
        };
        let mut rect = RECT::default();
        let measured = GetWindowRect(hwnd, &mut rect) != 0;
        let dpi = GetDpiForWindow(hwnd).max(96);
        let mut class = [0; 32];
        let len = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
        let mut right = false;
        // An occluding control must not dictate the target's layout.
        if measured
            && rect.right - rect.left == width as i32
            && rect.bottom - rect.top == height as i32
            && rect.left + (width / 2.) as i32 == x
            && rect.top + (height / 2.) as i32 == y
            && String::from_utf16_lossy(&class[..len as usize]).eq_ignore_ascii_case("button")
        {
            let style = GetWindowLongW(hwnd, GWL_STYLE);
            if style & BS_PUSHLIKE != 0 {
                // A push-like toggle paints the whole face, without a box.
                return None;
            }
            let mirrored = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_LAYOUTRTL != 0;
            right = (style & BS_LEFTTEXT != 0) ^ mirrored;
        }
        // Use the theme's actual glyph width at the target DPI. A null HWND
        // keeps the theme handle independent of the application being marked.
        let theme = OpenThemeDataForDpi(null_mut(), w!("Button"), dpi);
        let mut size = SIZE::default();
        if theme != 0 {
            let (part, state) = if role == "checkbox" {
                (BP_CHECKBOX, CBS_UNCHECKEDNORMAL)
            } else {
                (BP_RADIOBUTTON, RBS_UNCHECKEDNORMAL)
            };
            let ok = GetThemePartSize(theme, null_mut(), part, state, null(), TS_TRUE, &mut size);
            CloseThemeData(theme);
            if ok >= 0 && size.cx > 0 {
                return Some((size.cx as f64, right));
            }
        }
        // Classic Win32 check marks occupy 13 logical pixels at 96 DPI.
        Some((13. * dpi as f64 / 96., right))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn find_requires_a_public_attribute_and_keeps_the_query_out_of_history() -> Result<()> {
        let search: Action = serde_json::from_value(json!({
            "type":"find", "role":"BUTton", "name":"蓝色a", "focused":true
        }))?;
        assert_eq!(search.summary()?, r#"{"type":"find"}"#);
        let Action::Find(query) = search else {
            unreachable!()
        };
        assert!(query.matches("button", Some("蓝色A"), true));
        assert!(!query.matches("button", Some("蓝色A"), false));
        assert!(!query.matches("textbox", Some("蓝色A"), true));
        assert!(!query.matches("button", None, true));
        for invalid in [
            json!({"type":"find"}),
            json!({"type":"find","role":" "}),
            json!({"type":"find","name":"a\0b"}),
            json!({"type":"find","name":"a".repeat(1025)}),
            json!({"type":"find","value":"private"}),
            json!({"type":"find","focused":false}),
        ] {
            assert!(
                serde_json::from_value::<Action>(invalid)
                    .ok()
                    .and_then(|a| a.summary().ok())
                    .is_none()
            );
        }
        Ok(())
    }

    #[test]
    fn single_control_reads_extend_the_preview_at_utf8_boundaries() {
        let input = "界".repeat(READ_LIMIT / 3 + 1);
        for (detail, limit) in [(false, SUMMARY_LIMIT), (true, READ_LIMIT)] {
            let mut node = json!({});
            text_value(&mut node, &input, detail);
            assert_eq!(node["value"], &input[..limit / 3 * 3]);
            assert_eq!(node["value_truncated"], true);
            let mut exact = json!({});
            text_value(&mut exact, &"a".repeat(limit), detail);
            assert!(exact.get("value_truncated").is_none());
        }
    }

    #[test]
    fn application_matches_are_narrowed_by_window_identity() -> Result<()> {
        let windows = || {
            ["one", "two"]
                .map(|id| {
                    (
                        Window {
                            id: id.into(),
                            title: "Same title".into(),
                            app: "App.exe".into(),
                            active: id == "one",
                            bounds: None,
                        },
                        id,
                    )
                })
                .into()
        };
        let all = Target {
            app: Some("app".into()),
            window: None,
        };
        assert!(all.select(windows()).is_err());
        let exact = Target {
            app: None,
            window: Some("two".into()),
        };
        assert_eq!(exact.select(windows())?.1, "two");
        assert_eq!(Target::default().select(windows())?.1, "one");
        Ok(())
    }

    #[test]
    fn semantic_input_cannot_select_physical_delivery() {
        for s in [
            r#"{"type":"click","at":[8,9]}"#,
            r#"{"type":"press","key":"enter"}"#,
            r#"{"type":"click","ref":"--headed"}"#,
            r#"{"type":"click","ref":"@e1"}"#,
        ] {
            assert!(
                serde_json::from_str::<Action>(s)
                    .ok()
                    .and_then(|a| a.summary().ok())
                    .is_none()
            )
        }
        let a = Action::SetValue {
            r#ref: "@s123abc:e4".into(),
            text: "secret".into(),
        };
        assert!(!a.summary().unwrap().contains("secret"));
    }
    #[test]
    fn indicator_targets_stay_inside_the_visible_end_of_a_wide_row() {
        // Negative screen origins are valid on a monitor left of the primary
        // display. The right/bottom edges of a UIA or AT-SPI rect are exclusive.
        let wide = serde_json::json!({"x":-480,"y":5,"width":255,"height":21});
        for role in ["button", "switch", "textfield"] {
            assert_eq!(cursor_point(&wide, role, None), Some([-353, 15]));
        }
        for role in ["checkbox", "radiobutton"] {
            let [x, y] = cursor_point(&wide, role, None).unwrap();
            assert!((-480..-459).contains(&x));
            assert_eq!(y, 15);
            let tiny = serde_json::json!({"x":-5,"y":8,"width":1,"height":1});
            assert_eq!(cursor_point(&tiny, role, None), Some([-5, 8]));
        }
        let empty = serde_json::json!({"x":1,"y":0,"width":0,"height":12});
        assert_eq!(cursor_point(&empty, "checkbox", None), None);
        assert_eq!(cursor_point(&Value::Null, "button", None), None);
    }
}
