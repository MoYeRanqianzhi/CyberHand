//! AT-SPI wire protocol over the user's local accessibility bus. A unique
//! bus name, bus generation and object path bind a ref to one live app.
//! No AT-SPI client daemon, shell, XTEST or physical pointer is involved.
use super::{
    Action, Job, MAX_CONTROLS, MAX_DEPTH, Preview, Query, READ_LIMIT, SUMMARY_LIMIT, Snapshot,
    Target, Window, cursor_point, short, text_value,
};
use anyhow::{Context, Result, bail, ensure};
use dbus::{
    Path,
    blocking::{Connection, Proxy, stdintf::org_freedesktop_dbus::Properties},
    strings::BusName,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    env,
    time::Duration,
};

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const COMPONENT: &str = "org.a11y.atspi.Component";
const ACTION: &str = "org.a11y.atspi.Action";
const VALUE: &str = "org.a11y.atspi.Value";
const EDIT: &str = "org.a11y.atspi.EditableText";
const TEXT: &str = "org.a11y.atspi.Text";
const SELECTION: &str = "org.a11y.atspi.Selection";
const ROOT: &str = "/org/a11y/atspi/accessible/root";
const TIMEOUT: Duration = Duration::from_millis(1500);
type Object = (String, Path<'static>);
type Element<'a> = Proxy<'static, &'a Connection>;

// AT-SPI state sets are arrays of little-indexed 32-bit words. Keep the
// indices here alongside the protocol boundary, including states above 31.
const ACTIVE: usize = 1;
const CHECKED: usize = 4;
const DEFUNCT: usize = 6;
const EDITABLE: usize = 7;
const ENABLED: usize = 8;
const EXPANDABLE: usize = 9;
const EXPANDED: usize = 10;
const FOCUSABLE: usize = 11;
const FOCUSED: usize = 12;
const HORIZONTAL: usize = 14;
const MODAL: usize = 16;
const SELECTABLE: usize = 22;
const SELECTED: usize = 23;
const SENSITIVE: usize = 24;
const SHOWING: usize = 25;
const STALE: usize = 27;
const VERTICAL: usize = 29;
const VISIBLE: usize = 30;
const INDETERMINATE: usize = 32;
const CHECKABLE: usize = 41;
const READ_ONLY: usize = 43;

fn has(state: &[u32], index: usize) -> bool {
    state
        .get(index / 32)
        .is_some_and(|word| word & (1 << (index % 32)) != 0)
}

#[derive(Serialize, Deserialize)]
pub(super) struct Owner {
    bus: String,
    app: String,
    path: String,
}
#[derive(Serialize, Deserialize)]
pub(super) struct Key {
    path: String,
    role: u32,
    identity: u64,
}

fn identity(role: u32, name: &str) -> u64 {
    // Password contents must never enter the index, even through a toolkit
    // that mistakenly exposes the current text as an accessible name.
    let name = if role == 40 { "" } else { name };
    u64::from_le_bytes(Sha256::digest(name.as_bytes())[..8].try_into().unwrap())
}

pub(super) struct Backend {
    bus: Connection,
    generation: String,
}

fn connect(address: &str) -> Result<Connection> {
    // Explicit local addresses prevent libdbus from invoking an autolaunch
    // program or accepting a fallback transport in a desktop environment.
    ensure!(
        !address.contains([';', '\0'])
            && (address.starts_with("unix:path=") || address.starts_with("unix:abstract=")),
        "expected a local desktop D-Bus socket"
    );
    Ok(Connection::new_address(address)?)
}

impl Backend {
    pub(super) fn open() -> Result<Self> {
        let address = if let Ok(address) = env::var("AT_SPI_BUS_ADDRESS") {
            address
        } else {
            let address = env::var("DBUS_SESSION_BUS_ADDRESS")
                .or_else(|_| env::var("XDG_RUNTIME_DIR").map(|dir| format!("unix:path={dir}/bus")))
                .context("a desktop session bus is required for AT-SPI")?;
            let session = connect(&address)?;
            let (address,): (String,) = session
                .with_proxy("org.a11y.Bus", "/org/a11y/bus", TIMEOUT)
                .method_call("org.a11y.Bus", "GetAddress", ())
                .context("AT-SPI bus unavailable")?;
            address
        };
        let bus = connect(&address)?;
        let (generation,): (String,) = bus
            .with_proxy("org.freedesktop.DBus", "/org/freedesktop/DBus", TIMEOUT)
            .method_call("org.freedesktop.DBus", "GetId", ())?;
        Ok(Self { bus, generation })
    }

    fn element(&self, app: &str, path: &str) -> Result<Element<'_>> {
        // Validate provider-supplied bus names and stored paths before
        // passing them to the infallible D-Bus proxy constructors.
        ensure!(
            app.starts_with(':') && !app.contains('\0') && !path.contains('\0'),
            "invalid AT-SPI object"
        );
        let name =
            BusName::new(app.to_owned()).map_err(|_| anyhow::anyhow!("invalid AT-SPI bus name"))?;
        let path =
            Path::new(path.to_owned()).map_err(|_| anyhow::anyhow!("invalid AT-SPI path"))?;
        Ok(self.bus.with_proxy(name, path, TIMEOUT))
    }

    fn window(&self, app: &str, path: &str, name: &str, geometry: bool) -> Result<Window> {
        let win = self.element(app, path)?;
        let title: String = win.get(ACCESSIBLE, "Name")?;
        let state = states(&win)?;
        ensure!(
            !has(&state, DEFUNCT) && !has(&state, STALE),
            "window closed"
        );
        Ok(Window {
            // A new bus can assign the same unique name and object path
            // to an unrelated window. Never accept a previous bus's ID.
            id: format!("{}:{app}{path}", self.generation),
            title: short(&title).into(),
            app: short(name).into(),
            active: has(&state, ACTIVE),
            bounds: geometry.then(|| bounds(&win)).flatten(),
        })
    }

    pub(super) fn windows(&self, job: &Job) -> Result<Vec<(Window, Owner)>> {
        let registry = self
            .bus
            .with_proxy("org.a11y.atspi.Registry", ROOT, TIMEOUT);
        let (apps,): (Vec<Object>,) = registry.method_call(ACCESSIBLE, "GetChildren", ())?;
        let mut result = Vec::new();
        for (app, path) in apps {
            job.check()?;
            let Ok(root) = self.element(&app, &path) else {
                continue;
            };
            let Ok(windows) = children(&root) else {
                continue;
            };
            let name: String = root.get(ACCESSIBLE, "Name").unwrap_or_default();
            for (dest, path) in windows {
                job.check()?;
                if dest != app {
                    continue;
                }
                if let Ok(w) = self.window(&app, &path, &name, true) {
                    result.push((
                        w,
                        Owner {
                            bus: self.generation.clone(),
                            app: app.clone(),
                            path: path.to_string(),
                        },
                    ));
                }
            }
        }
        Ok(result)
    }

    fn select(&self, target: &Target, job: &Job) -> Result<(Window, Owner)> {
        let Some(id) = &target.window else {
            return target.select(self.windows(job)?);
        };
        let (generation, id) = id.split_once(':').context("invalid AT-SPI window ID")?;
        ensure!(
            generation == self.generation,
            "AT-SPI bus changed. List windows again"
        );
        let (app, _) = id.split_once('/').context("invalid AT-SPI window ID")?;
        let root = self.element(app, ROOT)?;
        let (_, path) = children(&root)?
            .into_iter()
            .find(|(dest, path)| dest == app && format!("{dest}{path}") == id)
            .context("window no longer belongs to this application")?;
        let name: String = root.get(ACCESSIBLE, "Name").unwrap_or_default();
        let window = self.window(app, &path, &name, true)?;
        Ok((
            window,
            Owner {
                bus: self.generation.clone(),
                app: app.into(),
                path: path.to_string(),
            },
        ))
    }

    pub(super) fn snapshot(
        &self,
        target: &Target,
        query: Option<Query>,
        job: &Job,
    ) -> Result<Snapshot> {
        let (w, owner) = self.select(target, job)?;
        let app = &owner.app.clone();
        let mut pending = vec![(owner.path.clone(), 0)];
        let mut snapshot = Snapshot::new(w, owner, query);
        let mut visited = HashSet::new();
        // GetItems batches metadata for conforming providers. Older Qt
        // and virtualized controls may expose only the ordinary Accessible
        // methods. Always follow the selected window's own descendants.
        let mut cache = self.cache(app).unwrap_or_default();
        while let Some((path, depth)) = pending.pop() {
            job.check()?;
            if !visited.insert(path.clone()) {
                continue;
            }
            if visited.len() > MAX_CONTROLS {
                snapshot.truncated = true;
                break;
            }
            let e = self.element(app, &path)?;
            let info = match cache.remove(&path) {
                Some(info) => info,
                None => match Info::read(&e) {
                    Ok(node) => node,
                    Err(err) if depth == 0 => return Err(err),
                    Err(_) => {
                        snapshot.truncated = true;
                        continue;
                    }
                },
            };
            if has(&info.state, DEFUNCT) || has(&info.state, STALE) {
                continue;
            }
            if snapshot.accepts(
                info.role_name(),
                (info.role != 40).then_some(&info.name),
                has(&info.state, FOCUSED),
            ) {
                let key = Key {
                    path,
                    role: info.role,
                    identity: identity(info.role, &info.name),
                };
                let node = info.describe(&e, false);
                snapshot.push(node, Some(key), depth);
            }
            if info.count == 0 {
                continue;
            }
            if depth == MAX_DEPTH {
                snapshot.truncated = true;
                continue;
            }
            let paths = if info.count > 0 && info.count as usize == info.children.len() {
                info.children
                    .into_iter()
                    .map(|(_, p)| p)
                    .collect::<Vec<_>>()
            } else if let Ok(list) = children(&e) {
                list.into_iter()
                    .filter_map(|(dest, p)| {
                        if dest == *app {
                            Some(p.to_string())
                        } else {
                            snapshot.truncated = true;
                            None
                        }
                    })
                    .collect()
            } else {
                snapshot.truncated = true;
                continue;
            };
            let room = MAX_CONTROLS.saturating_sub(pending.len() + visited.len());
            snapshot.truncated |= paths.len() > room;
            pending.extend(paths.into_iter().take(room).rev().map(|p| (p, depth + 1)));
        }
        ensure!(
            snapshot.visited != 0,
            "window disappeared during observation"
        );
        Ok(snapshot)
    }

    fn cache(&self, app: &str) -> Result<HashMap<String, Info>> {
        // The Cache wire entry is (object, application, parent, index,
        // count, interfaces, name, role, description, state words).
        type Item = (
            Object,
            Object,
            Object,
            i32,
            i32,
            Vec<String>,
            String,
            u32,
            String,
            Vec<u32>,
        );
        let cache = self.element(app, "/org/a11y/atspi/cache")?;
        let (items,): (Vec<Item>,) = cache.method_call("org.a11y.atspi.Cache", "GetItems", ())?;
        let mut map = HashMap::new();
        let mut links = Vec::new();
        for (
            (dest, path),
            _,
            (parent, parent_path),
            index,
            count,
            interfaces,
            name,
            role,
            _,
            state,
        ) in items.into_iter().take(MAX_CONTROLS)
        {
            if dest != app {
                continue;
            }
            if parent == app && index >= 0 {
                links.push((parent_path, index, path.to_string()));
            }
            map.insert(
                path.to_string(),
                Info {
                    name,
                    role,
                    state,
                    interfaces,
                    count,
                    children: Vec::new(),
                },
            );
        }
        for (parent, index, path) in links {
            if let Some(info) = map.get_mut(&*parent) {
                info.children.push((index, path));
            }
        }
        for node in map.values_mut() {
            node.children.sort_unstable_by_key(|v| v.0);
        }
        Ok(map)
    }

    fn resolve(
        &self,
        target: &Target,
        owner: &Owner,
        key: &Key,
        job: &Job,
    ) -> Result<(Element<'_>, Info)> {
        ensure!(
            owner.bus == self.generation,
            "AT-SPI bus restarted. Take a new snapshot"
        );
        let app = &owner.app;
        let root = self.element(app, ROOT)?;
        let name = if target.app.is_some() {
            root.get(ACCESSIBLE, "Name")?
        } else {
            String::new()
        };
        // A formerly top-level panel can survive its removal from the
        // application's window list. Its old controls are no longer valid.
        let (dest, parent): Object = self.element(app, &owner.path)?.get(ACCESSIBLE, "Parent")?;
        ensure!(
            dest == *app && &*parent == ROOT,
            "target window was detached"
        );
        let window = self.window(app, &owner.path, &name, false)?;
        ensure!(
            target.matches(&window),
            "target does not match the control window"
        );
        let element = self.element(app, &key.path)?;
        let info = Info::read(&element).context("control unavailable. Take a new snapshot")?;
        ensure!(
            key.role == info.role
                && key.identity == identity(info.role, &info.name)
                && !has(&info.state, DEFUNCT)
                && !has(&info.state, STALE),
            "control identity changed. Take a new snapshot"
        );
        // A live object may have been reparented. Only walk unique bus
        // names belonging to the original app and bound the ancestor walk.
        let mut path = key.path.clone();
        for _ in 0..MAX_DEPTH {
            if path == owner.path {
                break;
            }
            job.check()?;
            let (dest, parent): Object = self.element(app, &path)?.get(ACCESSIBLE, "Parent")?;
            ensure!(
                dest == *app && &*parent != ROOT,
                "control left the target window"
            );
            path = parent.to_string();
        }
        ensure!(path == owner.path, "control left the target window");
        Ok((element, info))
    }

    pub(super) fn read(
        &self,
        target: &Target,
        owner: &Owner,
        key: &Key,
        job: &Job,
    ) -> Result<Value> {
        // A disabled control remains observable. Resolve its live object
        // rather than trusting a value or state from the application's cache.
        let (element, info) = self.resolve(target, owner, key, job)?;
        Ok(info.describe(&element, true))
    }

    // GTK can keep the owner and every field enabled while a modal dialog
    // blocks user interaction. Inspect only top-level siblings in this
    // application, after any preview. Ordinary background windows remain
    // actionable. Two nested modal dialogs need an unambiguous active one.
    fn check_modal(&self, owner: &Owner, job: &Job) -> Result<()> {
        let app = &owner.app;
        let windows = children(&self.element(app, ROOT)?)?;
        ensure!(
            windows.len() <= MAX_CONTROLS,
            "too many application windows"
        );
        ensure!(
            windows
                .iter()
                .any(|(dest, path)| dest == app && **path == owner.path),
            "target window was detached"
        );
        for (dest, path) in windows {
            if dest != *app || *path == owner.path {
                continue;
            }
            job.check()?;
            let state = states(&self.element(app, &path)?)?;
            if has(&state, MODAL)
                && (has(&state, SHOWING) || has(&state, VISIBLE) || has(&state, ACTIVE))
                && !has(&state, DEFUNCT)
                && !has(&state, STALE)
            {
                let current = states(&self.element(app, &owner.path)?)?;
                ensure!(
                    has(&current, MODAL) && has(&current, ACTIVE) && !has(&state, ACTIVE),
                    "a modal dialog blocks the target window"
                );
            }
        }
        Ok(())
    }

    pub(super) fn act(
        &self,
        target: &Target,
        owner: &Owner,
        key: &Key,
        action: &Action,
        preview: Option<Preview>,
        job: &Job,
    ) -> Result<()> {
        let app = &owner.app;
        let (mut element, mut info) = self.resolve(target, owner, key, job)?;
        ensure!(info.enabled(), "control disabled");
        if let Some(preview) = preview {
            let at = if has(&info.state, SHOWING) {
                bounds(&element).and_then(|b| cursor_point(&b, role(key.role), None))
            } else {
                None
            };
            preview.show(at)?;
            if matches!(action, Action::Focus { .. } | Action::Select { .. }) {
                // A toolkit may have replaced the list or changed the
                // destination while the cursor was being presented.
                (element, info) = self.resolve(target, owner, key, job)?;
                ensure!(info.enabled(), "control disabled");
            }
        }
        self.check_modal(owner, job)?;
        job.check()?;
        match action {
            Action::Read { .. } | Action::Find(_) => unreachable!("read-only operation"),
            Action::Focus { .. } => {
                ensure!(
                    has(&info.state, FOCUSABLE) && has(&info.state, SHOWING),
                    "control cannot accept keyboard focus"
                );
                let window = self.element(app, &owner.path)?;
                ensure_idle_input()?;
                ensure!(
                    has(&states(&window)?, ACTIVE),
                    "focus requires the foreground window"
                );
                job.check()?;
                let (ok,): (bool,) = element.method_call(COMPONENT, "GrabFocus", ())?;
                ensure!(ok, "control rejected keyboard focus");
                job.confirm(|| {
                    Ok(has(&states(&element)?, FOCUSED) && has(&states(&window)?, ACTIVE))
                })?;
            }
            Action::Select { .. } => {
                ensure!(
                    has(&info.state, SELECTABLE),
                    "control is not a selectable item"
                );
                if has(&info.state, SELECTED) {
                    return Ok(());
                }
                // SelectChild addresses the current parent by index. Check
                // the reverse mapping immediately before sending the one
                // mutation, since an insertion can move a live sibling.
                let (dest, parent): Object = element.get(ACCESSIBLE, "Parent")?;
                ensure!(
                    dest == *app && &*parent != ROOT,
                    "invalid selection container"
                );
                let parent = self.element(app, &parent)?;
                let (index,): (i32,) = element.method_call(ACCESSIBLE, "GetIndexInParent", ())?;
                ensure!(index >= 0, "item left its selection container");
                let ((dest, path),): (Object,) =
                    parent.method_call(ACCESSIBLE, "GetChildAtIndex", (index,))?;
                ensure!(dest == *app && *path == key.path, "selection item moved");
                job.check()?;
                let (ok,): (bool,) = parent.method_call(SELECTION, "SelectChild", (index,))?;
                ensure!(ok, "selection rejected");
                job.confirm(|| Ok(has(&states(&element)?, SELECTED)))?;
            }
            Action::Click { .. } => invoke(
                &element,
                &["click", "press", "activate", "toggle", "jump", "open"],
                job,
            )?,
            Action::Check { .. } | Action::Uncheck { .. } | Action::Toggle { .. } => {
                ensure!(info.checkable(), "control cannot be toggled");
                let wanted = match action {
                    Action::Check { .. } => Some(true),
                    Action::Uncheck { .. } => Some(false),
                    _ => None,
                };
                if let Some(wanted) = wanted {
                    ensure!(
                        !has(&info.state, INDETERMINATE),
                        "ambiguous tri-state control"
                    );
                    if has(&info.state, CHECKED) == wanted {
                        return Ok(());
                    }
                    ensure!(
                        !matches!(info.role, 44 | 45) || wanted,
                        "a radio button cannot be unchecked individually"
                    );
                }
                invoke(&element, &["toggle", "click", "press", "activate"], job)?;
                if let Some(wanted) = wanted {
                    job.confirm(|| {
                        let current = states(&element)?;
                        Ok(!has(&current, INDETERMINATE) && has(&current, CHECKED) == wanted)
                    })?;
                }
            }
            Action::SetValue { text, .. } => {
                ensure!(!has(&info.state, READ_ONLY), "read-only control");
                if info.supports(EDIT) {
                    ensure!(has(&info.state, EDITABLE), "field is not editable");
                    job.check()?;
                    let (ok,): (bool,) = element
                        .method_call(EDIT, "SetTextContents", (text.as_str(),))
                        .map_err(|_| {
                            anyhow::anyhow!("field update unconfirmed. Inspect before retrying")
                        })?;
                    ensure!(ok, "field rejected value");
                } else if info.supports(VALUE) {
                    set_number(
                        &element,
                        text.parse().context("expected a numeric value")?,
                        job,
                    )?;
                } else {
                    bail!("control has no editable value");
                }
            }
            Action::Expand { .. } | Action::Collapse { .. } => {
                ensure!(
                    has(&info.state, EXPANDABLE),
                    "control cannot expand or collapse"
                );
                let expand = matches!(action, Action::Expand { .. });
                if expand != has(&info.state, EXPANDED) {
                    let operation = if expand { "expand" } else { "collapse" };
                    invoke(
                        &element,
                        &[
                            operation,
                            "expand or contract",
                            "expand or collapse",
                            "toggle",
                        ],
                        job,
                    )?;
                    job.confirm(|| Ok(has(&states(&element)?, EXPANDED) == expand))?;
                }
            }
            Action::ScrollTo { .. } => {
                // ATSPI_SCROLL_ANYWHERE preserves the current viewport
                // whenever the element is already completely visible.
                job.check()?;
                let (ok,): (bool,) = element.method_call(COMPONENT, "ScrollTo", (6u32,))?;
                ensure!(ok, "control cannot be scrolled into view");
            }
            Action::Scroll {
                direction, amount, ..
            } => {
                let axis = if matches!(direction.as_str(), "left" | "right") {
                    HORIZONTAL
                } else {
                    VERTICAL
                };
                let delta = if matches!(direction.as_str(), "left" | "up") {
                    -1.
                } else {
                    1.
                };
                let bar = if info.role == 48 && has(&info.state, axis) {
                    element
                } else {
                    let mut found = None;
                    for (dest, path) in children(&element)?.into_iter().take(128) {
                        job.check()?;
                        if dest != *app {
                            continue;
                        }
                        let child = self.element(app, &path)?;
                        let (role,): (u32,) = child.method_call(ACCESSIBLE, "GetRole", ())?;
                        if role == 48 && has(&states(&child)?, axis) {
                            ensure!(found.is_none(), "multiple matching scrollbars");
                            found = Some(child);
                        }
                    }
                    found.context("no matching semantic scrollbar")?
                };
                let current: f64 = bar.get(VALUE, "CurrentValue")?;
                let step: f64 = bar.get(VALUE, "MinimumIncrement")?;
                ensure!(step.is_finite() && step > 0., "missing scrollbar step");
                let min: f64 = bar.get(VALUE, "MinimumValue")?;
                let max: f64 = bar.get(VALUE, "MaximumValue")?;
                ensure!(
                    min.is_finite() && max.is_finite() && min <= max,
                    "invalid scrollbar range"
                );
                set_number(
                    &bar,
                    (current + delta * f64::from(*amount) * step).clamp(min, max),
                    job,
                )?;
            }
        }
        Ok(())
    }
}

