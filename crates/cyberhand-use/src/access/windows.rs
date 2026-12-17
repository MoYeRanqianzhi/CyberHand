//! UI Automation runs on COM MTA workers. A cache request batches native
//! properties for observation. Mutations always reacquire a live element.
use super::{
    Action, Job, MAX_CONTROLS, MAX_DEPTH, Preview, Snapshot, Target, Window, cursor_point, short,
};
use crate::desktop::windows::{PhysicalPixels, cloak_state};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use windows::{
    Win32::{
        Foundation::{HWND, RECT},
        System::{
            Com::*,
            Variant::{InitVariantFromInt32Array, VT_BOOL, VT_BSTR, VT_I4, VariantToInt32Array},
        },
        UI::Accessibility::*,
    },
    core::BSTR,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, FILETIME},
    System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    },
    UI::WindowsAndMessaging::*,
};

#[derive(Serialize, Deserialize, PartialEq)]
pub(super) struct Owner {
    hwnd: isize,
    pid: u32,
    born: u64,
}

#[derive(Serialize, Deserialize, PartialEq)]
pub(super) struct Key {
    runtime: Vec<i32>,
    hwnd: isize,
    kind: i32,
    pid: i32,
    identity: u64,
}

// HWNDs and PIDs can both be recycled. The process creation timestamp
// distinguishes a new application instance even when both numbers match.
fn owner(hwnd: isize) -> Result<Owner> {
    let mut pid = 0;
    let mut created = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: each query uses local writable storage and a query-only
    // process handle. Every non-null handle is closed before returning.
    unsafe {
        GetWindowThreadProcessId(hwnd as _, &mut pid);
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        ensure!(!handle.is_null(), "cannot identify target window process");
        let ok = GetProcessTimes(handle, &mut created, &mut exit, &mut kernel, &mut user);
        CloseHandle(handle);
        ensure!(ok != 0, "cannot verify target window process");
    }
    Ok(Owner {
        hwnd,
        pid,
        born: (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime),
    })
}

fn window(hwnd: isize) -> Option<Window> {
    let hwnd = hwnd as windows_sys::Win32::Foundation::HWND;
    let mut title = [0u16; 1024];
    let mut path = [0u16; 1024];
    let mut pid = 0;
    // SAFETY: the Win32 queries validate the handle. Fixed-size buffers
    // bound text retrieved from arbitrary desktop applications.
    unsafe {
        if IsWindowVisible(hwnd) == 0 || GetAncestor(hwnd, GA_ROOT) != hwnd {
            return None;
        }
        let n = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32);
        // A window on another virtual desktop or a parked overlay may
        // retain WS_VISIBLE. Neither is a target on the current desktop.
        if n == 0 || cloak_state(hwnd).is_some_and(|mask| mask != 0) {
            return None;
        }
        GetWindowThreadProcessId(hwnd, &mut pid);
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        let mut app = String::new();
        if !process.is_null() {
            let mut len = path.len() as u32;
            let ok = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len);
            CloseHandle(process);
            if ok != 0 {
                let name = String::from_utf16_lossy(&path[..len as usize]);
                app = name.rsplit('\\').next().unwrap_or_default().into();
            }
        }
        Some(Window {
            id: format!("w-{}", hwnd as isize),
            title: String::from_utf16_lossy(&title[..n as usize]),
            app,
            active: GetForegroundWindow() == hwnd,
        })
    }
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: one successful CoInitializeEx call on this worker. All
        // COM objects are dropped first, in field declaration order.
        unsafe { CoUninitialize() }
    }
}

pub(super) struct Backend {
    automation: IUIAutomation2,
    tree: IUIAutomationCacheRequest,
    single: IUIAutomationCacheRequest,
    _apartment: Apartment,
}

