//! Resolve each saved reference against fresh AX objects. Paths never
//! authorize coordinate fallback. Window numbers are scoped to a specific
//! launch of the owning application and labels only enter the index hashed.
use super::*;
use crate::desktop::macos::{Output, from_quartz, outputs};
use anyhow::bail;
use sha2::{Digest, Sha256};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    ptr::NonNull,
};

unsafe extern "C" {
    fn ch_ax_trusted() -> bool;
    fn ch_ax_release(handle: *mut c_void);
    fn ch_ax_windows(pid: i32, count: *mut usize) -> *mut c_void;
    fn ch_ax_window(list: *mut c_void, index: usize, root: *mut *mut c_void) -> *mut c_char;
    fn ch_ax_info(element: *mut c_void, detail: bool) -> *mut c_char;
    fn ch_ax_blocked(element: *mut c_void) -> bool;
    fn ch_ax_children(
        element: *mut c_void,
        start: usize,
        max: usize,
        count: *mut usize,
        more: *mut bool,
    ) -> *mut c_void;
    fn ch_ax_child(list: *mut c_void, index: usize) -> *mut c_void;
    fn ch_ax_equal(a: *mut c_void, b: *mut c_void) -> bool;
    fn ch_ax_action(
        element: *mut c_void,
        verb: *const c_char,
        value: *const c_char,
        amount: i32,
    ) -> i32;
    fn ch_ax_selected(pid: i32) -> *mut c_char;
}

struct Handle(NonNull<c_void>);
impl Handle {
    fn take(ptr: *mut c_void) -> Result<Self> {
        Ok(Self(
            NonNull::new(ptr).context("AX object unavailable. Take a new snapshot")?,
        ))
    }
    fn raw(&self) -> *mut c_void {
        self.0.as_ptr()
    }
    fn info(&self, detail: bool) -> Result<Info> {
        // SAFETY: the retained AX element stays live throughout this call.
        decode(unsafe { ch_ax_info(self.raw(), detail) })
    }
    fn children(&self, start: usize, limit: usize) -> Result<(Vec<Self>, bool)> {
        let mut count = 0;
        let mut more = false;
        // SAFETY: the bridge returns a retained array of at most limit items.
        let raw = unsafe { ch_ax_children(self.raw(), start, limit, &mut count, &mut more) };
        let Some(list) = NonNull::new(raw).map(Handle) else {
            return Ok((vec![], more));
        };
        ensure!(count <= limit, "invalid AX child count");
        let items = (0..count)
            .map(|i| {
                // SAFETY: each returned element is independently retained.
                Self::take(unsafe { ch_ax_child(list.raw(), i) })
            })
            .collect::<Result<_>>()?;
        Ok((items, more))
    }
    fn perform(&self, job: &Job, verb: &str, value: &str, amount: i32) -> Result<()> {
        let key = CString::new(verb)?;
        let value = CString::new(value)?;
        job.check()?;
        // SAFETY: strings and element live through this synchronous call.
        let status = unsafe { ch_ax_action(self.raw(), key.as_ptr(), value.as_ptr(), amount) };
        match status {
            0 => Ok(()),
            -25204 => bail!("AX {verb} timed out. Inspect the control before retrying"),
            -25205 | -25206 => bail!("control does not support AX {verb}"),
            -25202 => bail!("AX control was removed. Take a new snapshot"),
            _ => bail!("AX {verb} failed (code {status}). Inspect the control"),
        }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: every Handle has one matching retain in the bridge.
        unsafe { ch_ax_release(self.raw()) }
    }
}

fn decode<T: serde::de::DeserializeOwned>(raw: *mut c_char) -> Result<T> {
    ensure!(!raw.is_null(), "AX data unavailable. Refresh the window");
    // SAFETY: the bridge returns one NUL-terminated malloc allocation.
    // Parse into an owned value and release the bytes even on invalid data.
    let result = serde_json::from_slice(unsafe { CStr::from_ptr(raw) }.to_bytes());
    unsafe { libc::free(raw.cast()) };
    Ok(result?)
}