// Observe held buttons and keys without opening a physical input device
// or relying on XTEST. Xwayland cannot report native Wayland input.
fn ensure_idle_input() -> Result<()> {
    use x11rb::{connection::Connection as _, protocol::xproto::ConnectionExt as _};
    ensure!(
        env::var("XDG_SESSION_TYPE").as_deref() != Ok("wayland")
            && env::var_os("WAYLAND_DISPLAY").is_none(),
        "focus requires verifiable X11 input"
    );
    let (conn, screen) = x11rb::connect(None).context("focus requires verifiable X11 input")?;
    let pointer = conn.query_pointer(conn.setup().roots[screen].root)?;
    let keys = conn.query_keymap()?;
    let pointer = pointer.reply()?;
    // Core buttons 1..5 occupy bits 8..12. The upper bits can encode the
    // active XKB layout group even when no button or key is depressed.
    if !pointer.same_screen
        || u16::from(pointer.mask) & 0x1f00 != 0
        || keys.reply()?.keys.iter().any(|k| *k != 0)
    {
        anyhow::bail!("focus requires idle keyboard and mouse buttons");
    }
    Ok(())
}

fn states(e: &Element<'_>) -> Result<Vec<u32>> {
    let (state,) = e.method_call(ACCESSIBLE, "GetState", ())?;
    Ok(state)
}
fn children(e: &Element<'_>) -> Result<Vec<Object>> {
    let (objects,) = e.method_call(ACCESSIBLE, "GetChildren", ())?;
    Ok(objects)
}

