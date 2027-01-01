//! Slash commands are a local UI. A highlighted suggestion does not turn
//! a misspelled argument into an action: Enter needs an exact match or an
//! explicit selection. The original input window retains keyboard focus.
use crate::{
    Preview,
    controls::{Command, Controls, Item, LIVE_COMMAND, ModelChoice},
    input::{Line, MenuLabels, Task},
    settings::Setting,
    tooltip::{Contents, Popup},
};
use anyhow::Result;
use std::time::{Duration, Instant};
use winit::{
    event::{MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::ActiveEventLoop,
    window::CursorIcon,
};

pub const ROW: f32 = 34.;
pub const TOP: f32 = 44.;
// Keep the Back link in the fixed heading, reachable even at the end
// of a long list. The title starts beyond this hit area at every scale.
pub const BACK_END: f32 = 84.;
// Show the entire root menu whenever the display has room for it.
const VISIBLE: usize = 11;
const BOTTOM: f32 = 14.;
pub const MAX_HEIGHT: f32 = TOP + VISIBLE as f32 * ROW + BOTTOM;

// A menu heading belongs above the list. The editable command borrows
// the opposite edge so filtering changes only the space above the caret.
#[derive(Default, Clone, Copy)]
pub enum Caption {
    #[default]
    Heading,
    Submenu,
    Input,
    Timeline {
        all: bool,
    },
}

impl Caption {
    pub fn top(self) -> f32 {
        match self {
            Self::Heading | Self::Submenu | Self::Timeline { .. } => TOP,
            Self::Input => BOTTOM,
        }
    }

    pub fn height(rows: usize) -> f32 {
        if rows == 0 {
            ROW + 20.
        } else {
            TOP + rows as f32 * ROW + BOTTOM
        }
    }
}

// Arrow keys move the selection and reveal it. A wheel moves the list
// under the pointer. Keep that distinction until the last animated frame
// so a stationary mouse cannot replace a keyboard choice during travel.
#[derive(Clone, Copy, PartialEq)]
enum Travel {
    Keyboard,
    Pointer,
}

struct Motion {
    travel: Travel,
    from: f32,
    to: f32,
    start: Instant,
    next: Instant,
}

// Keep nearby labels in a single-channel mask. A frame normally uploads
// just a slice of this mask, without shaping text, allocating a new surface
// or sampling the desktop again. Even a huge model catalog costs at most
// two viewports of cached glyphs.
struct Ink {
    first: usize,
    labels: Contents,
    scale: f32,
    pixel: u32,
    body: f32,
}

impl Ink {
    fn body(&self) -> (u32, u32, &[u8]) {
        let origin = self.labels.info[0];
        let top = (origin * self.scale).round() as u32;
        let height = ((origin + self.body) * self.scale).round() as u32 - top;
        let y = top + self.pixel - (self.first as f32 * ROW * self.scale).round() as u32;
        let bytes = self.labels.width as usize;
        (
            top,
            height,
            &self.labels.mask[y as usize * bytes..(y + height) as usize * bytes],
        )
    }
}

/// Prefer exact matches, then prefixes, substrings and subsequences.
/// A fuzzy match changes navigation only. Enter still needs either an
/// exact token or an explicit selection before it can run a command.
pub fn match_rank(name: &str, needle: &str) -> Option<u8> {
    if name == needle {
        return Some(0);
    }
    if name.starts_with(needle) {
        return Some(1);
    }
    if name.contains(needle) {
        return Some(2);
    }
    let mut chars = name.chars();
    needle.chars().all(|c| chars.any(|x| x == c)).then_some(3)
}

// Localized labels are searchable, but pasted commands must work across
// languages. Keep "default" as a prefix shortcut for resetting the override.
fn tier_rank(item: &Item, needle: &str) -> Option<u8> {
    let label = match_rank(&item.label.to_lowercase(), needle);
    let key = match &item.command {
        Some(Command::Apply(Setting::Effort(_, Some(id)) | Setting::Speed(_, Some(id)), _))
            if id != &item.label =>
        {
            match_rank(&id.to_lowercase(), needle)
        }
        Some(Command::Apply(Setting::Effort(_, None) | Setting::Speed(_, None), _))
            if "default".starts_with(needle) =>
        {
            Some(u8::from(needle != "default"))
        }
        _ => None,
    };
    label.into_iter().chain(key).min()
}

// A single query can examine thousands of model IDs and display names.
// Reuse a scratch string for mixed-case ASCII. Preserve Unicode case
// mappings, including contextual and multi-code-point conversions.
fn folded<'a>(s: &'a str, scratch: &'a mut String) -> &'a str {
    if !s.is_ascii() {
        *scratch = s.to_lowercase();
    } else if s.bytes().any(|c| c.is_ascii_uppercase()) {
        scratch.clear();
        scratch.push_str(s);
        scratch.make_ascii_lowercase();
    } else {
        return s;
    }
    scratch
}

// A standalone catalog can be empty (e.g. a model without effort levels).
// Remember its origin independently of its rows so an IPC edit or reload
// can populate it without stealing focus or changing the draft.
#[derive(Clone, Copy)]
pub(super) enum Catalog {
    Models,
    Efforts,
    Speeds,
    Settings,
}

#[derive(Default)]
pub struct Panel {
    pub(super) catalog: Option<Catalog>,
    pub(super) title: String,
    pub(super) caption: Caption,
    width: f32,
    scale: f32,
    fixed_height: bool,
    rows: Vec<Item>,
    selected: usize,
    visible: Option<usize>,
    offset: f32,
    motion: Option<Motion>,
    ink: Option<Ink>,
    grab: Option<f32>,
    navigated: bool,
    pub source: Option<String>,
    // Help has slash names but owns no editor text. Giving it a fake
    // query would let a successful choice clear the draft under the list.
    help_commands: bool,
    pub popup: Option<Popup>,
    // An input event can be followed immediately by more keys or by
    // Enter. The rows are current synchronously, but until the editor
    // paints, the old pixels must not be clickable as the new rows.
    pending: bool,
    // The currently uploaded viewport, separate from the two-screen
    // scroll cache. Only filtered lists retain this extra mask.
    uploaded: Vec<u8>,
    labels: MenuLabels,
    pub expires: Option<Instant>,
    pointed: Option<usize>,
    last_pointer: Option<[i32; 2]>,
    pressed: Option<usize>,
    header_pressed: bool,
    pub settings: bool,
    pub capture: Option<crate::wake::Shortcut>,
    pub loading_inputs: bool,
    pub(super) preparing_input: bool,
    // Only the visible report owns the right to display a late result.
    // Replacing it, editing the draft or hiding the window revokes it.
    pub(super) report: Option<crate::reports::Report>,
    pub(super) report_at: Option<Instant>,
    // A delayed journal scan may update only this exact open list.
    // A title event starts a newer scan and invalidates the older one.
    pub(super) sessions: Option<uuid::Uuid>,
    // Replacing a panel or dismissing it with Esc revokes this reader,
    // even if nothing changed in the text editor beneath it.
    pub(super) history_reader: Option<uuid::Uuid>,
    pub(super) recovery_sessions: bool,
    pub loading_annotations: Option<uuid::Uuid>,
    // A drawing can change while a submenu is open. Revisit the parent
    // by identity to fetch fresh state instead of restoring stale rows.
    pub(super) annotation_parent: Option<crate::annotations::Action>,
    pub move_origin: Option<winit::dpi::PhysicalPosition<i32>>,
}

impl Panel {
    pub fn notice(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            expires: Some(Instant::now() + Duration::from_secs(3)),
            ..Default::default()
        }
    }

    pub fn choices(title: &str, rows: Vec<Item>) -> Self {
        let selected = rows
            .iter()
            .position(|i| i.checked == Some(true))
            .unwrap_or(0);
        let mut panel = Self {
            title: title.into(),
            rows,
            selected,
            ..Default::default()
        };
        panel.center_selection();
        panel
    }

    pub fn is_submenu(&self) -> bool {
        matches!(self.caption, Caption::Submenu)
    }

    pub fn back(&self) -> Command {
        self.annotation_parent
            .clone()
            .map_or(Command::SettingsBack, Command::Annotations)
    }

    // Rebuild from the active bindings instead of keeping hidden popup
    // windows, cached textures or a pending key candidate on a back stack.
    // Restore the action by identity so order and translation don't matter.
    pub fn settings_parent(&self, c: &Controls) -> Self {
        let (mut parent, focus) = match self.capture {
            Some(kind) => (c.shortcuts(), Command::Capture(kind, None)),
            None => (c.settings(crate::wayland()), Command::Shortcuts),
        };
        if let Some(index) = parent
            .rows
            .iter()
            .position(|row| row.command.as_ref() == Some(&focus))
        {
            parent.selected = index;
            parent.center_selection();
        }
        parent
    }

    // The scope switch is a fixed control above the scrolling rows.
    // It remains reachable when the pinned conversation has no messages.
    pub fn timeline(title: &str, rows: Vec<Item>, all: bool) -> Self {
        Self {
            caption: Caption::Timeline { all },
            settings: true,
            ..Self::choices(title, rows)
        }
    }

    pub fn is_timeline(&self) -> bool {
        self.timeline_scope().is_some()
    }

    pub fn timeline_scope(&self) -> Option<&'static str> {
        match self.caption {
            Caption::Timeline { all: true } => Some("all"),
            Caption::Timeline { all: false } => Some("current"),
            _ => None,
        }
    }

    pub fn message(&self) -> Option<&crate::messages::Position> {
        match self.selected_item()?.command.as_ref()? {
            Command::Messages(crate::messages::View::At(at)) => Some(at),
            _ => None,
        }
    }

    pub fn switch_scope(&self) -> Option<Command> {
        let Caption::Timeline { all } = self.caption else {
            return None;
        };
        Some(Command::Messages(crate::messages::View::Timeline {
            all: !all,
            // A foreign selection cannot be carried into the pinned scope.
            selected: self
                .message()
                .filter(|_| !all)
                .map(|at| at.key().to_owned()),
        }))
    }

    pub fn help(c: &Controls, task: Task) -> Self {
        Self {
            help_commands: true,
            ..Self::commands(c, task, "")
        }
    }

    fn commands(c: &Controls, task: Task, needle: &str) -> Self {
        let row = |(name, hint, command): (&str, &str, Command)| Item {
            hint: hint.into(),
            ..Item::new(format!("/{name}"), command)
        };
        let catalog = c.commands(task);
        let rows: Vec<_> = if needle.is_empty() {
            catalog.map(row).collect()
        } else {
            // Command names are lowercase ASCII. Rank each static name
            // once, before formatting labels or copying translated hints.
            // Stable ties preserve catalog order. A short prefix outranks
            // a longer one, and an exact name always stays first.
            let lower = needle.to_lowercase();
            let mut matches: Vec<_> = catalog
                .filter_map(|entry| {
                    let name = entry.0;
                    let rank = match_rank(name, &lower)?;
                    let length = if rank == 1 { name.len() } else { 0 };
                    Some(((rank, length), entry))
                })
                .collect();
            matches.sort_by_key(|(key, _)| *key);
            matches.into_iter().map(|(_, entry)| row(entry)).collect()
        };
        Self::choices(
            if rows.is_empty() {
                Self::no_matches(c)
            } else {
                c.tr(
                    "指令      ↑ ↓ 选择     Tab 补全     Enter 确认",
                    "Commands     ↑ ↓ Select     Tab Complete     Enter Accept",
                )
            },
            rows,
        )
    }

    fn no_matches(c: &Controls) -> &'static str {
        c.tr(
            "没有匹配项，输入 / 查看指令",
            "No matches. Type / to list commands",
        )
    }

    pub fn models(c: &Controls) -> Self {
        let mut panel = Self::matching_models(c, "");
        panel.catalog = Some(Catalog::Models);
        panel
    }

    fn matching_models(c: &Controls, arg: &str) -> Self {
        let models = c.models();
        let lower = arg.to_lowercase();
        if models.len() == 0 {
            let hint = c.tr("配置渠道与模型", "Manage providers and models");
            if match_rank("/providers", &lower).is_none() && !hint.to_lowercase().contains(&lower) {
                return Self::choices(Self::no_matches(c), vec![]);
            }
            return Self::choices(
                c.tr("还没有可用的主模型", "No main model configured"),
                vec![Item {
                    hint: hint.into(),
                    ..Item::new("/providers", Command::Providers)
                }],
            );
        }
        let title = c.tr(
            "主模型    Enter 保存    S 仅本次",
            "Model    Enter Save    S This session",
        );
        if lower.is_empty() {
            return Self::choices(title, models.map(ModelChoice::into_item).collect());
        }
        // The catalog is already ordered by ID. Bucket borrowed choices
        // by exact, prefix, substring, subsequence or hint-only match.
        // Keeping insertion order within a bucket preserves stable ties
        // without sorting large Item values or allocating rejected rows.
        let mut groups: [Vec<_>; 5] = Default::default();
        let mut scratch = String::new();
        for model in models {
            let label = folded(&model.label, &mut scratch);
            let rank = match match_rank(label, &lower) {
                Some(_) if label.starts_with('/') => {
                    match_rank(label.trim_start_matches('/'), &lower).unwrap_or(4)
                }
                Some(rank) => rank,
                None if folded(model.hint, &mut scratch).contains(&lower) => 4,
                None => continue,
            };
            groups[rank as usize].push(model);
        }
        let count = groups.iter().map(Vec::len).sum();
        if count == 0 {
            return Self::choices(Self::no_matches(c), vec![]);
        }
        let mut rows = Vec::with_capacity(count);
        rows.extend(groups.into_iter().flatten().map(ModelChoice::into_item));
        Self::choices(title, rows)
    }

    pub fn speeds(c: &Controls) -> Self {
        let items = c.speeds();
        let title = if items.is_empty() {
            c.tr("此模型没有速度选项", "No speed tiers for this model")
        } else {
            c.tr(
                "推理速度    Enter 保存    S 仅本次",
                "Speed    Enter Save    S This session",
            )
        };
        let mut panel = Self::choices(title, items);
        panel.catalog = Some(Catalog::Speeds);
        panel
    }

    pub fn efforts(c: &Controls) -> Self {
        let items = c.efforts();
        let mut panel = Self::choices(
            if items.is_empty() {
                c.no_effort()
            } else {
                c.tr(
                    "思考强度    Enter 保存    S 仅本次",
                    "Effort    Enter Save    S This session",
                )
            },
            items,
        );
        panel.catalog = Some(Catalog::Efforts);
        panel
    }

    /// A new catalog invalidates clicks already in progress and selections
    /// made against the previous profile. Only a still-present settings
    /// action can keep keyboard focus. A missing toggle must never turn
    /// into an unrelated setting at the same index.
    pub fn refresh_catalog(&mut self, c: &Controls) -> bool {
        let Some(kind) = self.catalog else {
            return false;
        };
        let mut next = match kind {
            Catalog::Models => Self::models(c),
            Catalog::Efforts => Self::efforts(c),
            Catalog::Speeds => Self::speeds(c),
            Catalog::Settings => {
                let mut root = c.settings(crate::wayland());
                if let Some(command) = self.selected_item().and_then(|item| item.command.as_ref())
                    && let Some(index) = root
                        .rows
                        .iter()
                        .position(|item| item.command.as_ref() == Some(command))
                {
                    root.selected = index;
                    root.center_selection();
                }
                root
            }
        };
        next.settings = self.settings;
        *self = next;
        true
    }

    pub fn query(c: &Controls, task: Task, query: &str) -> Self {
        let (name, arg) = query
            .split_once(char::is_whitespace)
            .map_or((query, ""), |(name, arg)| (name, arg.trim()));
        // Keep capitalization and spaces. Invalid input must stay editable,
        // never become a fuzzy match for another command or a model turn.
        if name == "rename" {
            let (hint, command) = if c.app.pinned_session.is_none() {
                (c.tr("请先新建或固定会话", "Pin a conversation first"), None)
            } else if arg.is_empty() {
                (c.tr("输入新标题", "Enter a new title"), Some(String::new()))
            } else if let Ok(title) = cyberhand_computer_use::session::title::manual_title(arg) {
                (
                    c.tr("Enter 重命名当前会话", "Enter to rename this conversation"),
                    Some(title),
                )
            } else {
                (
                    c.tr(
                        "标题限一行，最多 80 个字符",
                        "Use one line of up to 80 characters",
                    ),
                    None,
                )
            };
            let rows = command
                .into_iter()
                .map(|title| Item::new(format!("/{query}"), Command::Rename(title)))
                .collect();
            let mut panel = Self::choices(hint, rows);
            panel.source = Some(query.into());
            return panel;
        }
        // A bare mode command toggles the current choice. Explicit on/off
        // is idempotent for pasted commands. An incomplete argument must
        // never fall through to a fuzzy match for an unrelated action.
        if matches!(name, "ultrahand" | "persistent") {
            let persistent = name == "persistent";
            if persistent && !c.supports_persistent() {
                // No fuzzy fallback. A pasted command for a different
                // profile must not end up selecting an unrelated setting.
                let mut panel = Self::choices(
                    c.tr("当前模型不支持持续模式", "Persistent reasoning unavailable"),
                    vec![],
                );
                panel.source = Some(query.into());
                return panel;
            }
            let current = if persistent {
                c.persistent()
            } else {
                c.ultrahand()
            };
            let mut rows = Vec::new();
            for enabled in [!current, current] {
                let label = if enabled { "on" } else { "off" };
                if label.starts_with(arg) {
                    rows.push(Item::choice(
                        format!("/{name} {label}"),
                        if enabled {
                            c.tr("开启", "Enable")
                        } else {
                            c.tr("关闭", "Disable")
                        }
                        .into(),
                        Command::Apply(
                            if persistent {
                                Setting::Persistent(c.selected.clone(), enabled)
                            } else {
                                Setting::Ultrahand(enabled)
                            },
                            true,
                        ),
                        current == enabled,
                    ));
                }
            }
            let mut panel = Self::choices(
                if persistent {
                    c.tr(
                        "持续模式    Enter 保存    S 仅本次",
                        "Persistent    Enter Save    S This session",
                    )
                } else {
                    c.tr(
                        "Ultrahand    Enter 保存    S 仅本次",
                        "Ultrahand    Enter Save    S This session",
                    )
                },
                rows,
            );
            // Keep the check on the current state but preselect the
            // opposite action, matching the bare command in the list.
            panel.selected = 0;
            panel.source = Some(query.into());
            return panel;
        }
        // Only a fully typed command with a nonempty instruction can
        // authorize sharing. Fuzzy selection only completes the prefix.
        if name == LIVE_COMMAND && !arg.is_empty() {
            let mut panel = if !task.active() && c.supports_live_screen() {
                Self::choices(
                    c.tr(
                        "Enter 发送并实时共享主屏，仅本次任务",
                        "Enter to stream primary screen for this task",
                    ),
                    vec![Item::new(format!("/{query}"), Command::Live(arg.into()))],
                )
            } else {
                Self::choices(
                    c.tr(
                        "请在空闲时选择支持实时视频的模型",
                        "Choose a live video model while idle",
                    ),
                    vec![],
                )
            };
            panel.source = Some(query.into());
            return panel;
        }
        if name == "compact" && !arg.is_empty() {
            let mut panel = if arg.len() > 4096 {
                Self::choices(
                    c.tr("压缩重点最多 4096 字节", "Focus must fit in 4096 bytes"),
                    vec![],
                )
            } else {
                Self::choices(
                    c.tr(
                        "压缩会话    Enter 确认",
                        "Compact session    Enter to confirm",
                    ),
                    vec![Item::new(
                        format!("/{query}"),
                        Command::Compact(Some(arg.into())),
                    )],
                )
            };
            panel.source = Some(query.into());
            return panel;
        }
        if name == "stop" && !arg.is_empty() {
            // A mistyped ID must never degrade to the global stop command.
            let rows = if cyberhand_computer_use::session::valid(arg) {
                vec![Item::new(
                    format!("/{query}"),
                    Command::StopTask(arg.into()),
                )]
            } else {
                vec![]
            };
            let mut panel = Self::choices(
                c.tr(
                    "停止指定任务    输入完整 ID",
                    "Stop one task    Enter the full ID",
                ),
                rows,
            );
            panel.source = Some(query.into());
            return panel;
        }
        // The session writer still owns the pin. An exact command must
        // explain that wait instead of falling through to fuzzy matching
        // (e.g. /resume-recording) or claiming that /new does not exist.
        // Keep the source, but no selectable action. Rebuild the query
        // when the writer finishes, without replaying Enter.
        if (!c.can_switch_session(task) && matches!(name, "new" | "resume" | "pin"))
            || (task == Task::Stopping && matches!(name, "continue" | "retry"))
        {
            let message = if task == Task::Running {
                c.tr(
                    "任务运行中，请等待结束或用 /stop 停止任务",
                    "Task running. Wait for it to finish or use /stop",
                )
            } else {
                c.tr(
                    "正在收尾，选项出现后按 Enter 确认",
                    "Stopping… Press Enter when the option appears",
                )
            };
            let mut panel = Self::choices(message, vec![]);
            panel.source = Some(query.into());
            return panel;
        }
        // Do not enumerate journals on every key stroke. The bare command
        // opens the picker. A typed UUID must be complete, never a prefix.
        if matches!(name, "resume" | "pin") && !arg.is_empty() {
            let rows = if cyberhand_computer_use::session::valid(arg) {
                vec![Item::new(format!("/{query}"), Command::Pin(arg.into()))]
            } else {
                vec![]
            };
            let mut panel = Self::choices(c.tr("输入完整会话 ID", "Enter a full session ID"), rows);
            panel.source = Some(query.into());
            return panel;
        }
        let mut panel = match name {
            "model" => Self::matching_models(c, arg),
            "effort" => Self::efforts(c),
            "speed" if c.has_speeds() => Self::speeds(c),
            _ => {
                let mut panel = Self::commands(c, task, query.trim_end());
                panel.source = Some(query.into());
                return panel;
            }
        };
        // Inline commands keep their exact filter and are rebuilt via
        // the editor's picker, never as unfiltered standalone menus.
        panel.catalog = None;
        if !arg.is_empty() && !panel.rows.is_empty() {
            if matches!(name, "effort" | "speed") {
                let lower = arg.to_lowercase();
                panel.rows.retain(|item| tier_rank(item, &lower).is_some());
                panel
                    .rows
                    .sort_by_cached_key(|item| tier_rank(item, &lower));
            }
            // A provider may also have a custom ID such as "Off". Prefer
            // the exact, case-sensitive ID over another row's display name.
            panel.selected = panel
                .rows
                .iter()
                .position(|i| {
                    matches!(
                        &i.command,
                        Some(Command::Apply(Setting::Effort(_, Some(id)) | Setting::Speed(_, Some(id)), _)) if id == arg
                    )
                })
                .or_else(|| {
                    panel
                        .rows
                        .iter()
                        .position(|i| i.label.trim_start_matches('/') == arg)
                })
                .unwrap_or(0);
            panel.center_selection();
            if panel.rows.is_empty() {
                panel.title = Self::no_matches(c).into();
            }
        }
        panel.source = Some(query.into());
        panel
    }

    pub fn active(&self) -> bool {
        !self.title.is_empty()
    }

    /// A list opened from the tray or a completed command can sit over
    /// another edit. Its Enter key still belongs to that list, even while
    /// it is empty, loading, or displaying an error.
    pub(super) fn standalone(&self) -> bool {
        self.active() && self.expires.is_none() && !self.editable()
    }

    // A footer also owns an uncommitted composition or a file search.
    // Those edits share the presentation cache, but have no slash
    // source and must never acquire command completion or consent.
    fn editable(&self) -> bool {
        self.source.is_some() || matches!(self.caption, Caption::Input)
    }

    /// Keep only the presentation across edits. Selection, authorization,
    /// a press, a scrollbar grab and motion all belong to the previous
    /// query. Several edits before one paint still own just one surface.
    pub fn filter(&mut self, mut next: Self) {
        debug_assert!(next.editable());
        next.labels = std::mem::take(&mut self.labels);
        next.popup = self.popup.take();
        next.pending = next.popup.is_some();
        if next.pending {
            next.uploaded = std::mem::take(&mut self.uploaded);
        }
        *self = next;
    }

    // Keep selection and scroll position after an unsuccessful write.
    // A fresh filter would put the checked model back under Enter, so a
    // retry could silently write a different choice than the first press.
    pub(super) fn retry_title(&mut self, title: String) {
        self.title = title;
        self.ink = None;
        self.pressed = None;
        self.pending = self.popup.is_some();
    }

    pub fn mapped(&self) -> Option<&Popup> {
        self.popup.as_ref().filter(|p| !self.pending && p.submitted)
    }

    /// While typing `/model s…`, S is part of the filter. It only becomes
    /// a shortcut once the list owns navigation or the picker is standalone.
    pub fn temporary_choice(&self) -> bool {
        if matches!(
            self.selected_item().and_then(|i| i.command.as_ref()),
            Some(Command::Apply(
                Setting::Ultrahand(_) | Setting::Persistent(..),
                _
            ))
        ) {
            return self.navigated
                || self.source.as_ref().is_none_or(|s| {
                    matches!(
                        s.split_whitespace().next(),
                        Some("ultrahand" | "persistent")
                    )
                });
        }
        (self.navigated || self.source.is_none())
            && matches!(
                self.selected_item().and_then(|i| i.command.as_ref()),
                Some(Command::Apply(
                    Setting::Model(_) | Setting::Effort(..) | Setting::Speed(..),
                    _
                ))
            )
    }

    fn visible(&self) -> usize {
        self.visible.unwrap_or(VISIBLE)
    }

    fn body(&self) -> f32 {
        self.visible() as f32 * ROW
    }

    // A Wayland compositor may keep a centered editor's top edge in
    // place as its surface grows. Limit the number of complete rows
    // below it and keep the rest reachable through the scroll area.
    fn fit_rows(&mut self, available: f32) {
        let rows = (((available - TOP - BOTTOM) / ROW) as usize).clamp(1, VISIBLE);
        if self.visible() != rows {
            self.visible = Some(rows);
            self.motion = None;
            self.ink = None;
            self.center_selection();
        }
    }

    fn limit(&self) -> f32 {
        self.rows.len().saturating_sub(self.visible()) as f32 * ROW
    }

    fn center_selection(&mut self) {
        self.offset =
            (self.selected.saturating_sub(self.visible() / 2) as f32 * ROW).min(self.limit());
    }

    // Center and half-length of the draggable thumb, in logical pixels.
    fn thumb(&self) -> [f32; 2] {
        let limit = self.limit();
        if limit == 0. {
            return [0.; 2];
        }
        let height = (self.body() * self.body() / (self.body() + limit)).max(18.);
        [
            self.caption.top() + height * 0.5 + (self.body() - height) * self.offset / limit,
            height * 0.5,
        ]
    }

    pub fn step(&mut self, down: bool) {
        let n = self.rows.len();
        if n != 0 {
            self.grab = None;
            self.pressed = None;
            let index = if down {
                (self.selected + 1) % n
            } else {
                (self.selected + n - 1) % n
            };
            // Commit the choice immediately, even if Enter or another
            // arrow arrives before the next frame. Wrapping from one end
            // to the other must not animate through the whole catalog.
            let top = index as f32 * ROW;
            let to = self.offset.clamp(top + ROW - self.body(), top);
            if index.abs_diff(self.selected) > 1 {
                self.motion = None;
                self.offset = to;
                self.retarget();
            } else {
                self.glide(to, Travel::Keyboard, Instant::now());
            }
            self.select(index, true);
        }
    }

    fn select(&mut self, index: usize, explicit: bool) {
        // A popup can appear under a stationary mouse. Only a deliberate
        // click or key press authorizes a partially typed command.
        self.navigated = explicit;
        self.selected = index;
        if let Some(p) = &self.popup {
            p.window.request_redraw();
        }
    }

    pub fn selected_item(&self) -> Option<&Item> {
        self.rows.get(self.selected)
    }

    /// A standalone picker has no slash source, but Enter still belongs
    /// to this command until it succeeds or the user dismisses the list.
    /// In particular a second Enter must never send the recording under
    /// a failed session switch or model save.
    pub(super) fn owns_choice(&self, command: &Command) -> bool {
        if !matches!(
            command,
            Command::Rename(_)
                | Command::Pin(_)
                | Command::New
                | Command::Apply(
                    Setting::Model(_) | Setting::Effort(..) | Setting::Speed(..),
                    _
                )
        ) {
            return false;
        }
        self.source.is_some()
            || self
                .selected_item()
                .is_some_and(|i| match (&i.command, command) {
                    // S changes only the persistence flag, not the selected model.
                    (Some(Command::Apply(a, _)), Command::Apply(b, _)) => a == b,
                    (selected, _) => selected.as_ref() == Some(command),
                })
    }

    /// Fresh metrics must not teleport the selected row, rewind a
    /// scroll gesture or take over the editor. When the semantic rows
    /// are unchanged, retain even the pointer press and scroll motion.
    pub(super) fn refresh_report(&mut self, mut next: Self) -> bool {
        if self.report.is_none() || self.report != next.report {
            return false;
        }
        self.report_at = next.report_at;
        if self.title == next.title && self.rows == next.rows {
            return false;
        }
        if self.rows.len() == next.rows.len()
            && self
                .rows
                .iter()
                .zip(&next.rows)
                .all(|(a, b)| a.command == b.command)
        {
            self.title = next.title;
            self.rows = next.rows;
            self.ink = None;
            self.pending = self.popup.is_some();
        } else {
            // An answer action may appear or disappear while the user
            // presses the mouse. Never redirect that release to a new row.
            next.visible = self.visible;
            if self.navigated
                && let Some(item) = self.selected_item()
                && let Some(index) = next.rows.iter().position(|candidate| {
                    if item.command.is_some() {
                        candidate.command == item.command
                    } else {
                        candidate.command.is_none() && item.label == candidate.label
                    }
                })
            {
                next.selected = index;
                next.navigated = true;
            }
            next.offset = self.offset.min(next.limit());
            next.popup = self.popup.take();
            next.pending = next.popup.is_some();
            *self = next;
        }
        true
    }

    /// Replace a live menu page by action identity. A tooltip-only
    /// update must leave scrolling and an in-flight press untouched.
    /// When the rows really change, never transfer an old press to a
    /// new target, even if the row label and screen location coincide.
    pub fn refresh_choices(&mut self, title: &str, rows: Vec<Item>) -> bool {
        if self.title == title && self.rows == rows {
            return false;
        }
        let mut next = Self::choices(title, rows);
        if let Some(item) = self.selected_item()
            && (item.checked != Some(true) || self.navigated)
            && let Some(index) = next.rows.iter().position(|candidate| {
                (item.command.is_some() && item.command == candidate.command)
                    || (item.group.is_some() && item.group == candidate.group)
            })
        {
            next.selected = index;
            next.navigated = self.navigated;
            next.center_selection();
        }
        next.popup = self.popup.take();
        next.pending = next.popup.is_some();
        *self = next;
        true
    }

    // Mapping a new popup can synthesize motion at a stationary cursor.
    // Preserve the checked row or keyboard selection across remapping,
    // but still accept a click without first requiring a physical move.
    pub fn present(&mut self, popup: Popup) {
        self.popup = Some(popup);
        self.bind_pointer();
    }

    fn bind_pointer(&mut self) {
        let popup = self.popup.as_ref().unwrap();
        self.pending = false;
        if (!self.rows.is_empty() || self.is_timeline()) && !crate::wayland() {
            popup.window.set_cursor(CursorIcon::Pointer);
            if let Some(at) = popup.canvas.panel_pointer(&popup.window) {
                self.last_pointer = Some(at);
                self.pointed = self.hit(at, popup.frame.scale);
            }
        } else if !crate::wayland() {
            popup.window.set_cursor(CursorIcon::Default);
        }
    }

    fn point(&mut self, at: [i32; 2], scale: f32) {
        if let Some(grab) = self.grab {
            self.last_pointer = Some(at);
            self.drag(at[1] as f32 / scale, grab);
            return;
        }
        self.pointed = self.hit(at, scale);
        if self.last_pointer.replace(at) != Some(at)
            && let Some(i) = self.pointed
            && self.selected != i
        {
            if self
                .motion
                .as_ref()
                .is_some_and(|m| m.travel == Travel::Keyboard)
            {
                self.motion = None;
            }
            self.select(i, false);
        }
    }

    fn retarget(&mut self) {
        if self.scale > 0. {
            self.pointed = self.last_pointer.and_then(|at| self.hit(at, self.scale));
        }
    }

    fn scroll(&mut self, offset: f32, travel: Travel) {
        let offset = offset.clamp(0., self.limit());
        if offset == self.offset {
            return;
        }
        self.offset = offset;
        self.pressed = None;
        self.retarget();
        if travel == Travel::Keyboard {
            return;
        }
        // Wheel input never authorizes a partial slash command. When the
        // pointer is over the gutter, keep keyboard focus in the viewport.
        let last = (offset / ROW).floor() as usize + self.visible() - 1;
        // A one-row viewport can straddle two items during a glide.
        // Until either is completely visible keep the leading item.
        let first = ((offset / ROW).ceil() as usize).min(last);
        self.selected = self
            .pointed
            .unwrap_or_else(|| self.selected.clamp(first, last));
        self.navigated = false;
    }

    fn glide(&mut self, to: f32, travel: Travel, now: Instant) {
        self.motion = (to != self.offset).then_some(Motion {
            travel,
            from: self.offset,
            to,
            start: now,
            next: now,
        });
    }

    fn wheel(&mut self, delta: MouseScrollDelta, scale: f32, now: Instant) {
        if self.limit() == 0. || self.grab.is_some() {
            return;
        }
        match delta {
            MouseScrollDelta::LineDelta(_, dy) if dy != 0. => {
                // Accumulate detents even if several arrive before a draw.
                // Reversing direction should stop the old glide immediately.
                self.advance(now);
                let base = self
                    .motion
                    .as_ref()
                    .filter(|m| m.travel == Travel::Pointer && (m.to - self.offset) * dy < 0.)
                    .map_or(self.offset, |m| m.to);
                let to = (base - dy * ROW).clamp(0., self.limit());
                self.glide(to, Travel::Pointer, now);
            }
            MouseScrollDelta::PixelDelta(p) if p.y != 0. => {
                // High-resolution gestures already carry intermediate samples.
                self.motion = None;
                self.scroll(self.offset - p.y as f32 / scale, Travel::Pointer);
                if let Some(p) = &self.popup {
                    p.window.request_redraw();
                }
            }
            _ => return,
        }
        self.pressed = None;
    }

    fn advance(&mut self, now: Instant) {
        let Some(m) = &mut self.motion else { return };
        let travel = m.travel;
        let seconds = match travel {
            Travel::Keyboard => 0.095,
            Travel::Pointer => 0.135,
        };
        let t = now.duration_since(m.start).as_secs_f32() / seconds;
        let offset = if t >= 1. {
            let to = m.to;
            self.motion = None;
            to
        } else {
            m.next = now + Duration::from_millis(8);
            m.to + (m.from - m.to) * (1. - t).powi(3)
        };
        self.scroll(offset, travel);
    }

    pub fn tick(&self, now: Instant) -> Option<Instant> {
        let next = self.motion.as_ref()?.next;
        // A filtered or skipped frame is waiting on its editor paint.
        // Reposting a redraw to an ignored popup would spin the loop.
        let popup = self.mapped()?;
        if now >= next {
            popup.window.request_redraw();
            return None;
        }
        Some(next)
    }

    fn drag(&mut self, y: f32, grab: f32) {
        let half = self.thumb()[1];
        self.scroll(
            (y - self.caption.top() - half - grab) * self.limit() / (self.body() - 2. * half),
            Travel::Pointer,
        );
        if let Some(p) = &self.popup {
            p.window.request_redraw();
        }
    }

    fn gutter(&self, [x, y]: [i32; 2], scale: f32) -> bool {
        self.rows.len() > self.visible()
            && self.width > 0.
            && x as f32 / scale >= self.width - 18.
            && (0. ..self.body()).contains(&(y as f32 / scale - self.caption.top()))
    }

    fn click(&mut self, pressed: bool, scale: f32) -> bool {
        if self.is_timeline() || self.is_submenu() {
            let over = self.last_pointer.is_some_and(|[x, y]| {
                if self.is_submenu() {
                    return (16. ..BACK_END).contains(&(x as f32 / scale))
                        && (13. ..41.).contains(&(y as f32 / scale));
                }
                let dx = x as f32 / scale - (self.width - 96.);
                (dx - dx.clamp(-60., 60.)).hypot(y as f32 / scale - 27.) <= 14.
            });
            if pressed {
                self.header_pressed = over;
                if over {
                    self.pressed = None;
                    return false;
                }
            } else if self.header_pressed {
                self.header_pressed = over;
                return over;
            }
        }
        if pressed {
            // Freeze the visible frame on press. A pending detent must not
            // redirect a release to the item that slides underneath it.
            self.motion = None;
            if let Some(at) = self.last_pointer
                && self.gutter(at, scale)
            {
                let [center, half] = self.thumb();
                let y = at[1] as f32 / scale;
                let grab = if (y - center).abs() <= half {
                    y - center
                } else {
                    0.
                };
                self.grab = Some(grab);
                self.drag(y, grab);
            }
            self.pressed = self.pointed;
        } else if self.grab.take().is_none()
            && let Some(i) = self.pressed.take()
            && self.pointed == Some(i)
        {
            self.select(i, true);
            return true;
        }
        false
    }

    // The Wayland surface contains the panel immediately below the
    // editor. Translate once, then use the same rows and scrollbar as
    // a separate window. Keep a scrollbar drag alive outside the panel.
    pub fn inline_event(
        &mut self,
        event: &mut WindowEvent,
        editor: winit::dpi::PhysicalSize<u32>,
    ) -> bool {
        let Some(popup) = self.mapped() else {
            return false;
        };
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                let size = popup.canvas.panel_size();
                let x = position.x - f64::from(editor.width.saturating_sub(size.width) / 2);
                let y = position.y - f64::from(editor.height);
                if self.grab.is_some()
                    || ((0. ..f64::from(size.width)).contains(&x)
                        && (0. ..f64::from(size.height)).contains(&y))
                {
                    position.x = x;
                    position.y = y;
                    return true;
                }
                self.pointed = None;
                self.last_pointer = None;
                self.pressed = None;
                false
            }
            WindowEvent::MouseInput { .. } | WindowEvent::CursorLeft { .. } => {
                self.last_pointer.is_some()
            }
            _ => false,
        }
    }

    // Keyboard focus can stay on the editor while its non-activating
    // picker receives mouse events. The tray uses the same hit regions.
    pub fn pointer(&mut self, event: WindowEvent, scale: f32) -> bool {
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                self.point([position.x as i32, position.y as i32], scale);
            }
            WindowEvent::CursorLeft { .. } => {
                self.pointed = None;
                self.last_pointer = None;
                self.pressed = None;
                self.header_pressed = false;
                self.grab = None;
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => return self.click(state.is_pressed(), scale),
            WindowEvent::MouseWheel { delta, .. } => {
                self.wheel(delta, scale, Instant::now());
            }
            _ => {}
        }
        false
    }

    fn hit(&self, at: [i32; 2], scale: f32) -> Option<usize> {
        let y = at[1] as f32 / scale - self.caption.top();
        if !(0. ..self.body()).contains(&y) || self.gutter(at, scale) {
            return None;
        }
        let i = ((y + self.offset) / ROW).floor() as usize;
        (i < self.rows.len()).then_some(i)
    }

    pub fn completion(&self) -> Option<String> {
        let source = self
            .source
            .as_deref()
            .or(self.help_commands.then_some(""))?;
        let item = self.rows.get(self.selected)?;
        let text = match item.command.as_ref()? {
            Command::Apply(Setting::Model(id), _) => format!("/model {id}"),
            Command::Apply(Setting::Speed(_, value), _) => {
                format!("/speed {}", value.as_deref().unwrap_or("default"))
            }
            Command::Apply(Setting::Effort(_, value), _) => {
                format!("/effort {}", value.as_deref().unwrap_or("default"))
            }
            _ => format!(
                "{}{}",
                item.label,
                if matches!(
                    item.command,
                    Some(Command::Models | Command::Efforts | Command::Speeds)
                ) || (self.help_commands
                    && matches!(item.command, Some(Command::Rename(_) | Command::Live(_))))
                {
                    " "
                } else {
                    ""
                }
            ),
        };
        (text != format!("/{source}")).then_some(text)
    }

    pub fn take_header_click(&mut self) -> Option<Command> {
        if !std::mem::take(&mut self.header_pressed) {
            return None;
        }
        if self.is_submenu() {
            return Some(self.back());
        }
        self.switch_scope()
    }

    pub fn accept(&self) -> Option<Command> {
        let command = self.selected_item()?.command.clone()?;
        // A fuzzy match or arrow navigation can only complete a call
        // command. Require an exact second gesture for continuous capture.
        if let Command::Duplex(screen) = command {
            let literal = if screen {
                crate::controls::SCREEN_CALL
            } else {
                crate::controls::CALL
            };
            if self.source.as_deref().map(str::trim_end) != Some(literal) {
                return None;
            }
        }
        if let Some(s) = &self.source
            && !self.navigated
        {
            let (name, arg) = s
                .split_once(char::is_whitespace)
                .map_or((s.as_str(), ""), |(n, a)| (n, a.trim()));
            if arg.is_empty() && matches!(name, "ultrahand" | "persistent") {
                return Some(command);
            }
            if arg.is_empty() && matches!(name, "model" | "effort" | "speed") {
                return Some(if command == Command::Providers {
                    command
                } else if name == "model" {
                    Command::Models
                } else if name == "speed" {
                    Command::Speeds
                } else {
                    Command::Efforts
                });
            }
            if self
                .completion()
                .is_some_and(|text| text.trim_end() != format!("/{s}").trim_end())
            {
                return None;
            }
        }
        Some(command)
    }

    fn highlight(&self) -> f32 {
        if self.rows.is_empty() {
            return 0.;
        }
        // Rapid upward repeats can put the target above the viewport.
        // Keep the center outside the clip until it enters. Positive
        // coordinates would switch the shared shader to image preview.
        -(self.caption.top() + (self.selected as f32 + 0.5) * ROW - self.offset).max(0.5)
    }

    fn labels(&mut self, line: &mut Line, rows: std::ops::Range<usize>) -> Contents {
        let min_rows = if self.fixed_height { self.visible() } else { 0 };
        let height = Caption::height(rows.len().max(min_rows));
        let mut contents = line.command_list(
            self.scale,
            [self.width, height],
            &self.title,
            &self.rows[rows],
            self.caption,
            self.editable().then_some(&mut self.labels),
        );
        contents.info[1] = self.highlight();
        contents
    }

    fn raster(&mut self, line: &mut Line) -> Ink {
        let first = ((self.offset / ROW).floor() as usize)
            .saturating_sub(self.visible() / 2)
            .min(self.rows.len().saturating_sub(2 * self.visible()));
        let end = (first + 2 * self.visible()).min(self.rows.len());
        Ink {
            first,
            body: self.body(),
            labels: self.labels(line, first..end),
            scale: self.scale,
            pixel: (self.offset * self.scale).round() as u32,
        }
    }

    pub fn contents(&mut self, line: &mut Line, scale: f32, width: f32) -> Contents {
        self.width = width;
        self.scale = scale;
        self.ink = None;
        self.header_pressed = false;
        self.pointed = None;
        self.last_pointer = None;
        // Identical report actions can receive new counters while the
        // button is held. Replacing the action list clears these earlier.
        if self.report.is_none() {
            self.pressed = None;
            self.grab = None;
        }
        // Most typed filters never scroll. Draw just the visible rows
        // directly into the first upload and allocate the larger scroll
        // mask only on demand. Gutter hit testing uses the layout above
        // and stays available before the first wheel event.
        if self.offset == 0. {
            return self.labels(line, 0..self.visible().min(self.rows.len()));
        }
        let ink = self.raster(line);
        // Preserve both edges of the mask so neither headings nor editable
        // footers scroll with the cached viewport of candidate labels.
        let (top, _, body) = ink.body();
        let width = ink.labels.width;
        let height = (Caption::height(self.visible()) * scale).round() as u32;
        let mut mask = vec![0; (width * height) as usize];
        let start = (top * width) as usize;
        mask[..start].copy_from_slice(&ink.labels.mask[..start]);
        mask[start..start + body.len()].copy_from_slice(body);
        let tail = mask.len() - start - body.len();
        mask[start + body.len()..]
            .copy_from_slice(&ink.labels.mask[ink.labels.mask.len() - tail..]);
        let info = ink.labels.info;
        self.ink = Some(ink);
        Contents {
            width,
            height,
            mask,
            info,
        }
    }

    // The thumb or the timeline switch can move without a single
    // label changing. Use the same layout for a draw and for deciding
    // whether the last submitted pixels still describe a new query.
    fn gesture(&self) -> [f32; 4] {
        let [thumb, half] = self.thumb();
        let mode = match self.caption {
            Caption::Timeline { all: true } => 2.,
            Caption::Timeline { all: false } => 1.,
            _ => 0.,
        };
        [self.caption.top() + self.body(), thumb, half, mode]
    }

    // Distinct model prefixes often produce exactly the same list.
    // The editor still needs to show the new input. A stationary menu
    // can keep its presentation only if the entire visible raster and
    // all its decorations match. Scrolling clears the upload record,
    // and a shrink can leave a valid but invisible suffix in it.
    fn same_view(
        &self,
        frame: &crate::render::Frame,
        size: winit::dpi::PhysicalSize<u32>,
        contents: &Contents,
    ) -> bool {
        self.editable()
            && self.motion.is_none()
            && size.width == contents.width
            && size.height == contents.height
            && frame.scale == self.scale
            && frame.info == contents.info
            && frame.gesture == self.gesture()
            && self.uploaded.get(..contents.mask.len()) == Some(contents.mask.as_slice())
    }

    pub fn redraw(&mut self, line: &mut Line) -> Result<()> {
        self.advance(Instant::now());
        let pixel = (self.offset * self.scale).round() as u32;
        let scrolled = pixel != self.ink.as_ref().map_or(0, |ink| ink.pixel);
        if scrolled {
            if self.ink.as_ref().is_none_or(|ink| {
                let start = ink.first as f32 * ROW;
                self.offset < start || self.offset > start + self.body()
            }) {
                self.ink = Some(self.raster(line));
            }
            let ink = self.ink.as_mut().unwrap();
            ink.pixel = pixel;
            let (top, height, body) = ink.body();
            // The body will differ from the last filtered viewport.
            // Invalidate its comparison instead of copying a second
            // CPU image on every frame of the glide.
            self.uploaded.clear();
            self.popup.as_ref().unwrap().canvas.renderer.update_ink(
                [0, top],
                ink.labels.width,
                height,
                body,
            );
        }
        let center = self.highlight();
        let next_gesture = self.gesture();
        let popup = self.popup.as_mut().unwrap();
        let old_center = popup.frame.info[1];
        let gesture = popup.frame.gesture;
        let exhibit = popup.frame.exhibit;
        popup.frame.info[1] = center;
        popup.frame.gesture = next_gesture;
        if matches!(self.caption, Caption::Timeline { .. }) {
            popup.frame.exhibit[2] = self.offset;
            popup.frame.exhibit[3] = self.rows.len() as f32;
        }
        // With a fixed viewport the only moving pixels are the highlight
        // and its timeline dot. A new query, skipped presentation, scroll
        // or changed thumb invalidates that assumption even if the next
        // selection happens to be at exactly the same position.
        use crate::render::MenuDamage;
        popup.frame.menu_damage = if popup.submitted
            && !scrolled
            && gesture == popup.frame.gesture
            && exhibit == popup.frame.exhibit
        {
            MenuDamage::highlight(
                old_center,
                center,
                self.scale,
                popup.canvas.panel_size().height,
            )
        } else {
            MenuDamage::Full
        };
        if crate::wayland() {
            popup.submitted = popup.frame.menu_damage == MenuDamage::Unchanged;
            return Ok(());
        }
        popup.redraw()
    }
}