impl Backend {
    pub(super) fn open() -> Result<Self> {
        // SAFETY: COM is initialized only on the worker. Its apartment
        // guard also balances initialization on all intermediate failures.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let apartment = Apartment;
            let automation: IUIAutomation2 =
                CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
            automation.SetAutoSetFocus(false)?;
            automation.SetConnectionTimeout(2000)?;
            automation.SetTransactionTimeout(3000)?;
            let single = automation.CreateCacheRequest()?;
            for property in [
                UIA_RuntimeIdPropertyId,
                UIA_NativeWindowHandlePropertyId,
                UIA_ProcessIdPropertyId,
                UIA_ControlTypePropertyId,
                UIA_AutomationIdPropertyId,
                UIA_NamePropertyId,
                UIA_IsEnabledPropertyId,
                UIA_BoundingRectanglePropertyId,
                UIA_IsOffscreenPropertyId,
                UIA_IsPasswordPropertyId,
            ] {
                single.AddProperty(property)?;
            }
            let tree = single.Clone()?;
            tree.SetTreeScope(TreeScope_Subtree)?;
            tree.SetTreeFilter(&automation.ControlViewCondition()?)?;
            tree.SetAutomationElementMode(AutomationElementMode_None)?;
            for property in [
                UIA_ToggleToggleStatePropertyId,
                UIA_ExpandCollapseExpandCollapseStatePropertyId,
                UIA_SelectionItemIsSelectedPropertyId,
                UIA_ValueValuePropertyId,
            ] {
                tree.AddProperty(property)?;
            }
            Ok(Self {
                automation,
                tree,
                single,
                _apartment: apartment,
            })
        }
    }

    pub(super) fn windows(&self, job: &Job) -> Result<Vec<(Window, isize)>> {
        unsafe extern "system" fn collect(
            hwnd: windows_sys::Win32::Foundation::HWND,
            data: isize,
        ) -> i32 {
            // SAFETY: EnumWindows is synchronous. Its callback is the
            // only borrower of this vector until enumeration returns.
            unsafe {
                (&mut *(data as *mut Vec<isize>)).push(hwnd as isize);
            }
            1
        }
        let mut handles = Vec::<isize>::new();
        // SAFETY: the vector's address stays valid through all callbacks.
        ensure!(
            unsafe { EnumWindows(Some(collect), (&mut handles as *mut Vec<isize>) as isize) } != 0,
            "cannot enumerate windows"
        );
        let mut windows = Vec::new();
        for hwnd in handles {
            job.check()?;
            if let Some(w) = window(hwnd) {
                windows.push((w, hwnd));
            }
        }
        Ok(windows)
    }

    pub(super) fn snapshot(&self, target: &Target, job: &Job) -> Result<Snapshot> {
        let _physical = PhysicalPixels::enter()?;
        let (w, hwnd) = if let Some(id) = &target.window {
            let hwnd: isize = id
                .strip_prefix("w-")
                .context("invalid window ID")?
                .parse()?;
            let w = window(hwnd).context("target window disappeared")?;
            ensure!(target.matches(&w), "window ID mismatch");
            (w, hwnd)
        } else {
            target.select(self.windows(job)?)?
        };
        let mut snapshot = Snapshot::new(w, owner(hwnd)?);
        // SAFETY: the request and every element live in this worker's MTA.
        // Only the selected top-level window is queried, never the desktop
        // root's entire descendant tree.
        let root = unsafe {
            self.automation
                .ElementFromHandleBuildCache(HWND(hwnd as _), &self.tree)?
        };
        collect_nodes(&mut snapshot, &root, 0, job)?;
        ensure!(
            owner(hwnd)? == snapshot.index.owner,
            "window changed during snapshot"
        );
        Ok(snapshot)
    }

    fn resolve(&self, owner: &Owner, key: &Key) -> Result<IUIAutomationElement> {
        // SAFETY: only handles belonging to this window may take the fast
        // path. Virtual elements are found by the full runtime ID inside
        // the same window. No title, screen point or sibling-index lookup.
        unsafe {
            let root = HWND(owner.hwnd as _);
            let element = if key.hwnd != 0 {
                ensure!(
                    GetAncestor(key.hwnd as _, GA_ROOT) == root.0,
                    "control left the target window"
                );
                self.automation
                    .ElementFromHandleBuildCache(HWND(key.hwnd as _), &self.single)?
            } else {
                ensure!((1..=128).contains(&key.runtime.len()), "invalid runtime ID");
                let id = InitVariantFromInt32Array(&key.runtime)?;
                let condition = self
                    .automation
                    .CreatePropertyCondition(UIA_RuntimeIdPropertyId, &id)?;
                self.automation
                    .ElementFromHandle(root)?
                    .FindFirstBuildCache(TreeScope_Subtree, &condition, &self.single)?
            };
            ensure!(
                identity(&element)? == *key,
                "control identity changed. Take a new snapshot"
            );
            ensure!(element.CachedIsEnabled()?.as_bool(), "control disabled");
            Ok(element)
        }
    }

    pub(super) fn act(
        &self,
        target: &Target,
        expected: &Owner,
        key: &Key,
        action: &Action,
        preview: Option<Preview>,
        job: &Job,
    ) -> Result<()> {
        let _physical = PhysicalPixels::enter()?;
        let hwnd = expected.hwnd;
        ensure!(
            owner(hwnd)? == *expected && window(hwnd).is_some_and(|w| target.matches(&w)),
            "window changed or does not match the snapshot"
        );
        let element = self
            .resolve(expected, key)
            .context("control unavailable. Take a new snapshot")?;
        if let Some(preview) = preview {
            // UIA rectangles are already physical pixels. An invisible
            // element can still support ScrollIntoView without a badge.
            let at = unsafe {
                if element.CachedIsOffscreen()?.as_bool() {
                    None
                } else {
                    element
                        .CachedBoundingRectangle()
                        .ok()
                        .and_then(|rect| cursor_point(&bounds(rect), role(key.kind), Some(hwnd)))
                }
            };
            preview.show(at)?;
        }
        deliver(&element, action, job)
    }
}

