//! UI Automation runs on COM MTA workers. A cache request batches native
//! properties for observation. Mutations always reacquire a live element.
use super::{
    Action, Job, MAX_CONTROLS, MAX_DEPTH, Preview, Query, Snapshot, Target, Window, cursor_point,
    short, text_value,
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
    UI::{
        Input::KeyboardAndMouse::{GetAsyncKeyState, IsWindowEnabled},
        WindowsAndMessaging::*,
    },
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
fn owner(hwnd: isize, app: Option<&mut String>) -> Result<Owner> {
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
        if let Some(app) = app {
            let mut path = [0u16; 1024];
            let mut len = path.len() as u32;
            if QueryFullProcessImageNameW(handle, 0, path.as_mut_ptr(), &mut len) != 0 {
                let name = String::from_utf16_lossy(&path[..len as usize]);
                *app = name.rsplit('\\').next().unwrap_or_default().into();
            }
        }
        CloseHandle(handle);
        ensure!(ok != 0, "cannot verify target window process");
    }
    Ok(Owner {
        hwnd,
        pid,
        born: (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime),
    })
}

fn window(hwnd: isize) -> Option<(Window, Owner)> {
    let hwnd = hwnd as windows_sys::Win32::Foundation::HWND;
    let mut title = [0u16; 1024];
    // SAFETY: the Win32 queries validate the handle. Fixed-size buffers
    // bound text retrieved from arbitrary desktop applications.
    unsafe {
        if IsWindowVisible(hwnd) == 0 || GetAncestor(hwnd, GA_ROOT) != hwnd {
            return None;
        }
        let n = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32);
        // A window on another virtual desktop may retain WS_VISIBLE.
        // Visible ink and agent cursors also have titles, but their input
        // passes through to the underlying application, even across processes.
        if n == 0
            || crate::cursor::Window::is_overlay(hwnd)
            || cloak_state(hwnd).is_some_and(|mask| mask != 0)
        {
            return None;
        }
        let mut app = String::new();
        let process = owner(hwnd as isize, Some(&mut app)).ok()?;
        let mut rect = windows_sys::Win32::Foundation::RECT::default();
        let bounds = (IsIconic(hwnd) == 0
            && GetWindowRect(hwnd, &mut rect) != 0
            && rect.right > rect.left
            && rect.bottom > rect.top)
            .then(|| {
                bounds(RECT {
                    left: rect.left,
                    top: rect.top,
                    right: rect.right,
                    bottom: rect.bottom,
                })
            });
        Some((
            Window {
                id: format!("w-{:x}-{:x}-{:x}", process.pid, process.born, hwnd as usize),
                title: String::from_utf16_lossy(&title[..n as usize]),
                app,
                active: GetForegroundWindow() == hwnd,
                bounds,
            },
            process,
        ))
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

/// Read the highlighted text of a foreground HWND on an MTA worker.
/// A selection is never inferred from the control's value or clipboard.
/// Refuse password fields, multiple ranges and providers that lose focus.
pub fn selected_text(hwnd: isize) -> Result<String> {
    // SAFETY: The HWND is an opaque value checked against the foreground
    // window. All interfaces stay on this thread and drop before COM.
    unsafe {
        ensure!(
            hwnd != 0 && GetForegroundWindow() as isize == hwnd,
            "window lost focus"
        );
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let _apartment = Apartment;
        let ui: IUIAutomation2 = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
        ui.SetAutoSetFocus(false)?;
        ui.SetConnectionTimeout(600)?;
        ui.SetTransactionTimeout(700)?;
        let focus = ui.GetFocusedElement()?;
        ensure!(!focus.CurrentIsPassword()?.as_bool(), "protected field");
        // Browser renderers can live in a separate process. Compare the
        // actual UIA ancestry rather than assuming that a PID is a window.
        let root = ui.ElementFromHandle(HWND(hwnd as _))?;
        let walker = ui.RawViewWalker()?;
        let mut current = focus.clone();
        for _ in 0..64 {
            if ui.CompareElements(&current, &root)?.as_bool() {
                let pattern: IUIAutomationTextPattern =
                    focus.GetCurrentPatternAs(UIA_TextPatternId)?;
                let ranges = pattern.GetSelection()?;
                ensure!(ranges.Length()? == 1, "select one text range");
                let text = String::try_from(ranges.GetElement(0)?.GetText(16385)?)?;
                ensure!(
                    !text.trim().is_empty() && text.len() <= 16384,
                    "invalid selection size"
                );
                ensure!(
                    GetForegroundWindow() as isize == hwnd
                        && ui
                            .CompareElements(&focus, &ui.GetFocusedElement()?)?
                            .as_bool()
                        && !focus.CurrentIsPassword()?.as_bool(),
                    "selection changed"
                );
                return Ok(text);
            }
            current = walker.GetParentElement(&current)?;
        }
        bail!("selection outside foreground window")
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
            // Concurrent first calls to CreateCacheRequest can return E_FAIL
            // even on separate MTA workers with independent UIA clients.
            // Only guard construction. Each worker configures its own cache
            // and calls providers without holding a process-wide lock.
            let single = {
                static CREATE: std::sync::Mutex<()> = std::sync::Mutex::new(());
                let _guard = CREATE.lock().unwrap_or_else(|err| err.into_inner());
                automation
                    .CreateCacheRequest()
                    .context("cannot create UI Automation cache request")?
            };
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
                UIA_HasKeyboardFocusPropertyId,
                UIA_IsKeyboardFocusablePropertyId,
                UIA_ToggleToggleStatePropertyId,
                UIA_ExpandCollapseExpandCollapseStatePropertyId,
                UIA_SelectionItemIsSelectedPropertyId,
                UIA_ValueValuePropertyId,
                UIA_RangeValueValuePropertyId,
            ] {
                single.AddProperty(property)?;
            }
            let tree = single.Clone()?;
            tree.SetTreeScope(TreeScope_Subtree)?;
            tree.SetTreeFilter(&automation.ControlViewCondition()?)?;
            tree.SetAutomationElementMode(AutomationElementMode_None)?;
            Ok(Self {
                automation,
                tree,
                single,
                _apartment: apartment,
            })
        }
    }

    pub(super) fn windows(&self, job: &Job) -> Result<Vec<(Window, Owner)>> {
        let _physical = PhysicalPixels::enter()?;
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
                windows.push(w);
            }
        }
        Ok(windows)
    }

    pub(super) fn snapshot(
        &self,
        target: &Target,
        query: Option<Query>,
        job: &Job,
    ) -> Result<Snapshot> {
        let _physical = PhysicalPixels::enter()?;
        let (w, process) = if let Some(id) = &target.window {
            // The handle is only a fast lookup hint. Verify the complete
            // ID, including the process generation, before traversing UIA.
            let (_, handle) = id.rsplit_once('-').context("invalid window ID")?;
            let hwnd = usize::from_str_radix(handle, 16)? as isize;
            let (w, process) = window(hwnd).context("target window disappeared")?;
            ensure!(target.matches(&w), "window ID mismatch");
            (w, process)
        } else {
            target.select(self.windows(job)?)?
        };
        let hwnd = process.hwnd;
        let mut snapshot = Snapshot::new(w, process, query);
        // SAFETY: the request and every element live in this worker's MTA.
        // Only the selected top-level window is queried, never the desktop
        // root's entire descendant tree.
        let root = unsafe {
            self.automation
                .ElementFromHandleBuildCache(HWND(hwnd as _), &self.tree)?
        };
        collect_nodes(&mut snapshot, &root, 0, job)?;
        ensure!(
            owner(hwnd, None)? == snapshot.index.owner,
            "window changed during snapshot"
        );
        Ok(snapshot)
    }

    fn resolve(
        &self,
        target: &Target,
        expected: &Owner,
        key: &Key,
    ) -> Result<IUIAutomationElement> {
        let hwnd = expected.hwnd;
        ensure!(
            window(hwnd).is_some_and(|(w, process)| process == *expected && target.matches(&w)),
            "window changed or does not match the snapshot"
        );
        // SAFETY: only handles belonging to this window may take the fast
        // path. Virtual elements are found by the full runtime ID inside
        // the same window. No title, screen point or sibling-index lookup.
        unsafe {
            let root = HWND(hwnd as _);
            if key.hwnd != 0 {
                ensure!(
                    GetAncestor(key.hwnd as _, GA_ROOT) == root.0,
                    "control left the target window"
                );
                let element = self
                    .automation
                    .ElementFromHandleBuildCache(HWND(key.hwnd as _), &self.single)?;
                ensure!(
                    identity(&element)? == *key,
                    "control identity changed. Take a new snapshot"
                );
                return Ok(element);
            }
            ensure!((1..=128).contains(&key.runtime.len()), "invalid runtime ID");
            let id = InitVariantFromInt32Array(&key.runtime)?;
            let condition = self
                .automation
                .CreatePropertyCondition(UIA_RuntimeIdPropertyId, &id)?;
            let element = self
                .automation
                .ElementFromHandle(root)?
                .FindFirstBuildCache(TreeScope_Subtree, &condition, &self.single)?;
            ensure!(
                identity(&element)? == *key,
                "control identity changed. Take a new snapshot"
            );
            // UIA nests owned popups below their owner. Reparenting into
            // one can leave a virtual item's runtime ID unchanged. Verify
            // its nearest native ancestor on the live tree as well.
            let walker = self.automation.RawViewWalker()?;
            let mut ancestor = element.clone();
            for _ in 0..MAX_DEPTH {
                ancestor = walker.GetParentElement(&ancestor)?;
                let handle = ancestor.CurrentNativeWindowHandle()?;
                if !handle.0.is_null() {
                    ensure!(
                        GetAncestor(handle.0, GA_ROOT) == root.0,
                        "control left the target window"
                    );
                    return Ok(element);
                }
            }
            bail!("control has no verified native ancestor")
        }
    }

    pub(super) fn read(
        &self,
        target: &Target,
        owner: &Owner,
        key: &Key,
        job: &Job,
    ) -> Result<Value> {
        let _physical = PhysicalPixels::enter()?;
        let element = self
            .resolve(target, owner, key)
            .context("control unavailable. Take a new snapshot")?;
        job.check()?;
        Info::read(&element)?.describe(&element, true)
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
        let mut element = self
            .resolve(target, expected, key)
            .context("control unavailable. Take a new snapshot")?;
        // SAFETY: the single-element request cached the enabled bit. A
        // disabled control can be inspected but must not receive actions.
        ensure!(
            unsafe { element.CachedIsEnabled()? }.as_bool(),
            "control disabled"
        );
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
            if matches!(action, Action::Focus { .. } | Action::Select { .. }) {
                // Re-check the identity if drawing gave the application
                // time to replace a list, a field or the whole window.
                element = self.resolve(target, expected, key)?;
                ensure!(
                    unsafe { element.CachedIsEnabled()? }.as_bool(),
                    "control disabled"
                );
            }
        }
        // A modal dialog disables its owner, but providers may still report
        // enabled child controls. A modeless owned popup leaves it enabled.
        // SAFETY: IsWindowEnabled also fails closed if the HWND disappeared.
        ensure!(
            unsafe { IsWindowEnabled(hwnd as _) } != 0,
            "target window is disabled or blocked by a modal dialog"
        );
        deliver(&element, hwnd, action, job)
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
        let password = e.CachedIsPassword()?.as_bool();
        hash.update([u8::from(password)]);
        if !password {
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
    if depth > MAX_DEPTH || snapshot.visited >= MAX_CONTROLS {
        snapshot.truncated = true;
        return Ok(());
    }
    // SAFETY: these are cache-only getters. A provider that cannot supply
    // an identity can be observed, but never receives an actionable ref.
    unsafe {
        // UIA includes owned dialogs in a top-level window's control view.
        // GA_ROOT (unlike GA_ROOTOWNER) keeps each popup and its virtual
        // descendants in the window selected by their own opaque ID.
        if depth > 0 {
            let handle = element.CachedNativeWindowHandle()?;
            if !handle.0.is_null()
                && GetAncestor(handle.0, GA_ROOT) != snapshot.index.owner.hwnd as _
            {
                snapshot.visited += 1;
                return Ok(());
            }
        }
        let info = Info::read(element)?;
        if snapshot.accepts(info.role, info.name.as_deref(), info.focused) {
            snapshot.push(
                info.describe(element, false)?,
                identity(element).ok(),
                depth,
            );
        }
        if let Ok(children) = element.GetCachedChildren() {
            for i in 0..children.Length()? {
                if snapshot.visited >= MAX_CONTROLS || depth == MAX_DEPTH {
                    snapshot.truncated = true;
                    break;
                }
                collect_nodes(snapshot, &children.GetElement(i)?, depth + 1, job)?;
            }
        }
    }
    Ok(())
}