impl Preview {
    /// A pin confirmation often follows Enter in the same event batch.
    /// Recreating a swap chain for it costs more than laying out the
    /// whole list. Hide the old target immediately and keep at most one
    /// live surface through a short editing pause. Never hide an inline
    /// Wayland parent or reuse a captured desktop behind another window.
    pub(super) fn dismiss_panel(&mut self) {
        if !self.panel.active() && self.panel.popup.is_none() {
            return;
        }
        let panel = std::mem::take(&mut self.panel);
        if (panel.editable() || panel.expires.is_some())
            && !self.occluded
            && let Some(popup) = panel.popup
            && popup.frame.blend == crate::render::DesktopBlend::Live
        {
            popup.window.set_visible(false);
            let deadline = Instant::now() + Duration::from_millis(750);
            self.spare_panel = Some((deadline, Box::new(popup)));
        }
    }

    pub fn show_panel(&mut self, events: &ActiveEventLoop) -> Result<()> {
        let p = &mut self.panel;
        if !p.active() {
            return Ok(());
        }
        if !p.pending
            && let Some(popup) = &p.popup
        {
            // Retry on the editor's existing animation cadence. There
            // is no expose guarantee for an unchanged window rectangle,
            // and no need for another raster or a busy redraw loop.
            if !popup.submitted && !crate::wayland() {
                p.redraw(&mut self.line)?;
            }
            return Ok(());
        }
        // A voice strip has only a waveform between its controls. Use
        // the full window width for settings so input names and shortcut
        // hints are not squeezed into the much narrower waveform slot.
        let width = if self.input.native() {
            (self.window.inner_size().width as f32 / self.frame.scale).max(360.)
        } else {
            self.line.width as f32 / self.frame.scale + 30.
        }
        .min(470.);
        if crate::wayland()
            && let Some(monitor) = self.window.current_monitor()
        {
            let height = monitor.size().height as f32 / self.frame.scale;
            p.fit_rows((height - crate::placement::HEIGHT) * 0.5 - 20.);
            p.fixed_height = matches!(p.caption, Caption::Input);
        } else if matches!(p.caption, Caption::Input)
            && let Some(monitor) = self.window.current_monitor()
        {
            // Keep the popup on the same side throughout a query, even
            // if the editor has been dragged close to the top of a screen.
            let [_, top, _, bottom] = self.canvas.panel_bounds(&monitor);
            let y = self.window.inner_position()?.y;
            let above = (y - top) as f32 / self.frame.scale + crate::tooltip::ABOVE;
            p.fixed_height = above < Caption::height(1);
            p.fit_rows(if p.fixed_height {
                (bottom - y) as f32 / self.frame.scale - crate::tooltip::BELOW
            } else {
                above
            });
        }
        let contents = p.contents(&mut self.line, self.frame.scale, width);
        // This shortcut belongs only to an edit of a mapped window.
        // Expose events, failed presentations and hidden spare targets
        // still repaint. Rebind hit testing to the new rows even when
        // the pixels agree. An old press must never survive a filter.
        if let Some(popup) = &p.popup
            && popup.submitted
            && p.same_view(&popup.frame, popup.canvas.panel_size(), &contents)
        {
            p.bind_pointer();
            return Ok(());
        }
        // No extra wakeup for cache expiry. The visible editor is already
        // animating and drops this entry on blur, occlusion or dismissal.
        let spare = self.spare_panel.take();
        let mut reveal = false;
        if p.popup.is_none()
            && (p.editable() || p.expires.is_some())
            && let Some((until, popup)) = spare
            && Instant::now() < until
        {
            p.popup = Some(*popup);
            p.uploaded.clear();
            // While parked the window has no valid input target. A new
            // presentation must replace every pixel before it is shown.
            reveal = true;
        }
        if let Some(mut popup) = p.popup.take()
            && popup.update_panel(&self.window, &self.frame, &contents, &p.uploaded)?
        {
            // A shrink only writes the visible prefix. Preserve the
            // untouched tail so backspacing can compare against the
            // same texels when they come back into view.
            if !p.editable() {
                p.uploaded.clear();
            } else if contents.mask.len() < p.uploaded.len() {
                p.uploaded[..contents.mask.len()].copy_from_slice(&contents.mask);
            } else {
                p.uploaded = contents.mask;
            }
            p.present(popup);
            // The reused window may never receive an expose. Commit the
            // new pixels, highlight and thumb together in this paint.
            if !crate::wayland() {
                p.redraw(&mut self.line)?;
            }
            if reveal {
                if let Some(popup) = p.mapped() {
                    crate::focus::present(&popup.window)?;
                    popup.window.request_redraw();
                } else {
                    // A driver may refuse a hidden target. Never unhide
                    // the old command text. Start fresh on the next paint.
                    p.popup = None;
                }
            }
            return Ok(());
        }
        let popup = Popup::open(
            events,
            &self.window,
            &self.canvas,
            &self.frame,
            &contents,
            None,
            None,
        )?;
        if p.editable() {
            p.uploaded = contents.mask;
        }
        p.present(popup);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Input;

    /// Separate local matching, CPU rasterization and cursor-only edits
    /// from the native window measurements in tests. Keep the same open
    /// picker across backspaces, with no wall-clock assertions in CI.
    #[test]
    #[ignore = "release measurement, run with --ignored --nocapture"]
    fn measure_command_edits() {
        use std::hint::black_box;
        let scale = 1.5;
        let mut line = Line::new(936, scale);
        let mut frame = crate::render::Frame {
            scale,
            ..Default::default()
        };
        let controls = Controls::default();
        let mut panel = Panel::default();
        let samples = if cfg!(debug_assertions) { 2 } else { 200 };
        let report = |label: &str, mut times: Vec<Duration>| {
            times.sort_unstable();
            let us = |p: usize| times[(times.len() * p).div_ceil(100) - 1].as_secs_f64() * 1e6;
            println!(
                "{label} n={} p50={:.2} us p95={:.2} us",
                times.len(),
                us(50),
                us(95)
            );
        };
        let mut queries = vec![];
        let mut masks = vec![];
        for i in 0..=samples {
            for query in ["", "n", "ne", "new", "ne", "n"] {
                let start = Instant::now();
                panel.filter(Panel::query(&controls, Task::Idle, black_box(query)));
                let matched = start.elapsed();
                let start = Instant::now();
                black_box(panel.contents(&mut line, scale, 470.));
                if i != 0 {
                    masks.push(start.elapsed());
                    queries.push(matched);
                }
            }
        }
        report("match", queries);
        report("picker mask", masks);

        // The caret stays inside a single viewport. Moving it or editing
        // a separate command above this draft must not repaint the text.
        let mut draft = Input::default();
        draft.replace(&"abcdefgh".repeat(2048));
        line.layout(&draft, &mut frame);
        let mut cursor = vec![];
        for i in 0..samples {
            draft.place(draft.value().len() - i % 8, false);
            let start = Instant::now();
            line.layout(&draft, &mut frame);
            black_box((&line.mask, &frame));
            cursor.push(start.elapsed());
        }
        report("16 KiB draft caret", cursor);

        // Model arguments search identifiers and display names. Include
        // broad, narrow and empty results over the same public catalog.
        // Exclude parsing the fixed local configuration and dropping
        // the last panel from timing, just as for slash matching above.
        let home = tempfile::tempdir().unwrap();
        let models: Vec<_> = (0..2048)
            .map(|i| {
                serde_json::json!({
                    "id": format!("deployment-{i:04}"),
                    "name": format!("Lab assistant {i:04}"),
                })
            })
            .collect();
        let catalog = serde_json::json!({"providers": {"local": {
            "base_url": "http://127.0.0.1:9/v1", "models": models
        }}});
        std::fs::write(home.path().join("models.json"), catalog.to_string()).unwrap();
        let mut profiles = Controls::default();
        profiles.load(home.path()).unwrap();
        assert_eq!(profiles.profile_ids().len(), 2048);
        let mut catalog_queries = vec![];
        for i in 0..=samples {
            for query in [
                "model 1",
                "model 19",
                "model 199",
                "model 1999",
                "model 19999",
                "model lab",
            ] {
                let start = Instant::now();
                panel.filter(Panel::query(&profiles, Task::Idle, black_box(query)));
                black_box(&panel);
                if i != 0 {
                    catalog_queries.push(start.elapsed());
                }
            }
        }
        report("2048 models", catalog_queries);
    }

    #[test]
    fn duplex_requires_exact_consent_and_a_shared_speech_profile() -> Result<()> {
        let home = tempfile::tempdir()?;
        std::fs::write(
            home.path().join("models.json"),
            r#"{"providers":{"local":{
            "api":"qwen-realtime","base_url":"ws://localhost:1234/test",
            "models":[{"id":"call","input":["text","live_audio","live_video"],"output":["text","live_audio"]},
                {"id":"manual","input":["text","audio"],"output":["text","live_audio"]}]
        }}}"#,
        )?;
        std::fs::write(
            home.path().join("app.json"),
            r#"{"model":"local/call","speech":{"model":"local/call","voice":"Tina"}}"#,
        )?;
        let mut c = Controls::default();
        c.load(home.path())?;
        for (query, screen) in [("duplex", false), ("duplex --live-screen", true)] {
            assert_eq!(
                Panel::query(&c, Task::Idle, query).accept(),
                Some(Command::Duplex(screen))
            );
            assert_eq!(Panel::query(&c, Task::Running, query).accept(), None);
        }
        for query in [
            "dup",
            "duplex --live",
            "duplex screen",
            "duplex --live-screen hello",
        ] {
            let mut panel = Panel::query(&c, Task::Idle, query);
            panel.navigated = true;
            assert!(!matches!(panel.accept(), Some(Command::Duplex(_))));
        }
        c.app.speech.as_mut().unwrap().model = "local/manual".into();
        assert!(!matches!(
            Panel::query(&c, Task::Idle, "duplex").accept(),
            Some(Command::Duplex(_))
        ));
        c.select(&Setting::Model("local/manual".into()), None)?;
        assert!(c.duplex().is_none());
        Ok(())
    }

    #[test]
    fn live_screen_requires_a_full_instruction_and_an_idle_live_profile() -> Result<()> {
        let home = tempfile::tempdir()?;
        std::fs::write(
            home.path().join("models.json"),
            r#"{"providers":{"local":{
            "api":"qwen-realtime","base_url":"ws://localhost:1234/test",
            "models":[{"id":"live","input":["text","live_video"]},{"id":"still","input":["text","image","video"]}]
        }}}"#,
        )?;
        let mut c = Controls::default();
        c.load(home.path())?;
        c.select(&Setting::Model("local/live".into()), None)?;
        let partial = Panel::query(&c, Task::Idle, "liv");
        assert_eq!(partial.completion().as_deref(), Some("/live"));
        assert_eq!(partial.accept(), None);
        for query in ["liv go", "video", "video go"] {
            assert_eq!(Panel::query(&c, Task::Idle, query).accept(), None);
        }
        for query in ["live", "live   "] {
            assert_eq!(
                Panel::query(&c, Task::Idle, query).accept(),
                Some(Command::Live(String::new()))
            );
        }
        assert_eq!(
            Panel::query(&c, Task::Idle, "live  描述变化").accept(),
            Some(Command::Live("描述变化".into()))
        );
        assert_eq!(Panel::query(&c, Task::Running, "live go").accept(), None);
        c.select(&Setting::Model("local/still".into()), None)?;
        assert_eq!(Panel::query(&c, Task::Idle, "live go").accept(), None);
        Ok(())
    }

    #[test]
    fn help_completes_commands_without_inferring_commands_from_other_panels() {
        let mut c = Controls::default();
        c.app.pinned_session = Some("current".into());
        let mut help = Panel::help(&c, Task::Idle);
        help.selected = help.rows.iter().position(|i| i.label == "/rename").unwrap();
        assert_eq!(help.completion().as_deref(), Some("/rename "));
        assert_eq!(help.source, None);
        let unrelated = Panel::choices(
            "Recent",
            vec![Item::new("draft", Command::Rename(String::new()))],
        );
        assert_eq!(unrelated.completion(), None);
    }

    #[test]
    fn ranked_commands_preserve_catalog_order_and_action_identity() {
        let c = Controls::default();
        for task in [Task::Idle, Task::Running, Task::Stopping, Task::Stopped] {
            let all = Panel::help(&c, task);
            // Compare the displayed choices, including the translated
            // hints and actions, with a filter over the complete menu.
            // Exercise every prefix, as well as mixed case, infixes,
            // subsequences, equal ranks and an empty result.
            let prefixes = all.rows.iter().flat_map(|row| {
                let token = &row.label[1..];
                assert!(token.is_ascii());
                (1..=token.len()).map(move |end| &token[..end])
            });
            for text in prefixes.chain(["NE", "age", "tme", "unknown"]) {
                let lower = text.to_lowercase();
                let mut expected: Vec<_> = all
                    .rows
                    .iter()
                    .filter(|item| match_rank(&item.label[1..], &lower).is_some())
                    .collect();
                expected.sort_by_key(|item| {
                    let rank = match_rank(&item.label[1..], &lower).unwrap();
                    (rank, if rank == 1 { item.label.len() } else { 0 })
                });
                let filtered = Panel::commands(&c, task, text);
                assert_eq!(filtered.rows.len(), expected.len(), "/{text}");
                for (actual, old) in filtered.rows.iter().zip(expected) {
                    assert_eq!(actual.label, old.label);
                    assert_eq!(actual.hint, old.hint);
                    assert_eq!(actual.command, old.command);
                }
            }
        }
    }

    #[test]
    fn model_search_keeps_display_order_and_only_accepts_the_real_id() -> Result<()> {
        let home = tempfile::tempdir()?;
        let long = format!("{}-v2", "a".repeat(205));
        let catalog = serde_json::json!({"providers": {"local": {
            "base_url": "http://127.0.0.1:9/v1",
            "models": [
                {"id":"Aa", "name":"Quick 模型"},
                {"id":"Ba", "name":"Another QUICK"},
                {"id":"test-Aa", "name":"İstanbul"},
                {"id":"test-B", "name":"test-Aa"},
                {"id":"quick", "name":"Fast"},
                {"id":long, "name":"Wide"}
            ]
        }}});
        std::fs::write(home.path().join("models.json"), catalog.to_string())?;
        let mut c = Controls::default();
        c.load(home.path())?;
        c.select(&Setting::Model("local/Ba".into()), None)?;
        let all = Panel::models(&c);
        // Compare against filtering the materialized menu, including
        // stable ties and a name that is also a different model ID.
        for arg in [
            "Q", "quick", "Aa", "test-Aa", "模型", "İST", "llB", "local/Ba", "missing",
        ] {
            let lower = arg.to_lowercase();
            let mut expected: Vec<_> = all
                .rows
                .iter()
                .filter(|item| {
                    match_rank(&item.label.to_lowercase(), &lower).is_some()
                        || item.hint.to_lowercase().contains(&lower)
                })
                .collect();
            expected
                .sort_by_key(|item| match_rank(&item.label.to_lowercase(), &lower).unwrap_or(4));
            let filtered = Panel::query(&c, Task::Idle, &format!("model {arg}"));
            assert_eq!(filtered.rows.len(), expected.len(), "{arg}");
            for (actual, old) in filtered.rows.iter().zip(expected) {
                assert_eq!(actual.label, old.label);
                assert_eq!(actual.hint, old.hint);
                assert_eq!(actual.checked, old.checked);
                assert_eq!(actual.command, old.command);
            }
        }
        let selected = Panel::query(&c, Task::Idle, "model local/Ba");
        assert_eq!(
            selected.accept(),
            Some(Command::Apply(Setting::Model("local/Ba".into()), true))
        );
        let mut short = Panel::query(&c, Task::Idle, "model wide");
        assert!(short.accept().is_none());
        assert_eq!(short.rows[0].label.len(), 200);
        short.select(0, true);
        assert_eq!(
            short.accept(),
            Some(Command::Apply(
                Setting::Model(format!("local/{long}")),
                true
            ))
        );
        let empty = Controls::default();
        assert!(
            Panel::query(&empty, Task::Idle, "model nope")
                .rows
                .is_empty()
        );
        assert_eq!(
            Panel::query(&empty, Task::Idle, "model pro")
                .completion()
                .as_deref(),
            Some("/providers")
        );
        Ok(())
    }

    #[test]
    fn incomplete_names_never_trigger_exit_or_task_changes() {
        let c = Controls::default();
        let p = |s| Panel::query(&c, Task::Running, s);
        assert_eq!(p("q").completion().as_deref(), Some("/quit"));
        assert_eq!(p("q").accept(), None);
        let mut hovered = p("q");
        hovered.select(0, false);
        assert_eq!(hovered.accept(), None);
        hovered.select(0, true);
        assert_eq!(hovered.accept(), Some(Command::Quit));
        assert_eq!(p("quit").accept(), Some(Command::Quit));
        assert_eq!(p("stop now").accept(), None);
        assert_eq!(p("stop").accept(), Some(Command::Stop));
        assert_eq!(p("unknown").accept(), None);
        assert_eq!(p("effort high").accept(), None);
    }

    #[test]
    fn rename_requires_a_pin_and_keeps_the_typed_title_during_a_task() {
        let mut c = Controls::default();
        let query = |c: &Controls, s| Panel::query(c, Task::Running, s).accept();
        assert_eq!(query(&c, "rename Part Two"), None);
        c.app.pinned_session = Some("606fe343-d040-4b2c-92d6-7d7601ae5cb1".into());
        assert_eq!(query(&c, "rename"), Some(Command::Rename(String::new())));
        assert_eq!(
            query(&c, "rename Part Two 预算"),
            Some(Command::Rename("Part Two 预算".into()))
        );
        assert_eq!(query(&c, &format!("rename {}", "a".repeat(81))), None);
    }

    #[test]
    fn session_commands_never_guess_ids_or_continue_a_stopped_task() {
        let c = Controls::default();
        let id = "606fe343-d040-4b2c-92d6-7d7601ae5cb1";
        for name in ["resume", "pin"] {
            let query = |s: &str| Panel::query(&c, Task::Stopped, s).accept();
            assert_eq!(query(name), Some(Command::Sessions));
            assert_eq!(
                query(&format!("{name} {id}")),
                Some(Command::Pin(id.into()))
            );
            assert_eq!(query(&format!("{name} ../bad")), None);
            assert_eq!(query(&format!("{name} {}", &id[..8])), None);
            assert_eq!(
                Panel::query(&c, Task::Running, &format!("{name} {id}")).accept(),
                None
            );
        }
        assert_eq!(
            Panel::query(&c, Task::Stopped, "continue").accept(),
            Some(Command::Continue)
        );
        assert_eq!(
            Panel::query(&c, Task::Stopped, "retry").accept(),
            Some(Command::Continue)
        );
        assert_eq!(Panel::query(&c, Task::Running, "retry").accept(), None);
        assert_eq!(Panel::query(&c, Task::Running, "stop typo").accept(), None);
        for task in [Task::Idle, Task::Running, Task::Stopping, Task::Stopped] {
            assert_eq!(
                Panel::query(&c, task, "tasks").accept(),
                Some(Command::Tasks)
            );
            assert_eq!(
                Panel::query(&c, task, &format!("stop {id}")).accept(),
                Some(Command::StopTask(id.into()))
            );
            assert_eq!(Panel::query(&c, task, "stop bad").accept(), None);
        }
        assert_eq!(
            Panel::query(&c, Task::Running, &format!("stop {id}")).accept(),
            Some(Command::StopTask(id.to_owned()))
        );
        assert_eq!(
            Panel::query(&c, Task::Running, "compact keep the file paths").accept(),
            Some(Command::Compact(Some("keep the file paths".into())))
        );
        assert_eq!(
            Panel::query(&c, Task::Idle, "compact").accept(),
            Some(Command::Compact(None))
        );
        assert_eq!(
            Panel::query(&c, Task::Idle, &format!("compact {}", "a".repeat(4097))).accept(),
            None
        );
        assert_eq!(
            Panel::query(&c, Task::Idle, "new").accept(),
            Some(Command::New)
        );
        assert_eq!(Panel::query(&c, Task::Running, "new").accept(), None);
        for command in ["new", "stop", "continue", "resume", "pin"] {
            assert_eq!(Panel::query(&c, Task::Stopping, command).accept(), None);
        }
        assert_eq!(
            Panel::query(&c, Task::Stopping, &format!("pin {id}")).accept(),
            None
        );
    }

    #[test]
    fn busy_session_commands_explain_the_wait_without_queuing_a_switch() {
        let mut c = Controls::default();
        for chinese in [true, false] {
            c.chinese = chinese;
            for name in ["new", "resume", "pin"] {
                let running = Panel::query(&c, Task::Running, name);
                assert!(running.title.contains("/stop"));
                let stopping = Panel::query(&c, Task::Stopping, name);
                assert!(stopping.title.contains("Enter"));
                for mut panel in [running, stopping] {
                    assert_eq!(panel.source.as_deref(), Some(name));
                    assert_eq!(panel.expires, None);
                    panel.step(true);
                    assert_eq!(panel.completion(), None);
                    assert_eq!(panel.accept(), None);
                }
                for task in [Task::Idle, Task::Stopped] {
                    let ready = Panel::query(&c, task, name);
                    assert_eq!(
                        ready.accept(),
                        Some(if name == "new" {
                            Command::New
                        } else {
                            Command::Sessions
                        })
                    );
                }
            }
        }
        assert!(
            !Panel::query(&c, Task::Running, "newest")
                .title
                .contains("/stop")
        );
        c.finishing_session = true;
        let after_release = |query| Panel::query(&c, Task::Stopped, query);
        assert_eq!(after_release("new").accept(), None);
        assert_eq!(
            after_release("pin 606fe343-d040-4b2c-92d6-7d7601ae5cb1").accept(),
            None
        );
        assert!(!after_release("").rows.iter().any(|i| i.label == "/new"));
        assert_eq!(after_release("continue").accept(), Some(Command::Continue));
        // The tray has an independent conversation submenu. Its actions
        // must follow the same lease even while the editor is hidden.
        for finishing in [true, false] {
            c.finishing_session = finishing;
            let menu = c.menu(Task::Stopped, false);
            let actions = menu.items.iter().flat_map(|i| &i.children);
            assert_eq!(
                actions
                    .filter(|i| matches!(i.command, Some(Command::New | Command::Sessions)))
                    .count(),
                if finishing { 0 } else { 2 }
            );
        }
    }

    #[test]
    fn filtering_before_a_paint_replaces_the_action_and_cancels_old_gestures() {
        let c = Controls::default();
        let mut panel = Panel::query(&c, Task::Idle, "");
        panel.step(true);
        panel.point([55, (TOP + ROW * 1.5) as i32], 1.);
        assert!(!panel.click(true, 1.));
        assert!(panel.pressed.is_some());
        for token in ["n", "ne", "new"] {
            panel.filter(Panel::query(&c, Task::Idle, token));
            assert!(panel.pressed.is_none() && panel.last_pointer.is_none());
            assert!(!panel.navigated);
            assert_eq!(panel.source.as_deref(), Some(token));
            assert_eq!(panel.accept(), (token == "new").then_some(Command::New));
        }
        panel.point([55, (TOP + ROW * 0.5) as i32], 1.);
        assert!(!panel.click(false, 1.));
        panel.filter(Panel::query(&c, Task::Idle, "ne"));
        assert_eq!(panel.accept(), None);
        assert_eq!(panel.completion().as_deref(), Some("/new"));
    }

    #[test]
    fn mapping_under_the_pointer_keeps_the_keyboard_choice_until_motion() {
        let mut panel = Controls::default().settings(false);
        let at = [95, (TOP + 1.5 * ROW) as i32];
        panel.last_pointer = Some(at);
        panel.point(at, 1.);
        assert_eq!(panel.pointed, Some(1));
        assert_eq!(panel.selected, 0);
        panel.step(true);
        panel.step(true);
        panel.point(at, 1.);
        assert_eq!(panel.accept(), Some(Command::Microphones));
        panel.point([at[0] + 1, at[1]], 1.);
        assert_eq!(panel.accept(), Some(Command::Shortcuts));
    }

    #[test]
    fn report_updates_preserve_scrolling_and_cannot_follow_the_user_to_another_page() {
        use crate::reports::Report;
        let mut page = long_picker();
        page.report = Some(Report::Usage);
        page.step(false);
        let selected = page.selected;
        let offset = page.offset;
        assert!(offset > 0.);
        let mut newer = long_picker();
        newer.report = Some(Report::Usage);
        newer.rows[selected].hint = "1234".into();
        assert!(page.refresh_report(newer));
        assert_eq!(page.selected, selected);
        assert_eq!(page.offset, offset);
        assert_eq!(page.selected_item().unwrap().hint, "1234");
        let mut closed = Panel::notice("Another operation");
        assert!(!closed.refresh_report(page));
        assert_eq!(closed.title, "Another operation");
    }

    fn long_picker() -> Panel {
        Panel::choices(
            "Microphones",
            (0..60)
                .map(|i| {
                    Item::new(
                        format!("Desk {i}"),
                        Command::Apply(Setting::Model(i.to_string()), true),
                    )
                })
                .collect(),
        )
    }

    #[test]
    fn short_inline_menus_reveal_the_last_command_and_keep_it_on_resize() {
        let mut panel = long_picker();
        for (height, rows) in [(800., 7), (480., 2), (320., 1), (1200., VISIBLE)] {
            panel.fit_rows((height - crate::placement::HEIGHT) * 0.5 - 20.);
            assert_eq!(panel.visible(), rows);
            panel.scroll(ROW * 0.5, Travel::Pointer);
            panel.scroll(panel.limit(), Travel::Pointer);
            let last = [25, (TOP + panel.body() - 1.) as i32];
            assert_eq!(panel.hit(last, 1.), Some(panel.rows.len() - 1));
            panel.select(panel.rows.len() - 1, true);
            assert_eq!(
                panel.accept(),
                Some(Command::Apply(Setting::Model("59".into()), true))
            );
        }
    }

    #[test]
    fn ultrahand_switch_inherits_and_only_saves_the_requested_preference() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        std::fs::write(home.join("config.json"), r#"{"agent":{"ultrahand":true}}"#)?;
        let app = home.join("app.jsonc");
        std::fs::write(&app, "{ // retain\n \"efforts\":{\"lab/a\":\"max\"}\n}")?;
        let mut c = Controls::default();
        c.load(home)?;
        assert!(c.ultrahand());
        let panel = Panel::query(&c, Task::Idle, "ultrahand");
        assert_eq!(
            panel.accept(),
            Some(Command::Apply(Setting::Ultrahand(false), true))
        );
        assert!(panel.temporary_choice());
        assert_eq!(
            Panel::query(&c, Task::Idle, "ultrahand on").accept(),
            Some(Command::Apply(Setting::Ultrahand(true), true))
        );
        assert!(
            Panel::query(&c, Task::Idle, "ultrahand invalid")
                .accept()
                .is_none()
        );
        Setting::Ultrahand(false).save(home)?;
        c.load(home)?;
        assert!(!c.ultrahand());
        assert_eq!(c.app.efforts["lab/a"].as_deref(), Some("max"));
        assert!(std::fs::read_to_string(app)?.contains("// retain"));
        Ok(())
    }

    #[test]
    fn persistent_switch_follows_the_profile_and_keeps_ordinary_levels() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        std::fs::write(
            home.join("models.json"),
            r#"{"providers":{"lab":{
            "api":"openai-responses","base_url":"http://127.0.0.1:8000/v1",
            "models":[{"id":"a","supports_persistent":true,"efforts":["low","max"]},
                      {"id":"b","efforts":["low"]}]
        }}}"#,
        )?;
        std::fs::write(
            home.join("config.json"),
            r#"{"agent":{"model":"lab/a","persistent":true,"ultrahand":true}}"#,
        )?;
        let app = home.join("app.jsonc");
        std::fs::write(&app, "{ // keep this\n \"efforts\":{\"lab/a\":\"max\"}\n}")?;
        let mut c = Controls::default();
        c.load(home)?;
        let offered = |c: &Controls| {
            let visible = c
                .commands(Task::Idle)
                .any(|(name, _, _)| name == "persistent");
            let setting = c
                .settings(false)
                .rows
                .iter()
                .any(|i| matches!(i.command, Some(Command::Apply(Setting::Persistent(..), _))));
            assert_eq!(visible, setting);
            visible
        };
        assert!(offered(&c) && c.persistent());
        assert_eq!(c.effective_effort(), Some("max"));
        let panel = Panel::query(&c, Task::Idle, "persistent");
        assert_eq!(
            panel.accept(),
            Some(Command::Apply(
                Setting::Persistent("lab/a".into(), false),
                true
            ))
        );
        assert!(panel.temporary_choice());
        assert_eq!(
            Panel::query(&c, Task::Idle, "persistent on").accept(),
            Some(Command::Apply(
                Setting::Persistent("lab/a".into(), true),
                true
            ))
        );
        assert!(
            Panel::query(&c, Task::Idle, "persistent bad")
                .accept()
                .is_none()
        );
        c.select(&Setting::Model("lab/b".into()), None)?;
        assert!(!offered(&c) && !c.persistent() && c.ultrahand());
        assert!(
            Panel::query(&c, Task::Idle, "persistent on")
                .accept()
                .is_none()
        );
        c.select(&Setting::Model("lab/a".into()), None)?;
        assert!(offered(&c) && c.persistent());
        Setting::Persistent("lab/a".into(), false).save(home)?;
        c.load(home)?;
        assert!(!c.persistent() && c.ultrahand());
        assert_eq!(c.effective_effort(), Some("max"));
        assert!(std::fs::read_to_string(app)?.contains("// keep this"));
        Ok(())
    }

    #[test]
    fn wayland_settings_only_offer_available_actions() {
        let panel = Controls::default().settings(true);
        assert_eq!(panel.rows.len(), 11);
        assert_eq!(
            panel.rows[9].command,
            Some(Command::Apply(Setting::Ultrahand(true), true))
        );
        assert_eq!(panel.rows[10].command, Some(Command::Providers));
        for (row, setting) in panel.rows[6..9].iter().zip([
            Setting::TrafficLights(!cfg!(target_os = "macos")),
            Setting::UniformText(true),
            Setting::FrostedGlass(true),
        ]) {
            assert_eq!(row.command, Some(Command::Apply(setting, true)));
        }
        assert_eq!(panel.accept(), Some(Command::Microphones));
        assert_eq!(panel.rows[1].command, Some(Command::UserVoice));
        assert_eq!(
            panel.rows[2].command,
            Some(Command::Apply(Setting::GlassAnnotations(false), true))
        );
        assert_eq!(
            panel.rows[3].command,
            Some(Command::Apply(Setting::KeepOpenAfterSend(true), true))
        );
        assert_eq!(
            panel.rows[4].command,
            Some(Command::Apply(Setting::AutoRecordNextTurn(true), true))
        );
        assert_eq!(
            panel.rows[5].command,
            Some(Command::Apply(Setting::SmoothPointer(false), true))
        );
    }

    #[test]
    fn settings_group_every_binding_once_and_keep_the_direct_command() {
        use crate::wake::Shortcut;
        let mut c = Controls::default();
        for chinese in [true, false] {
            c.chinese = chinese;
            let root = c.settings(false);
            assert!(
                !root
                    .rows
                    .iter()
                    .any(|r| matches!(r.command, Some(Command::Capture(..))))
            );
            let links: Vec<_> = root
                .rows
                .iter()
                .filter(|r| r.command == Some(Command::Shortcuts))
                .collect();
            assert_eq!(links.len(), 1);
            assert_eq!(links[0].hint, "›");
            let list = c.shortcuts();
            assert!(list.is_submenu() && list.capture.is_none());
            assert_eq!(list.rows.len(), Shortcut::ALL.len());
            for kind in Shortcut::ALL {
                let target = Command::Capture(kind, None);
                let row = list
                    .rows
                    .iter()
                    .find(|r| r.command.as_ref() == Some(&target))
                    .unwrap();
                let expected = c
                    .app
                    .shortcut(kind)
                    .map_or_else(|| c.tr("关闭", "Off").into(), |binding| binding.label());
                assert_eq!(row.hint, expected);
            }
            for task in [Task::Idle, Task::Stopped, Task::Running] {
                assert_eq!(
                    Panel::query(&c, task, "settings").accept(),
                    Some(Command::Settings)
                );
                assert_eq!(
                    Panel::query(&c, task, "shortcuts").accept(),
                    (!crate::wayland()).then_some(Command::Shortcuts)
                );
                let tray = c.menu(task, true);
                assert_eq!(
                    tray.items
                        .iter()
                        .filter(|i| i.command == Some(Command::Settings))
                        .count(),
                    1
                );
                assert!(
                    !tray
                        .items
                        .iter()
                        .any(|i| i.command == Some(Command::Shortcuts))
                );
            }
        }
    }

    #[test]
    fn shortcut_back_restores_a_scrolled_selection_and_discards_the_candidate() {
        use crate::wake::Shortcut;
        let c = Controls::default();
        let editing = c.shortcut_editor(Shortcut::Snip, Some("ctrl+k".parse().unwrap()));
        assert!(editing.is_submenu());
        let mut list = editing.settings_parent(&c);
        assert_eq!(list.accept(), Some(Command::Capture(Shortcut::Snip, None)));
        assert_eq!(list.selected_item().unwrap().hint, c.tr("关闭", "Off"));
        assert!(list.offset > 0.);
        // Moving away before release must neither go back nor edit a row.
        list.point([60, 40], 1.5);
        assert!(!list.click(true, 1.5));
        list.point([160, 40], 1.5);
        assert!(!list.click(false, 1.5));
        assert_eq!(list.take_header_click(), None);
        list.point([60, 40], 1.5);
        assert!(!list.click(true, 1.5));
        assert!(list.click(false, 1.5));
        assert_eq!(list.take_header_click(), Some(Command::SettingsBack));
        let parent = list.settings_parent(&c);
        assert!(!parent.is_submenu());
        if !crate::wayland() {
            assert_eq!(parent.accept(), Some(Command::Shortcuts));
        }
    }

    #[test]
    fn detents_glide_without_wrapping_or_changing_the_checked_item() {
        let mut p = long_picker();
        p.rows[0].checked = Some(true);
        let start = Instant::now();
        let detent = |dy| MouseScrollDelta::LineDelta(0., dy);
        p.wheel(detent(2.), 2., start);
        assert!(p.motion.is_none());
        p.wheel(detent(-2.), 2., start);
        p.wheel(detent(-1.), 2., start);
        p.advance(start + Duration::from_millis(25));
        assert!(p.offset > 0. && p.offset < 3. * ROW);
        p.advance(start + Duration::from_millis(160));
        assert_eq!(p.offset, 3. * ROW);
        assert!(p.motion.is_none() && !p.navigated);
        p.wheel(detent(-100.), 2., start);
        p.advance(start + Duration::from_millis(160));
        assert_eq!(p.offset, p.limit());
        assert_eq!(p.rows[0].checked, Some(true));
        p.wheel(detent(-1.), 2., start);
        assert!(p.motion.is_none());
    }

    #[test]
    fn slash_suggestions_slide_one_row_and_keep_the_keyboard_choice() {
        let mut c = Controls::default();
        c.available = true;
        let mut p = Panel::query(&c, Task::Idle, "");
        let mut line = Line::new(600, 1.);
        p.contents(&mut line, 1., 400.);
        let at = [80, (TOP + ROW * 2.5) as i32];
        p.last_pointer = Some(at);
        p.point(at, 1.);
        for _ in 1..VISIBLE {
            p.step(true);
        }
        assert_eq!(p.offset, 0.);
        assert!(p.motion.is_none());
        p.step(true);
        let start = p.motion.as_ref().unwrap().start;
        let next = p.rows[VISIBLE].command.clone();
        assert_eq!(p.accept(), next);
        p.advance(start + Duration::from_millis(30));
        assert!(p.offset > 0. && p.offset < ROW);
        p.point(at, 1.);
        assert_eq!(p.accept(), next);
        p.advance(start + Duration::from_millis(160));
        assert_eq!(p.offset, ROW);
        assert_eq!(p.pointed, Some(3));
        assert_eq!(p.accept(), next);
        p.step(false);
        assert_eq!(p.offset, ROW);
        assert!(p.motion.is_none());
        // A click without a preceding motion still targets the visible row.
        assert!(!p.click(true, 1.));
        assert!(p.click(false, 1.));
        assert_eq!(p.accept(), p.rows[3].command);
    }

    #[test]
    fn key_repeats_override_wheel_motion_and_wrap_without_sweeping_the_catalog() {
        let mut p = long_picker();
        p.step(false);
        assert_eq!(p.offset, p.limit());
        assert!(p.motion.is_none());
        p.step(true);
        assert_eq!(p.offset, 0.);
        assert!(p.motion.is_none());
        for _ in 1..VISIBLE {
            p.step(true);
        }
        p.wheel(MouseScrollDelta::LineDelta(0., -2.), 1., Instant::now());
        p.step(true);
        assert_eq!(
            p.accept(),
            Some(Command::Apply(Setting::Model(VISIBLE.to_string()), true))
        );
        p.step(true);
        p.step(true);
        let m = p.motion.as_ref().unwrap();
        assert_eq!(m.to, 3. * ROW);
        p.advance(m.start + Duration::from_millis(160));
        assert_eq!(p.offset, 3. * ROW);
        assert_eq!(
            p.accept(),
            Some(Command::Apply(
                Setting::Model((VISIBLE + 2).to_string()),
                true
            ))
        );
    }

    #[test]
    fn moving_the_pointer_takes_over_an_upward_keyboard_glide() {
        let mut p = long_picker();
        p.step(false);
        for _ in 0..VISIBLE + 2 {
            p.step(false);
        }
        // The selection can precede even the title until the next draw.
        // Keep the command highlight outside the list's clipping edge.
        assert!(p.highlight() < 0. && -p.highlight() < TOP);
        let start = p.motion.as_ref().unwrap().start;
        p.advance(start + Duration::from_millis(20));
        let at = [80, (TOP + 2.5 * ROW) as i32];
        let item = p.hit(at, 1.).unwrap();
        p.point(at, 1.);
        assert!(p.motion.is_none());
        p.advance(start + Duration::from_millis(160));
        assert_eq!(p.selected, item);
        assert_eq!(p.hit(at, 1.), Some(item));
    }

    #[test]
    fn parked_audio_keeps_the_command_and_caret_in_the_text_editor() {
        use crate::{audio::State, input::Voice, render::Frame};
        let controls = Controls::default();
        let mut line = Line::new(624, 1.);
        let mut frame = Frame {
            scale: 1.,
            ..Frame::default()
        };
        for voice in [Voice::Native, Voice::Dictation] {
            let mut input = Input::default();
            input.set_voice(voice);
            assert!(input.inline_commands());
            assert!(input.toggle_voice());
            input.set_voice_seconds(7);
            assert!(!input.inline_commands());
            assert!(input.toggle_voice());
            assert_eq!(input.device_state(), State::Paused);
            assert!(input.inline_commands());

            // The same glyphs and caret as a fresh text editor, with only
            // the heading and matching rows in the separate popup.
            input.replace("/settings");
            line.layout(&input, &mut frame);
            let mut plain = Input::default();
            plain.replace("/settings");
            let mut reference = Frame {
                scale: 1.,
                ..Frame::default()
            };
            let mask = line.mask.clone();
            line.layout(&plain, &mut reference);
            assert_eq!(frame.caret, reference.caret);
            assert_eq!(mask, line.mask);
            let panel = Panel::query(&controls, input.task, input.command().unwrap());
            assert!(matches!(panel.caption, Caption::Heading));
            assert_eq!(panel.accept(), Some(Command::Settings));
            input.set_command("");
            assert!(input.toggle_voice());
            assert_eq!(input.recording(), State::Paused);
            if voice == Voice::Native {
                assert_eq!(input.voice_seconds(), Some(7));
            }
        }
    }

    #[test]
    fn unchanged_pixels_never_reuse_the_previous_command_or_a_different_highlight() {
        let controls = Controls::default();
        let mut line = Line::new(936, 1.5);
        let mut lower = Panel::query(&controls, Task::Idle, "new");
        assert_eq!(lower.accept(), Some(Command::New));
        let first = lower.contents(&mut line, 1.5, 470.);
        let size = winit::dpi::PhysicalSize::new(first.width, first.height);
        let mut frame = crate::render::Frame {
            scale: 1.5,
            info: first.info,
            gesture: lower.gesture(),
            ..Default::default()
        };
        // The list is case insensitive. Enter on a spelling that only
        // matches after folding must still complete the literal first.
        let mut next = Panel::query(&controls, Task::Idle, "NEW");
        let second = next.contents(&mut line, 1.5, 470.);
        assert!(!next.same_view(&frame, size, &second));
        next.uploaded = first.mask;
        next.uploaded.extend([1, 2, 3]);
        assert!(next.same_view(&frame, size, &second));
        assert_eq!(next.accept(), None);
        assert_eq!(next.completion().as_deref(), Some("/new"));

        let shorter = winit::dpi::PhysicalSize::new(size.width, size.height - 1);
        assert!(!next.same_view(&frame, shorter, &second));
        frame.gesture[1] += 1.;
        assert!(!next.same_view(&frame, size, &second));
        frame.gesture = lower.gesture();
        frame.info[1] -= ROW;
        assert!(!next.same_view(&frame, size, &second));
        frame.info = first.info;
        next.uploaded[0] ^= 1;
        assert!(!next.same_view(&frame, size, &second));
    }

    #[test]
    fn cached_command_labels_match_fresh_layout_after_filter_scale_and_width_changes() {
        let mut line = Line::new(936, 1.5);
        let mut controls = Controls::default();
        let mut panel = Panel::default();
        for (scale, width, chinese) in [(1.5, 470., false), (1.25, 360., true), (1., 470., true)] {
            controls.chinese = chinese;
            for query in ["", "n", "ne", "new", "neww", "n", ""] {
                let make = || {
                    let mut next = Panel::query(&controls, Task::Idle, query);
                    if let Some(first) = next.rows.first_mut() {
                        first.checked = Some(query.is_empty());
                    }
                    next
                };
                panel.filter(make());
                let cached = panel.contents(&mut line, scale, width);
                assert!(panel.ink.is_none(), "initial display built a scroll atlas");
                let mut reference = make();
                reference.source = None;
                let fresh = reference.contents(&mut line, scale, width);
                assert!(cached.mask == fresh.mask, "{scale} /{query}");
                if panel.rows.len() > VISIBLE {
                    assert!(panel.gutter([((width - 5.) * scale) as i32, 100], scale));
                    let atlas = panel.raster(&mut line);
                    let (y, _, body) = atlas.body();
                    let start = (y * cached.width) as usize;
                    assert!(cached.mask[start..start + body.len()] == *body);
                }
            }
        }
    }

    #[test]
    fn spoken_command_caret_stays_fixed_as_candidates_filter_and_scroll() {
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            let mut line = Line::new(600, scale);
            let mut footer = None;
            for count in [0, 1, 4, VISIBLE, 60] {
                let mut panel = long_picker();
                panel.rows.truncate(count);
                panel.caption = Caption::Input;
                panel.title = "/m│".into();
                let view = panel.contents(&mut line, scale, 400.);
                let tail = (TOP * scale).round() as usize * view.width as usize;
                let ink = &view.mask[view.mask.len() - tail..];
                assert!(ink.iter().any(|&a| a != 0));
                assert_eq!(footer.get_or_insert_with(|| ink.to_vec()), ink);
                let at = |y: f32| [40, (y * scale).round() as i32];
                let end = view.height as f32 / scale;
                assert_eq!(panel.hit(at(end - 22.), scale), None);
                if count > 0 {
                    let first = BOTTOM + ROW * 0.5;
                    assert_eq!(panel.hit(at(first), scale), Some(0));
                    assert_eq!(-panel.highlight(), first);
                }
                if count > VISIBLE {
                    panel.scroll(panel.limit(), Travel::Pointer);
                    let scrolled = panel.contents(&mut line, scale, 400.);
                    assert_eq!(&scrolled.mask[scrolled.mask.len() - tail..], ink);
                    assert_eq!(panel.hit(at(end - TOP - 4.), scale), Some(count - 1));
                }
                // Inline surfaces grow downwards. Reserve their row slots
                // so the compositor never moves the editor as we filter.
                panel.fixed_height = true;
                let fixed = panel.contents(&mut line, scale, 400.);
                assert_eq!(fixed.height, (MAX_HEIGHT * scale).round() as u32);
                assert_eq!(&fixed.mask[fixed.mask.len() - tail..], ink);
            }
        }
    }

    #[test]
    fn scaled_pixel_scroll_clips_the_body_and_retargets_a_stationary_pointer() {
        use winit::dpi::PhysicalPosition;
        let mut p = long_picker();
        let scale = 1.25;
        let mut line = Line::new(600, scale);
        let content = p.contents(&mut line, scale, 400.);
        assert_eq!(content.height, (MAX_HEIGHT * scale) as u32);
        let at = [60, 85];
        p.point(at, scale);
        assert_eq!(p.pointed, Some(0));
        assert!(!p.click(true, scale));
        let delta = MouseScrollDelta::PixelDelta(PhysicalPosition::new(0., -18.));
        p.wheel(delta, scale, Instant::now());
        assert!((p.offset - 14.4).abs() < 0.001);
        assert_eq!(p.pointed, Some(1));
        assert!(!p.click(false, scale));
        assert!(!p.click(true, scale));
        assert!(p.click(false, scale));
        assert_eq!(
            p.accept(),
            Some(Command::Apply(Setting::Model("1".into()), true))
        );
        let scrolled = p.contents(&mut line, scale, 400.);
        let (y, h, _) = p.ink.as_ref().unwrap().body();
        let top = (y * content.width) as usize;
        let bottom = ((y + h) * content.width) as usize;
        let dy = 18 * content.width as usize;
        assert_eq!(content.mask[..top], scrolled.mask[..top]);
        assert_eq!(
            content.mask[top + dy..bottom],
            scrolled.mask[top..bottom - dy]
        );
        assert_eq!(content.mask[bottom..], scrolled.mask[bottom..]);
        assert_eq!(p.hit([60, 54], scale), None);
        assert_eq!(p.hit([60, 55], scale), Some(0));
        assert_eq!(p.hit([60, 522], scale), Some(11));
        assert_eq!(p.hit([60, 523], scale), None);
        // Gutter presses and thumb drags never invoke the row underneath.
        p.point([484, 80], scale);
        assert!(!p.click(true, scale));
        p.point([484, 520], scale);
        assert_eq!(p.offset, p.limit());
        assert!(!p.click(false, scale));
        let end = p.contents(&mut line, scale, 400.);
        assert_eq!(content.mask[..top], end.mask[..top]);
        assert_eq!(p.hit([60, 522], scale), Some(59));
        assert!(p.ink.as_ref().unwrap().labels.height < content.height * 2);
    }

    #[test]
    fn microphone_picker_reveals_exact_ids_and_handles_disconnects() {
        use crate::audio::{Device, Inputs};
        use crate::settings::Setting;
        let saved = |id| Some(Command::Apply(Setting::Microphone(id), true));
        let mut c = Controls::default();
        let catalog = || Inputs {
            default: Some("02".into()),
            devices: (0..14)
                .rev()
                .map(|i| Device {
                    id: format!("{i:02}"),
                    name: "USB\nMic".into(),
                })
                .collect(),
        };
        let mut panel = c.microphones(Ok(catalog()));
        assert!(panel.settings && panel.capture.is_none());
        assert_eq!(panel.accept(), saved(None));
        assert_eq!(panel.selected_item().unwrap().hint, "3   USB Mic");
        panel.step(true);
        assert_eq!(panel.selected_item().unwrap().label, "1   USB Mic");
        assert_eq!(panel.accept(), saved(Some("00".into())));
        c.app.microphone = Some("13".into());
        let mut panel = c.microphones(Ok(catalog()));
        assert_eq!(panel.offset, panel.limit());
        assert_eq!(panel.accept(), saved(c.app.microphone.clone()));
        assert_eq!(
            panel
                .rows
                .iter()
                .filter(|item| item.checked == Some(true))
                .count(),
            1
        );
        panel.step(true);
        assert_eq!(panel.accept(), Some(Command::Microphones));
        c.chinese = true;
        let mut offline = c.microphones(Ok(Inputs::default()));
        assert_eq!(offline.accept(), None);
        assert!(offline.selected_item().unwrap().label.contains("不可用"));
        offline.step(false);
        assert_eq!(offline.accept(), saved(None));
        assert_eq!(c.app.microphone.as_deref(), Some("13"));
    }

    #[test]
    fn microphones_are_accessible_from_the_editor_and_tray_without_voice_support() {
        let mut c = Controls::default();
        c.available = true;
        for task in [Task::Idle, Task::Stopped, Task::Running] {
            assert_eq!(
                Panel::query(&c, task, "mic").accept(),
                Some(Command::Microphones)
            );
            assert_eq!(Panel::query(&c, task, "mi").accept(), None);
            let root = c.menu(task, true);
            assert!(root.items.len() <= VISIBLE);
            assert!(
                root.items
                    .iter()
                    .any(|item| item.command == Some(Command::Microphones))
            );
            let mut settings = c.settings(false);
            settings.step(true);
            assert_eq!(settings.accept(), Some(Command::Shortcuts));
            settings.step(true);
            assert_eq!(settings.accept(), Some(Command::Microphones));
        }
    }

    #[test]
    fn attachments_and_ime_never_become_commands() {
        let mut input = Input::default();
        input.replace("/quit");
        assert_eq!(input.command(), Some("quit"));
        input.pending = "中".into();
        assert!(input.command().is_none());
        input.pending.clear();
        // Adding a file cannot silently turn an active /quit into
        // guidance. With the file already in a draft, typing /quit
        // before it must be ordinary text and survive menu cleanup.
        assert!(!input.attach("notice.pdf".into()));
        assert_eq!(input.command(), Some("quit"));
        let mut draft = Input::default();
        assert!(draft.attach("notice.pdf".into()));
        draft.place(0, false);
        draft.replace("/quit");
        assert!(draft.command().is_none());
        draft.set_command("");
        assert_eq!(draft.files.len(), 1);
        draft.undo();
        assert_eq!(draft.files.len(), 1);
        input.set_command("/model x\u{1a}y");
        assert_eq!(input.command(), Some("quit"));
        input.set_command("//home");
        assert!(input.command().is_none());
    }

    #[test]
    fn pasted_result_paths_remain_text_and_model_ids_remain_arguments() {
        let mut input = Input::default();
        input.insert_plain("/tmp/workspace/report 1.txt");
        assert!(input.command().is_none());
        input.undo();
        input.replace("/model provider/model");
        assert_eq!(input.command(), Some("model provider/model"));
    }
}