/// Read one highlighted range from the focused AT-SPI text control of a
/// foreground X11 window. Run on a worker thread. A toolkit can own PRIMARY
/// through a hidden, process-wide window, which cannot identify the view
/// the user selected. Query the live view instead of trusting that owner.
pub fn selected_text(window: u32) -> Result<String> {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};
    let (x, _) = x11rb::connect(None)?;
    let atom = x.intern_atom(true, b"_NET_WM_PID")?.reply()?.atom;
    let foreground_pid = || -> Result<u32> {
        let mut current = x.get_input_focus()?.reply()?.focus;
        for _ in 0..MAX_DEPTH {
            if current == window {
                break;
            }
            ensure!(current > 1, "window lost focus");
            current = x.query_tree(current)?.reply()?.parent;
        }
        ensure!(window > 1 && current == window, "window lost focus");
        x.get_property(false, window, atom, AtomEnum::CARDINAL, 0, 1)?
            .reply()?
            .value32()
            .and_then(|mut values| values.next())
            .filter(|pid| *pid != 0)
            .context("no window process")
    };
    let pid = foreground_pid()?;
    let backend = Backend::open()?;
    let bus = &backend.bus;
    let registry = bus.with_proxy("org.a11y.atspi.Registry", ROOT, TIMEOUT);
    let dbus = bus.with_proxy("org.freedesktop.DBus", "/org/freedesktop/DBus", TIMEOUT);
    let (apps,): (Vec<Object>,) = registry.method_call(ACCESSIBLE, "GetChildren", ())?;
    let mut active = None;
    let deadline = std::time::Instant::now() + TIMEOUT;
    // Several windows can share the same PID. Ask the bus for the owner
    // before contacting an application, then require one active child.
    ensure!(apps.len() <= MAX_CONTROLS, "too many applications");
    for (app, path) in apps {
        ensure!(std::time::Instant::now() < deadline, "selection timed out");
        let Ok((owner,)) = dbus.method_call::<(u32,), _, _, _>(
            "org.freedesktop.DBus",
            "GetConnectionUnixProcessID",
            (&app,),
        ) else {
            continue;
        };
        if owner != pid {
            continue;
        }
        for (dest, child) in children(&backend.element(&app, &path)?)? {
            ensure!(std::time::Instant::now() < deadline, "selection timed out");
            if dest == app {
                let view = backend.element(&app, &child)?;
                if has(&states(&view)?, ACTIVE) {
                    ensure!(active.is_none(), "ambiguous foreground window");
                    active = Some((app.clone(), view));
                }
            }
        }
    }
    let (app, view) = active.context("no active accessible window")?;
    let focused = || -> Result<Object> {
        // Collection.GetMatches accepts state and role bitsets, attributes
        // and interfaces. MATCH_ALL (1) imposes only the focused state.
        // A limit of two detects ambiguity without reading a document tree.
        let rule = (
            vec![1i32 << FOCUSED, 0],
            1i32,
            HashMap::<String, String>::new(),
            1i32,
            vec![0i32; 4],
            1i32,
            Vec::<String>::new(),
            1i32,
            false,
        );
        let (mut matches,): (Vec<Object>,) = view.method_call(
            "org.a11y.atspi.Collection",
            "GetMatches",
            (rule, 1u32, 2i32, true),
        )?;
        ensure!(
            matches.len() == 1 && matches[0].0 == app,
            "no unique focused control"
        );
        Ok(matches.remove(0))
    };
    let target = focused()?;
    let field = backend.element(&app, &target.1)?;
    let selection = || -> Result<(i32, i32)> {
        let state = states(&field)?;
        let (role,): (u32,) = field.method_call(ACCESSIBLE, "GetRole", ())?;
        ensure!(
            role != 40
                && has(&state, FOCUSED)
                && has(&state, SHOWING)
                && !has(&state, DEFUNCT)
                && !has(&state, STALE),
            "invalid text control"
        );
        let (count,): (i32,) = field.method_call(TEXT, "GetNSelections", ())?;
        ensure!(count == 1, "select one text range");
        Ok(field.method_call(TEXT, "GetSelection", (0i32,))?)
    };
    let (start, end) = selection()?;
    ensure!(
        start >= 0 && end > start && end - start <= 16384,
        "invalid selection size"
    );
    let (text,): (String,) = field.method_call(TEXT, "GetText", (start, end))?;
    ensure!(
        text.len() <= 16384
            && text.chars().count() == (end - start) as usize
            && !text.trim().is_empty()
            && selection()? == (start, end)
            && focused()? == target
            && has(&states(&view)?, ACTIVE)
            && foreground_pid()? == pid,
        "selection changed or invalid"
    );
    Ok(text)
}