// Runtime IDs are integer arrays. Never retain a native pointer, control
// name, automation ID or text value in a cross-process reference.
fn identity(e: &IUIAutomationElement) -> Result<Key> {
    // SAFETY: all properties were included in both cache requests. The
    // system copies at most the capacity of our local runtime-ID array.
    unsafe {
        let value = e.GetCachedPropertyValue(UIA_RuntimeIdPropertyId)?;
        let mut runtime = [0i32; 128];
        let mut count = 0;
        VariantToInt32Array(&value, &mut runtime, &mut count)?;
        ensure!((1..=128).contains(&count), "missing runtime ID");
        let mut hash = Sha256::new();
        hash.update(e.CachedAutomationId()?.to_string().as_bytes());
        hash.update([0, 0]);
        if !e.CachedIsPassword()?.as_bool() {
            hash.update(e.CachedName()?.to_string().as_bytes());
        }
        Ok(Key {
            runtime: runtime[..count as usize].to_vec(),
            hwnd: e.CachedNativeWindowHandle()?.0 as isize,
            pid: e.CachedProcessId()?,
            kind: e.CachedControlType()?.0,
            identity: u64::from_le_bytes(hash.finalize()[..8].try_into().unwrap()),
        })
    }
}

fn bounds(rect: RECT) -> Value {
    json!({"x":rect.left,"y":rect.top,"width":rect.right.saturating_sub(rect.left),"height":rect.bottom.saturating_sub(rect.top)})
}

// Control type IDs are the contiguous UIA range beginning at Button.
fn role(kind: i32) -> &'static str {
    const ROLES: &[&str] = &[
        "button",
        "calendar",
        "checkbox",
        "combobox",
        "textfield",
        "link",
        "image",
        "listitem",
        "list",
        "menu",
        "menubar",
        "menuitem",
        "progressbar",
        "radiobutton",
        "scrollbar",
        "slider",
        "spinner",
        "statusbar",
        "tab",
        "tabitem",
        "text",
        "toolbar",
        "tooltip",
        "tree",
        "treeitem",
        "custom",
        "group",
        "thumb",
        "datagrid",
        "dataitem",
        "document",
        "splitbutton",
        "window",
        "pane",
        "header",
        "headeritem",
        "table",
        "titlebar",
        "separator",
        "semanticzoom",
        "appbar",
    ];
    ROLES
        .get(kind.wrapping_sub(UIA_ButtonControlTypeId.0) as usize)
        .copied()
        .unwrap_or("unknown")
}

fn collect_nodes(
    snapshot: &mut Snapshot,
    element: &IUIAutomationElement,
    depth: usize,
    job: &Job,
) -> Result<()> {
    job.check()?;
    if depth > MAX_DEPTH || snapshot.nodes.len() >= MAX_CONTROLS {
        snapshot.truncated = true;
        return Ok(());
    }
    // SAFETY: these are cache-only getters. A provider that cannot supply
    // an identity can be observed, but never receives an actionable ref.
    unsafe {
        let kind = element.CachedControlType()?.0;
        let password = element.CachedIsPassword().ok().is_none_or(|v| v.as_bool());
        let mut node = json!({"role": role(kind),
            "enabled":element.CachedIsEnabled()?.as_bool(),
            "offscreen":element.CachedIsOffscreen()?.as_bool()});
        if let Ok(rect) = element.CachedBoundingRectangle() {
            node["bounds"] = bounds(rect);
        }
        if !password {
            if let Ok(name) = element.CachedName() {
                node["name"] = json!(short(&name.to_string()));
            }
            if let Ok(v) = element.GetCachedPropertyValueEx(UIA_ValueValuePropertyId, true)
                && v.vt() == VT_BSTR
                && let Ok(s) = BSTR::try_from(&v)
            {
                node["value"] = json!(short(&s.to_string()));
            }
        } else {
            node["password"] = json!(true);
        }
        for (property, field) in [
            (UIA_ToggleToggleStatePropertyId, "checked"),
            (UIA_ExpandCollapseExpandCollapseStatePropertyId, "expanded"),
            (UIA_SelectionItemIsSelectedPropertyId, "selected"),
        ] {
            if let Ok(v) = element.GetCachedPropertyValueEx(property, true) {
                if v.vt() == VT_I4
                    && let Ok(n) = i32::try_from(&v)
                    && (0..=1).contains(&n)
                {
                    node[field] = json!(n == 1);
                } else if v.vt() == VT_BOOL
                    && let Ok(flag) = bool::try_from(&v)
                {
                    node[field] = json!(flag);
                }
            }
        }
        snapshot.push(node, identity(element).ok(), depth);
        if let Ok(children) = element.GetCachedChildren() {
            for i in 0..children.Length()? {
                if snapshot.nodes.len() >= MAX_CONTROLS || depth == MAX_DEPTH {
                    snapshot.truncated = true;
                    break;
                }
                collect_nodes(snapshot, &children.GetElement(i)?, depth + 1, job)?;
            }
        }
    }
    Ok(())
}