/// Read a selection only while the originally focused application remains
/// in front. Secure text fields never expose selection content.
pub fn selected_text(pid: i32) -> Result<String> {
    ensure!(pid > 0, "no source application for selected text");
    authorize()?;
    // SAFETY: the PID is a value, not an application pointer.
    let [text]: [String; 1] = decode(unsafe { ch_ax_selected(pid) })
        .context("no readable selection in the active app")?;
    Ok(text)
}
fn authorize() -> Result<()> {
    // SAFETY: requests system authorization without changing any settings.
    ensure!(
        unsafe { ch_ax_trusted() },
        "allow CyberHand or its terminal under System Settings > Privacy & Security > Accessibility, then reopen it"
    );
    Ok(())
}

#[derive(Serialize, Deserialize, PartialEq)]
pub(super) struct Owner {
    pid: i32,
    start: i64,
    number: u32,
}
#[derive(Serialize, Deserialize)]
pub(super) struct Key {
    path: Vec<u16>,
    identity: [u8; 32],
}
#[derive(Deserialize)]
struct Root {
    #[serde(flatten)]
    owner: Owner,
    app: String,
    title: String,
    active: bool,
    rect: [f64; 4],
}
#[derive(Deserialize)]
struct Info {
    role: String,
    identifier: String,
    name: Option<String>,
    password: bool,
    enabled: bool,
    focusable: bool,
    focused: bool,
    writable: bool,
    rect: Option<[f64; 4]>,
    #[serde(default)]
    value: Value,
    #[serde(rename = "AXSelected")]
    selected: Option<bool>,
    #[serde(rename = "AXExpanded")]
    expanded: Option<bool>,
}

impl Info {
    fn role(&self) -> String {
        match self.role.as_str() {
            "AXTextField" | "AXTextArea" | "AXSearchField" => "textfield".into(),
            "AXStaticText" => "text".into(),
            "AXPopUpButton" => "combobox".into(),
            "AXSwitch" => "checkbox".into(),
            "AXTabGroup" => "tab".into(),
            "AXScrollArea" | "AXGroup" | "AXSplitGroup" => "pane".into(),
            "AXOutline" => "tree".into(),
            "AXWebArea" => "document".into(),
            "AXProgressIndicator" => "progressbar".into(),
            other => other.trim_start_matches("AX").to_ascii_lowercase(),
        }
    }
    fn identity(&self, parent: [u8; 32]) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(parent);
        for field in [
            &self.role[..],
            &self.identifier,
            self.name.as_deref().unwrap_or_default(),
        ] {
            hash.update((field.len() as u64).to_le_bytes());
            hash.update(field);
        }
        hash.update([self.password as u8]);
        hash.finalize().into()
    }
    fn checked(&self) -> Option<bool> {
        if !matches!(&*self.role, "AXCheckBox" | "AXRadioButton" | "AXSwitch") {
            return None;
        }
        self.value.as_bool().or_else(|| match self.value.as_i64() {
            Some(0) => Some(false),
            Some(1) => Some(true),
            _ => None,
        })
    }
    fn describe(&self, map: &[Output], detail: bool) -> Value {
        let bounds = self.rect.and_then(|r| bounds(map, r));
        let mut node = json!({"role":self.role(),"enabled":self.enabled,"focusable":self.focusable,
            "focused":self.focused,"offscreen":bounds.is_none()});
        if self.password {
            node["password"] = json!(true);
        } else {
            node["name"] = json!(short(self.name.as_deref().unwrap_or_default()));
            if let Some(s) = self.value.as_str() {
                text_value(&mut node, s, detail);
            } else if !self.value.is_null() {
                node["value"] = self.value.clone();
            }
        }
        if let Some(v) = bounds {
            node["bounds"] = v;
        }
        for (field, val) in [
            ("checked", self.checked()),
            ("selected", self.selected),
            ("expanded", self.expanded),
        ] {
            if let Some(v) = val {
                node[field] = json!(v);
            }
        }
        node
    }
}

fn bounds(map: &[Output], [x, y, w, h]: [f64; 4]) -> Option<Value> {
    let o = from_quartz(map, [x + w * 0.5, y + h * 0.5])
        .or_else(|_| from_quartz(map, [x, y]))
        .ok()?;
    let [left, top] = o.physical([x, y]);
    let [sx, sy] = o.scale();
    Some(json!({"x":left,"y":top,"width":(w*sx).round() as i32,"height":(h*sy).round() as i32}))
}