fn bounds(e: &Element<'_>) -> Option<Value> {
    // ATSPI_COORD_TYPE_SCREEN is zero. Some toolkits return i32::MIN
    // for virtual/off-screen elements even when the method succeeds.
    let ((x, y, width, height),): ((i32, i32, i32, i32),) =
        e.method_call(COMPONENT, "GetExtents", (0u32,)).ok()?;
    (x != i32::MIN && y != i32::MIN && width > 0 && height > 0)
        .then(|| json!({ "x":x, "y":y, "width":width, "height":height }))
}

fn invoke(e: &Element<'_>, names: &[&str], job: &Job) -> Result<()> {
    let count: i32 = e
        .get(ACTION, "NActions")
        .context("control exposes no actions")?;
    // GetName is machine-readable. GetActions can return localized labels,
    // and an arbitrary first action can have a completely different meaning.
    for i in 0..count.min(32) {
        job.check()?;
        let (name,): (String,) = e.method_call(ACTION, "GetName", (i,))?;
        if names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
            job.check()?;
            let (ok,): (bool,) = e.method_call(ACTION, "DoAction", (i,))?;
            ensure!(ok, "semantic action rejected");
            return Ok(());
        }
    }
    bail!("control does not expose the requested action")
}

fn set_number(e: &Element<'_>, value: f64, job: &Job) -> Result<()> {
    ensure!(value.is_finite(), "invalid numeric value");
    job.check()?;
    e.set(VALUE, "CurrentValue", value)?;
    Ok(())
}