fn deliver(e: &IUIAutomationElement, action: &Action, job: &Job) -> Result<()> {
    job.check()?;
    // SAFETY: all interfaces are obtained from the verified live element
    // on the same apartment. A pattern failure has unknown delivery status.
    // Only absence of a pattern may select a different semantic operation.
    unsafe {
        match action {
            Action::Click { .. } => {
                if let Ok(invoke) =
                    e.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                {
                    job.check()?;
                    invoke.Invoke()?;
                } else if let Ok(toggle) =
                    e.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                {
                    job.check()?;
                    toggle.Toggle()?;
                } else {
                    let select: IUIAutomationSelectionItemPattern = e
                        .GetCurrentPatternAs(UIA_SelectionItemPatternId)
                        .context("control has no click action")?;
                    job.check()?;
                    select.Select()?;
                }
            }
            Action::SetValue { text, .. } => {
                if let Ok(value) =
                    e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                {
                    ensure!(!value.CurrentIsReadOnly()?.as_bool(), "read-only control");
                    job.check()?;
                    value.SetValue(&BSTR::from(text.as_str()))?;
                } else {
                    let range: IUIAutomationRangeValuePattern = e
                        .GetCurrentPatternAs(UIA_RangeValuePatternId)
                        .context("control has no editable value")?;
                    let value = text.parse::<f64>().context("expected a numeric value")?;
                    ensure!(
                        value.is_finite() && !range.CurrentIsReadOnly()?.as_bool(),
                        "invalid or read-only range"
                    );
                    job.check()?;
                    range.SetValue(value)?;
                }
            }
            Action::Check { .. } | Action::Uncheck { .. } | Action::Toggle { .. } => {
                let toggle: IUIAutomationTogglePattern = e
                    .GetCurrentPatternAs(UIA_TogglePatternId)
                    .context("control cannot be toggled")?;
                let wanted = match action {
                    Action::Check { .. } => Some(ToggleState_On),
                    Action::Uncheck { .. } => Some(ToggleState_Off),
                    _ => None,
                };
                if let Some(wanted) = wanted {
                    let current = toggle.CurrentToggleState()?;
                    if current == wanted {
                        return Ok(());
                    }
                    ensure!(
                        current != ToggleState_Indeterminate,
                        "ambiguous tri-state control"
                    );
                }
                job.check()?;
                toggle.Toggle()?;
                if let Some(wanted) = wanted {
                    job.confirm(|| Ok(toggle.CurrentToggleState()? == wanted))?;
                }
            }
            Action::Expand { .. } | Action::Collapse { .. } => {
                let expand: IUIAutomationExpandCollapsePattern = e
                    .GetCurrentPatternAs(UIA_ExpandCollapsePatternId)
                    .context("control cannot expand or collapse")?;
                let state = expand.CurrentExpandCollapseState()?;
                ensure!(state != ExpandCollapseState_LeafNode, "control is a leaf");
                job.check()?;
                if matches!(action, Action::Expand { .. }) {
                    if state != ExpandCollapseState_Expanded {
                        expand.Expand()?;
                    }
                } else if state != ExpandCollapseState_Collapsed {
                    expand.Collapse()?;
                }
            }
            Action::ScrollTo { .. } => {
                let item: IUIAutomationScrollItemPattern = e
                    .GetCurrentPatternAs(UIA_ScrollItemPatternId)
                    .context("control cannot be scrolled into view")?;
                job.check()?;
                item.ScrollIntoView()?;
            }
            Action::Scroll {
                direction, amount, ..
            } => {
                let scroll: IUIAutomationScrollPattern = e
                    .GetCurrentPatternAs(UIA_ScrollPatternId)
                    .context("control cannot scroll")?;
                let none = ScrollAmount_NoAmount;
                let (x, y) = match direction.as_str() {
                    "up" => (none, ScrollAmount_SmallDecrement),
                    "down" => (none, ScrollAmount_SmallIncrement),
                    "left" => (ScrollAmount_SmallDecrement, none),
                    "right" => (ScrollAmount_SmallIncrement, none),
                    _ => bail!("invalid scroll direction"),
                };
                for _ in 0..*amount {
                    job.check()?;
                    scroll.Scroll(x, y)?;
                }
            }
        }
    }
    Ok(())
}