pub(super) struct Backend;
struct Bound {
    owner: Owner,
    root: Handle,
}
impl Backend {
    pub(super) fn open() -> Result<Self> {
        authorize()?;
        Ok(Self)
    }

    fn roots(&self, job: &Job, pid: i32, map: &[Output]) -> Result<Vec<(Window, Bound)>> {
        job.check()?;
        let mut count = 0;
        // SAFETY: retained list with owned window objects, released by Handle.
        let list = Handle::take(unsafe { ch_ax_windows(pid, &mut count) })?;
        let mut rows = Vec::new();
        for index in 0..count {
            job.check()?;
            let mut root = std::ptr::null_mut();
            // SAFETY: index is bounded by the returned immutable list length.
            let raw = unsafe { ch_ax_window(list.raw(), index, &mut root) };
            let root = Handle::take(root)?;
            let r: Root = decode(raw)?;
            let window = Window {
                id: format!("{}:{}", r.owner.pid, r.owner.number),
                title: short(&r.title).to_string(),
                app: r.app,
                active: r.active,
                bounds: bounds(map, r.rect),
            };
            rows.push((
                window,
                Bound {
                    owner: r.owner,
                    root,
                },
            ));
        }
        Ok(rows)
    }

    pub(super) fn windows(&self, job: &Job) -> Result<Vec<(Window, Owner)>> {
        Ok(self
            .roots(job, 0, &outputs()?)?
            .into_iter()
            .map(|(w, b)| (w, b.owner))
            .collect())
    }

    pub(super) fn snapshot(
        &self,
        target: &Target,
        query: Option<Query>,
        job: &Job,
    ) -> Result<Snapshot> {
        let map = outputs()?;
        let (window, bound) = target.select(self.roots(job, 0, &map)?)?;
        let mut shot = Snapshot::new(window, bound.owner, query);
        let mut pending = vec![(bound.root, Vec::new(), [0u8; 32])];
        while let Some((element, path, parent)) = pending.pop() {
            job.check()?;
            if shot.visited >= MAX_CONTROLS {
                shot.truncated = true;
                break;
            }
            let info = match element.info(false) {
                Ok(info) => info,
                Err(e) if path.is_empty() => return Err(e),
                Err(_) => {
                    shot.truncated = true;
                    continue;
                }
            };
            let identity = info.identity(parent);
            if shot.accepts(&info.role(), info.name.as_deref(), info.focused) {
                shot.push(
                    info.describe(&map, false),
                    Some(Key {
                        path: path.clone(),
                        identity,
                    }),
                    path.len(),
                );
            }
            if info.password {
                continue;
            }
            if path.len() >= MAX_DEPTH {
                shot.truncated = true;
                continue;
            }
            // Charge queued nodes too. A broad AX tree must never create
            // a full new MAX_CONTROLS batch at every depth.
            let budget = MAX_CONTROLS.saturating_sub(shot.visited + pending.len());
            let (children, more) = element.children(0, budget)?;
            shot.truncated |= more;
            for (index, child) in children.into_iter().enumerate().rev() {
                let mut next = path.clone();
                next.push(index as u16);
                pending.push((child, next, identity));
            }
        }
        Ok(shot)
    }

    fn resolve(
        &self,
        target: &Target,
        owner: &Owner,
        key: &Key,
        job: &Job,
    ) -> Result<(Window, Handle, Info)> {
        ensure!(
            key.path.len() <= MAX_DEPTH && owner.pid > 0,
            "invalid AX reference"
        );
        let (window, bound) = self
            .roots(job, owner.pid, &outputs()?)?
            .into_iter()
            .find(|(w, b)| b.owner == *owner && target.matches(w))
            .context("window changed. Take a new snapshot")?;
        // SAFETY: a sheet blocks its parent even if the old field remains
        // exposed by the provider. Do not redirect the action to that sheet.
        ensure!(
            !unsafe { ch_ax_blocked(bound.root.raw()) },
            "window has a modal sheet. Inspect the sheet first"
        );
        let mut element = bound.root;
        let mut identity = [0u8; 32];
        for &index in &key.path {
            job.check()?;
            let parent = element.info(false)?;
            ensure!(!parent.password, "inaccessible secure control");
            identity = parent.identity(identity);
            element = element
                .children(index as usize, 1)?
                .0
                .pop()
                .context("control detached. Take a new snapshot")?;
        }
        job.check()?;
        let info = element.info(true)?;
        ensure!(
            key.identity == info.identity(identity),
            "control changed. Take a new snapshot"
        );
        Ok((window, element, info))
    }