// Query matching uses only the cached public attributes. For unmatched
// controls avoid constructing JSON, copying text values or hashing IDs.
struct Info {
    role: &'static str,
    name: Option<String>,
    focused: bool,
    password: bool,
}

impl Info {
    fn read(element: &IUIAutomationElement) -> Result<Self> {
        // SAFETY: the cache was populated in this thread's COM apartment.
        // A provider that cannot tell us if text is protected is redacted.
        unsafe {
            let password = element.CachedIsPassword().ok().is_none_or(|v| v.as_bool());
            Ok(Self {
                role: role(element.CachedControlType()?.0),
                name: if password {
                    None
                } else {
                    element.CachedName().ok().map(|s| s.to_string())
                },
                focused: element.CachedHasKeyboardFocus()?.as_bool(),
                password,
            })
        }
    }

    fn describe(self, element: &IUIAutomationElement, detail: bool) -> Result<Value> {
        // SAFETY: both requests include all of these properties. The single
        // element cache is populated anew for each read, including disabled UI.
        unsafe {
            let mut node = json!({"role": self.role,
            "enabled":element.CachedIsEnabled()?.as_bool(),
            "focusable":element.CachedIsKeyboardFocusable()?.as_bool(),
            "focused":self.focused,
            "offscreen":element.CachedIsOffscreen()?.as_bool()});
            if let Ok(rect) = element.CachedBoundingRectangle() {
                node["bounds"] = bounds(rect);
            }
            if !self.password {
                if let Some(name) = self.name {
                    node["name"] = json!(short(&name));
                }
                if let Ok(v) = element.GetCachedPropertyValueEx(UIA_ValueValuePropertyId, true)
                    && v.vt() == VT_BSTR
                    && let Ok(s) = BSTR::try_from(&v)
                {
                    text_value(&mut node, &s.to_string(), detail);
                } else if let Ok(v) =
                    element.GetCachedPropertyValueEx(UIA_RangeValueValuePropertyId, true)
                    && v.vt() == windows::Win32::System::Variant::VT_R8
                    && let Ok(value) = f64::try_from(&v)
                    && value.is_finite()
                {
                    node["value"] = json!(value);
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
            Ok(node)
        }
    }
}

fn deliver(e: &IUIAutomationElement, hwnd: isize, action: &Action, job: &Job) -> Result<()> {
    job.check()?;
    // SAFETY: all interfaces are obtained from the verified live element
    // on the same apartment. A pattern failure has unknown delivery status.
    // Only absence of a pattern may select a different semantic operation.
    unsafe {
        match action {
            Action::Read { .. } | Action::Find(_) => unreachable!("read-only operation"),
            Action::Focus { .. } => {
                ensure!(
                    e.CachedIsKeyboardFocusable()?.as_bool() && !e.CachedIsOffscreen()?.as_bool(),
                    "control cannot accept keyboard focus"
                );
                // GetAsyncKeyState also returns zero outside the input
                // desktop. Verify desktop access before accepting silence.
                crate::desktop::windows::point()?;
                if (1..=254).any(|key| GetAsyncKeyState(key) < 0) {
                    anyhow::bail!("focus requires idle keyboard and mouse buttons");
                }
                ensure!(
                    GetForegroundWindow() == hwnd as _,
                    "focus requires the foreground window"
                );
                job.check()?;
                e.SetFocus()?;
                job.confirm(|| {
                    Ok(
                        e.CurrentHasKeyboardFocus()?.as_bool()
                            && GetForegroundWindow() == hwnd as _,
                    )
                })?;
            }
            Action::Select { .. } => {
                let item: IUIAutomationSelectionItemPattern = e
                    .GetCurrentPatternAs(UIA_SelectionItemPatternId)
                    .context("control is not a selectable item")?;
                if item.CurrentIsSelected()?.as_bool() {
                    return Ok(());
                }
                // Select replaces every existing choice in a multi-select
                // list. Preserve those choices as AT-SPI SelectChild does.
                let container = item.CurrentSelectionContainer()?;
                let selection: IUIAutomationSelectionPattern =
                    container.GetCurrentPatternAs(UIA_SelectionPatternId)?;
                let multiple = selection.CurrentCanSelectMultiple()?.as_bool()
                    || multi_select_list_box(&container)?;
                job.check()?;
                if multiple {
                    item.AddToSelection()?;
                } else {
                    item.Select()?;
                }
                job.confirm(|| Ok(item.CurrentIsSelected()?.as_bool()))?;
            }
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
                    let text = BSTR::from(text.as_str());
                    job.check()?;
                    value.SetValue(&text)?;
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

// The Win32 accessibility proxy can report a single-select container
// for an extended-selection list box. Check the native style too, only
// on that exact window class. Other controls reuse these style bits.
fn multi_select_list_box(container: &IUIAutomationElement) -> Result<bool> {
    // SAFETY: the query reads a live container and writes to a bounded
    // local class buffer. A virtual container has no HWND to inspect.
    unsafe {
        let hwnd = container.CurrentNativeWindowHandle()?.0;
        if hwnd.is_null() {
            return Ok(false);
        }
        let mut class = [0u16; 32];
        let size = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
        ensure!(size > 0, "selection container disappeared");
        Ok(
            String::from_utf16_lossy(&class[..size as usize]).eq_ignore_ascii_case("ListBox")
                && GetWindowLongW(hwnd, GWL_STYLE) & (LBS_MULTIPLESEL | LBS_EXTENDEDSEL) != 0,
        )
    }
}

#[test]
fn cold_workers_can_open_uia_together() {
    // Start independent MTA workers before any of them has a warm cache.
    // Each worker constructs and releases its own COM objects on its thread.
    let start = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                start.wait();
                let _backend = Backend::open().unwrap();
            });
        }
    });
}