struct Info {
    name: String,
    state: Vec<u32>,
    role: u32,
    interfaces: Vec<String>,
    count: i32,
    children: Vec<(i32, String)>,
}
impl Info {
    fn read(e: &Element<'_>) -> Result<Self> {
        let (role,) = e.method_call(ACCESSIBLE, "GetRole", ())?;
        let (interfaces,) = e.method_call(ACCESSIBLE, "GetInterfaces", ())?;
        Ok(Self {
            name: if role == 40 {
                String::new()
            } else {
                e.get(ACCESSIBLE, "Name")?
            },
            state: states(e)?,
            role,
            interfaces,
            count: e.get(ACCESSIBLE, "ChildCount").unwrap_or(-1),
            children: Vec::new(),
        })
    }
    fn supports(&self, interface: &str) -> bool {
        self.interfaces.iter().any(|name| name == interface)
    }
    fn enabled(&self) -> bool {
        // GTK 4 advertises SENSITIVE without ENABLED on actionable
        // entries and buttons. Both state sets describe live controls.
        has(&self.state, ENABLED) || has(&self.state, SENSITIVE)
    }
    fn checkable(&self) -> bool {
        matches!(self.role, 7 | 8 | 44 | 45 | 62 | 130) || has(&self.state, CHECKABLE)
    }
    fn role_name(&self) -> &'static str {
        // GTK 3 can report a single-line entry as ROLE_TEXT. Retain the
        // native ID for identity checks and normalize only its public role.
        if self.role == 61 && has(&self.state, EDITABLE) && self.supports(EDIT) {
            "textfield"
        } else {
            role(self.role)
        }
    }
    fn describe(&self, e: &Element<'_>, detail: bool) -> Value {
        let mut node = json!({"role":self.role_name(), "enabled":self.enabled(),
            "focusable":has(&self.state, FOCUSABLE), "focused":has(&self.state, FOCUSED),
            "offscreen":!has(&self.state,SHOWING)});
        if self.role == 40 {
            node["password"] = json!(true);
        } else {
            node["name"] = json!(short(&self.name));
            // AT-SPI offsets count characters, while the output cap counts
            // bytes. Ask for one extra character to detect a clipped value.
            let end = if detail { READ_LIMIT } else { SUMMARY_LIMIT } as i32 + 1;
            if (detail || has(&self.state, EDITABLE))
                && self.supports(TEXT)
                && let Ok((text,)) =
                    e.method_call::<(String,), _, _, _>(TEXT, "GetText", (0i32, end))
            {
                text_value(&mut node, &text, detail);
            } else if self.supports(VALUE)
                && let Ok(value) = e.get::<f64>(VALUE, "CurrentValue")
            {
                node["value"] = json!(value);
            }
        }
        if self.supports(COMPONENT)
            && let Some(rect) = bounds(e)
        {
            node["bounds"] = rect;
        }
        if self.checkable() && !has(&self.state, INDETERMINATE) {
            node["checked"] = json!(has(&self.state, CHECKED));
        }
        if has(&self.state, EXPANDABLE) {
            node["expanded"] = json!(has(&self.state, EXPANDED));
        }
        if has(&self.state, SELECTABLE) {
            node["selected"] = json!(has(&self.state, SELECTED));
        }
        node
    }
}