    pub(super) fn read(
        &self,
        target: &Target,
        owner: &Owner,
        key: &Key,
        job: &Job,
    ) -> Result<Value> {
        let (_, _, info) = self.resolve(target, owner, key, job)?;
        Ok(info.describe(&outputs()?, true))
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
        let (mut window, mut element, mut info) = self.resolve(target, owner, key, job)?;
        ensure!(info.enabled, "control disabled");
        if let Some(preview) = preview {
            let map = outputs()?;
            let at = info
                .rect
                .and_then(|r| bounds(&map, r))
                .and_then(|b| cursor_point(&b, &info.role(), None));
            preview.show(at)?;
            let fresh = self.resolve(target, owner, key, job)?;
            // SAFETY: both references are retained during the identity check.
            ensure!(
                unsafe { ch_ax_equal(element.raw(), fresh.1.raw()) },
                "control replaced while showing the pointer. Inspect again"
            );
            (window, element, info) = fresh;
            ensure!(info.enabled, "control disabled");
        }
        let perform = |verb: &str| element.perform(job, verb, "", 0);
        match action {
            Action::Read { .. } | Action::Find(_) => unreachable!("read-only action"),
            Action::Focus { .. } => {
                ensure!(
                    window.active && info.focusable,
                    "focus requires a focusable control in the foreground window"
                );
                if !info.focused {
                    perform("focus")?;
                }
                job.confirm(|| Ok(element.info(false)?.focused))
            }
            Action::Click { .. } => perform("press"),
            Action::Toggle { .. } | Action::Check { .. } | Action::Uncheck { .. } => {
                let before = info
                    .checked()
                    .context("control has no definite checked state")?;
                let expected = match action {
                    Action::Toggle { .. } => !before,
                    Action::Check { .. } => true,
                    _ => false,
                };
                if before != expected {
                    perform("press")?;
                }
                job.confirm(|| Ok(element.info(false)?.checked() == Some(expected)))
            }
            Action::SetValue { text, .. } => {
                ensure!(
                    info.writable && info.role() == "textfield",
                    "control is not an editable text field"
                );
                element.perform(job, "set-value", text, 0)?;
                if info.password {
                    return Ok(());
                }
                job.confirm(|| Ok(element.info(true)?.value.as_str() == Some(text.as_str())))
            }
            Action::Select { .. } => {
                if info.selected != Some(true) {
                    perform("select")?;
                }
                job.confirm(|| Ok(element.info(false)?.selected == Some(true)))
            }
            Action::Expand { .. } | Action::Collapse { .. } => {
                let expand = matches!(action, Action::Expand { .. });
                if info.expanded != Some(expand) {
                    perform(if expand { "expand" } else { "collapse" })?;
                }
                job.confirm(|| Ok(element.info(false)?.expanded == Some(expand)))
            }
            Action::ScrollTo { .. } => perform("scroll-to"),
            Action::Scroll {
                direction, amount, ..
            } => element.perform(job, "scroll", direction, i32::from(*amount)),
        }
    }
}

/// Read selected local file URLs without simulating Copy or touching the
/// user's clipboard. A missing native selection is reported to the caller.
pub fn selected_files(pid: i32) -> Result<Vec<PathBuf>> {
    unsafe extern "C" {
        fn ch_ax_selected_files(pid: i32) -> *mut c_char;
    }
    ensure!(pid > 0, "no source application for selected files");
    authorize()?;
    // SAFETY: the returned array is serialized in a single owned buffer.
    let files: Vec<PathBuf> =
        decode(unsafe { ch_ax_selected_files(pid) }).context("no local files selected")?;
    ensure!(
        !files.is_empty() && files.len() <= 64 && files.iter().all(|p| p.is_absolute()),
        "invalid selected file list"
    );
    Ok(files)
}