// Common role names keep both desktop backends useful to the same agent.
// AT-SPI numeric values are protocol constants, independent of locale.
fn role(kind: u32) -> &'static str {
    match kind {
        2 => "alert",
        6 | 18 => "canvas",
        7 | 8 => "checkbox",
        11 => "combobox",
        16 => "dialog",
        23 | 28 | 69 => "window",
        27 => "image",
        29 => "label",
        31 | 98 => "list",
        32 => "listitem",
        33 | 41 => "menu",
        34 => "menubar",
        35 => "menuitem",
        37 => "tabitem",
        38 => "tab",
        39 | 46 | 49 | 68 => "pane",
        40 | 79 => "textfield",
        42 => "progressbar",
        43 | 62 | 129 => "button",
        44 | 45 => "radiobutton",
        48 => "scrollbar",
        50 => "separator",
        51 => "slider",
        52 => "spinner",
        54 => "statusbar",
        55 | 66 => "table",
        56 => "cell",
        60 => "terminal",
        61 | 73 | 116 => "text",
        63 => "toolbar",
        65 => "tree",
        82 | 92..=96 => "document",
        83 => "heading",
        88 => "link",
        90 => "row",
        91 => "treeitem",
        99 => "group",
        130 => "switch",
        _ => "other",
    }
}
