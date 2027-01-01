//! File queries and commands over a voice strip or an existing draft edit
//! a separate line. An empty text editor takes over a pending command.
use crate::{
    App, Preview,
    controls::{Command, Controls, Item, LIVE_COMMAND, clean},
    input::{Input, Task},
    palette::{Caption, Panel},
};
use anyhow::{Context, Result};
use cyberhand_computer_use::session::Session;
use std::{
    collections::VecDeque,
    path::{MAIN_SEPARATOR, Path, PathBuf},
    thread,
    time::Instant,
};
use winit::event_loop::ActiveEventLoop;

#[derive(Default)]
pub struct Picker {
    pub line: Option<Input>,
    // At most one directory scan can run. A changed query supersedes the
    // result, without spawning an unbounded queue on a slow volume.
    worker: Option<thread::JoinHandle<(String, Result<Vec<Item>>)>>,
    requested: Option<String>,
}

impl Picker {
    fn caption(&self) -> String {
        let Some(line) = &self.line else {
            return String::new();
        };
        let (mut text, caret) = line.display_text();
        text.insert(caret, '│');
        let start = text[..caret]
            .char_indices()
            .rev()
            .nth(38)
            .map_or(0, |(i, _)| i);
        format!(
            "{}{}",
            if start > 0 { "…" } else { "" },
            clean(&text[start..])
        )
    }

    pub fn set(&mut self, text: &str) {
        let mut line = Input::default();
        line.replace(text);
        self.line = (!text.is_empty()).then_some(line);
        self.requested = None;
    }

    pub fn files(&self) -> bool {
        self.line
            .as_ref()
            .is_some_and(|line| line.value().starts_with('@'))
    }

    // The line and its caret stay at the facing edge of the editor.
    // Waiting for a directory must immediately retire every old Path
    // action. Its empty list and the completed search can still share
    // the same surface, even when both arrive before the next paint.
    fn choices(panel: &mut Panel, title: &str, rows: Vec<Item>) {
        let mut next = Panel::choices(title, rows);
        next.caption = Caption::Input;
        panel.filter(next);
    }

    // Refresh the separate command line without consulting the parked
    // draft. Return false when an edit has removed its opening marker.
    fn refresh(&mut self, panel: &mut Panel, controls: &Controls, task: Task) -> bool {
        let Some(line) = &self.line else {
            return false;
        };
        // A result for an earlier file query must not replace an IME
        // composition or restart its scan after a switch to slash commands.
        self.requested = None;
        let value = line.value();
        if !line.pending.is_empty() {
            // value() still holds the last committed text. Keeping its
            // rows during preedit lets a click run an old command, even
            // though keyboard confirmation is already suspended.
            Self::choices(panel, &self.caption(), vec![]);
        } else if let Some(query) = value.strip_prefix('@') {
            self.requested = Some(query.to_owned());
            Self::choices(panel, &self.caption(), vec![]);
            self.search();
        } else if let Some(query) = value.strip_prefix('/') {
            let mut next = Panel::query(controls, task, query);
            next.caption = Caption::Input;
            // Keep the screen-sharing notice visible at confirmation,
            // even when the command is typed above a parked draft.
            if query
                .strip_prefix(LIVE_COMMAND)
                .is_some_and(|arg| arg.starts_with(char::is_whitespace) && !arg.trim().is_empty())
            {
                next.title = format!("{}  {}", next.title, self.caption());
            } else if next.selected_item().is_none() {
                // With no rows the footer is the only visible line.
                // Keep both the edit and the reason it cannot run.
                next.title = format!("{}    {}", self.caption(), next.title);
            } else {
                next.title = self.caption();
            }
            panel.filter(next);
        } else {
            return false;
        }
        true
    }

    fn search(&mut self) {
        if self.worker.is_none()
            && let Some(query) = &self.requested
        {
            let query = query.clone();
            self.worker = thread::Builder::new()
                .name("attachment-picker".into())
                .spawn(move || {
                    let result = list(&query);
                    (query, result)
                })
                .ok();
        }
    }

    pub fn poll(&mut self, panel: &mut Panel, chinese: bool) {
        if !self.worker.as_ref().is_some_and(|job| job.is_finished()) {
            return;
        }
        let completed = self.worker.take().unwrap().join();
        // A tray command can claim the popup without editing the @ line.
        // A matching path alone no longer grants this scan the right to
        // replace a conversation or report row under the user's Enter.
        if !matches!(panel.caption, Caption::Input) {
            self.requested = None;
            return;
        }
        if let Ok((query, result)) = completed
            && self.requested.as_ref() == Some(&query)
            && self.files()
        {
            self.requested = None;
            let mut title = self.caption();
            let rows = match result {
                Ok(rows) if !rows.is_empty() => rows,
                Ok(_) => {
                    title.push_str(if chinese {
                        "   无匹配文件"
                    } else {
                        "   No matches"
                    });
                    vec![]
                }
                Err(_) => {
                    title.push_str(if chinese {
                        "   无法读取目录"
                    } else {
                        "   Cannot read folder"
                    });
                    vec![]
                }
            };
            Self::choices(panel, &title, rows);
        } else {
            self.search();
        }
    }
}

// A query names exactly one folder. Navigating into a child is explicit.
// No index, recursive crawl, file content read or shell expansion occurs.
fn resolve(base: &Path, query: &str) -> (PathBuf, String) {
    let trimmed = query
        .strip_prefix("~/")
        .or_else(|| {
            if cfg!(windows) {
                query.strip_prefix("~\\")
            } else {
                None
            }
        })
        .unwrap_or(query);
    let path = base.join(trimmed);
    if trimmed.is_empty() || trimmed.ends_with(std::path::is_separator) || trimmed == "~" {
        return (
            if trimmed == "~" {
                base.to_owned()
            } else {
                path
            },
            String::new(),
        );
    }
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    (path.parent().unwrap_or(base).to_owned(), name)
}

fn list(query: &str) -> Result<Vec<Item>> {
    let base = std::env::home_dir().context("home directory unavailable")?;
    let (directory, needle) = resolve(&base, query);
    let mut results = std::collections::BinaryHeap::new();
    for entry in std::fs::read_dir(&directory)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !needle.starts_with('.') && name.starts_with('.') {
            continue;
        }
        let lower = name.to_lowercase();
        let Some(rank) = crate::palette::match_rank(&lower, &needle) else {
            continue;
        };
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let folder = kind.is_dir() || (kind.is_symlink() && path.is_dir());
        if !folder && !kind.is_file() && !kind.is_symlink() {
            continue;
        }
        results.push((rank, !folder, lower, path));
        if results.len() > 128 {
            results.pop();
        }
    }
    let mut rows: Vec<_> = results
        .into_sorted_vec()
        .into_iter()
        .map(|(_, file, _, path)| {
            let name = clean(&path.file_name().unwrap_or_default().to_string_lossy());
            let label = if file {
                name
            } else {
                format!("{name}{MAIN_SEPARATOR}")
            };
            Item::new(label, Command::Path(path, !file))
        })
        .collect();
    if needle.is_empty()
        && let Some(parent) = directory.parent()
    {
        rows.push(Item::new("..", Command::Path(parent.to_owned(), true)));
    }
    Ok(rows)
}

impl Preview {
    pub fn start_picker(&mut self, marker: &str) {
        // Take manual ownership before a late automatic turn decision can
        // submit the recording while the user is choosing a file or command.
        if self.recorder.automatic() && self.recorder.set(crate::audio::State::Paused).is_err() {
            self.microphone_notice();
            return;
        }
        self.picker.set(marker);
        self.window.set_ime_allowed(true);
        self.update();
    }

    pub fn end_picker(&mut self) {
        self.picker.set("");
        self.dismiss_panel();
        self.window.set_ime_allowed(!self.input.native());
    }

    // Leave the selected command retryable after a failed save. A short
    // notice alone would hide the separate command line (and its caret),
    // then let another Enter fall through to the draft behind it.
    pub fn query_problem(&mut self, message: String) {
        let title = if self.picker.line.is_some() {
            format!("{}    {}", self.picker.caption(), message)
        } else {
            message
        };
        self.panel.retry_title(title);
        self.refresh = false;
        self.window.request_redraw();
    }

    pub fn set_query(&mut self, text: &str) {
        if self.picker.line.is_some() {
            self.picker.set(text);
        } else if !self.input.inline_commands()
            || (!self.input.empty() && self.input.command().is_none())
        {
            // Choosing /help closed the Ctrl+/ footer. Completing a
            // command from that list must reopen it when the main line
            // belongs to a draft or a recording. Otherwise the next
            // Enter would send the underlying input without an argument.
            self.start_picker(text);
            return;
        } else {
            self.input.set_command(text);
        }
        self.update_edit();
    }

    // A restored draft or an asynchronous edit can arrive between
    // window events. Resolve its actions before Enter, Tab or a click
    // can consume the old selection, even if no paint has run yet.
    pub fn sync_picker(&mut self, controls: &Controls, task_changed: bool) {
        if !self.refresh {
            return;
        }
        if !self.input.empty() || self.input.native() || task_changed {
            self.showcase = None;
        }
        self.refresh_picker(controls);
    }

    // Configuration can change from the tray or IPC without an edit
    // event. Invalidate the source cache, but never restart a directory
    // scan, steal a composition or dismiss an unrelated question.
    pub fn profile_changed(&mut self, controls: &Controls) {
        if self.panel.source.is_some() {
            self.panel.source = None;
            self.refresh_picker(controls);
        } else if !self.panel.refresh_catalog(controls) {
            return;
        }
        self.pressed = None;
        self.window.request_redraw();
    }

    pub fn refresh_picker(&mut self, controls: &Controls) {
        // Explicit refreshes (paste, worker completion and file picker
        // activation) satisfy the pending edit too. Do not reissue an
        // identical directory search on the next native event.
        self.refresh = false;
        if self.picker.line.is_some() {
            if !self
                .picker
                .refresh(&mut self.panel, controls, self.input.task)
            {
                self.end_picker();
            }
            return;
        }
        if let Some(query) = self.input.command() {
            if Some(query) != self.panel.source.as_deref() {
                self.panel
                    .filter(Panel::query(controls, self.input.task, query));
            }
        } else {
            self.dismiss_panel();
        }
    }

    pub fn pick_path(&mut self, path: PathBuf, folder: bool) {
        if folder {
            let mut text = format!("@{}", path.display());
            if !text.ends_with(std::path::is_separator) {
                text.push(MAIN_SEPARATOR);
            }
            self.start_picker(&text);
        } else {
            self.end_picker();
            if self.input.attach(path) {
                self.dropped = Some(Instant::now());
            }
            self.update();
        }
    }
}

#[derive(Default)]
pub struct Recall {
    texts: VecDeque<String>,
    index: usize,
    pending: Option<RecallRead>,
}

// Readers belong to one editor and conversation. A menu request can
// upgrade an existing arrow-key scan instead of starting parallel scans.
struct RecallRead {
    ticket: uuid::Uuid,
    changed: Instant,
    menu: bool,
}

impl Recall {
    pub fn read(home: &Path, id: &str) -> Result<Self> {
        let mut history = Self::default();
        Session::visit_records(&home.join("agent"), id, |event| {
            if matches!(event.role.as_str(), "user" | "guidance")
                && event.details["voice"] != true
                && !event.text.is_empty()
                && event.text.len() <= 16384
                && event.text != crate::runtime::CONTINUE
            {
                let text = event.text.replace(char::is_control, " ");
                if history.texts.front() != Some(&text) {
                    history.texts.push_front(text);
                    history.texts.truncate(128);
                }
            }
        })?;
        Ok(history)
    }

    pub fn step(&mut self, input: &mut Input, older: bool) -> bool {
        if input.native() || !input.files.is_empty() || !input.pending.is_empty() {
            return false;
        }
        if input.empty() {
            self.index = 0;
        } else if self.index == 0 || self.texts[self.index - 1] != input.value() {
            return false;
        }
        if self.texts.is_empty() {
            return false;
        }
        self.index = if older || self.index == 0 {
            (self.index + 1).min(self.texts.len())
        } else {
            self.index.saturating_sub(1)
        };
        input.fill_text(if self.index == 0 {
            ""
        } else {
            &self.texts[self.index - 1]
        });
        true
    }
}

impl App {
    pub fn recall(&mut self, events: &ActiveEventLoop, menu: bool) -> Result<()> {
        if self.preview.is_none() {
            self.show(events)?;
        }
        let view = self.preview.as_mut().unwrap();
        let Some(id) = self.controls.app.pinned_session.clone() else {
            view.recall_notice(menu, "当前会话没有历史", "No history in this conversation");
            return Ok(());
        };
        let window = view.window.id();
        let ticket = if let Some(read) = &view.recall.pending {
            if !menu {
                return Ok(());
            }
            read.ticket
        } else {
            let proxy = self.engine.proxy.clone().context("no event loop")?;
            let ticket = uuid::Uuid::new_v4();
            let job = thread::Builder::new()
                .name("input-history".into())
                .spawn(move || {
                    let history =
                        cyberhand_config::home().and_then(|home| Recall::read(&home, &id));
                    let _ =
                        proxy.send_event(crate::tray::Event::History(window, ticket, id, history));
                });
            if job.is_err() {
                view.recall_notice(menu, "无法读取历史", "Cannot read history");
                return Ok(());
            }
            ticket
        };
        view.recall.pending = Some(RecallRead {
            ticket,
            changed: view.changed,
            menu,
        });
        if menu {
            view.loading_history(ticket, "正在读取历史输入", "Reading input history");
        }
        Ok(())
    }

    pub fn history_loaded(
        &mut self,
        window: winit::window::WindowId,
        ticket: uuid::Uuid,
        id: String,
        history: Result<Recall>,
    ) {
        let Some(view) = &mut self.preview else {
            return;
        };
        if view.window.id() != window || self.controls.app.pinned_session.as_ref() != Some(&id) {
            return;
        }
        let Some(read) = view
            .recall
            .pending
            .take_if(|pending| pending.ticket == ticket)
        else {
            return;
        };
        let menu = read.menu;
        if menu && view.panel.history_reader != Some(ticket) {
            return;
        }
        if read.changed != view.changed || self.engine.preparing || (!menu && view.choosing()) {
            if menu {
                view.dismiss_panel();
            }
            return;
        }
        let Ok(recall) = history else {
            view.recall_notice(menu, "无法读取历史", "Cannot read history");
            return;
        };
        view.recall = recall;
        if view.recall.texts.is_empty() {
            view.recall_notice(
                menu,
                "当前会话没有文字历史",
                "No text history in this conversation",
            );
        } else if menu {
            let rows = view
                .recall
                .texts
                .iter()
                .map(|text| Item::new(clean(text), Command::Recall(text.clone())))
                .collect();
            view.panel = Panel::choices(
                self.controls
                    .tr("历史输入    Enter 复用", "Input history    Enter to reuse"),
                rows,
            );
            view.refresh = false;
            view.window.request_redraw();
        } else if view.input.empty() && view.recall.step(&mut view.input, true) {
            view.update();
        }
    }
}

impl Preview {
    // An explicit menu owns confirmation even while empty. Exposing the
    // draft under a temporary toast would let a second Enter send it.
    // Plain Up/Down recall stays unobtrusive and never opens a menu.
    pub(super) fn recall_notice(&mut self, menu: bool, zh: &'static str, en: &'static str) {
        if menu {
            self.panel = Panel::choices(if self.line.chinese { zh } else { en }, vec![]);
            self.refresh = false;
            self.window.request_redraw();
        } else {
            self.notice(zh, en);
        }
    }

    pub(super) fn clear_recall(&mut self) {
        if self
            .recall
            .pending
            .as_ref()
            .is_some_and(|r| self.panel.history_reader == Some(r.ticket))
        {
            self.dismiss_panel();
        }
        self.recall = Recall::default();
    }

    pub(super) fn loading_history(
        &mut self,
        ticket: uuid::Uuid,
        zh: &'static str,
        en: &'static str,
    ) {
        self.recall_notice(true, zh, en);
        self.panel.history_reader = Some(ticket);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composing_over_a_draft_never_offers_the_previous_command() {
        use winit::event::Ime;
        let mut picker = Picker::default();
        let controls = Controls::default();
        let mut panel = Panel::default();
        picker.set("/new");
        assert!(picker.refresh(&mut panel, &controls, Task::Idle));
        assert_eq!(panel.accept(), Some(Command::New));
        let line = picker.line.as_mut().unwrap();
        assert!(line.ime(Ime::Preedit("中".into(), Some((3, 3)))));
        assert!(picker.refresh(&mut panel, &controls, Task::Idle));
        assert!(panel.title.contains("/new中│"));
        assert!(panel.source.is_none());
        assert!(panel.selected_item().is_none());
        assert!(panel.accept().is_none() && panel.completion().is_none());
        // Cancelling composition restores the committed query. If its
        // task changed in the meantime the action must remain unavailable.
        assert!(picker.line.as_mut().unwrap().ime(Ime::Disabled));
        assert!(picker.refresh(&mut panel, &controls, Task::Running));
        assert!(panel.title.contains("/new│"));
        assert!(panel.accept().is_none());
        assert!(picker.refresh(&mut panel, &controls, Task::Idle));
        assert_eq!(panel.accept(), Some(Command::New));
    }

    #[test]
    fn a_late_directory_scan_cannot_replace_a_tray_selection() {
        let mut picker = Picker::default();
        picker.set("@old");
        picker.requested = Some("old".into());
        picker.worker = Some(thread::spawn(|| {
            (
                "old".into(),
                Ok(vec![Item::new(
                    "old.txt",
                    Command::Path("old.txt".into(), false),
                )]),
            )
        }));
        let mut panel = Panel::choices(
            "Recent",
            vec![Item::new("Current", Command::Pin("same".into()))],
        );
        while !picker.worker.as_ref().unwrap().is_finished() {
            thread::yield_now();
        }
        picker.poll(&mut panel, false);
        assert_eq!(panel.accept(), Some(Command::Pin("same".into())));
        assert!(picker.requested.is_none() && picker.worker.is_none());
    }

    #[test]
    fn a_pending_file_filter_keeps_the_footer_but_retires_the_old_path() {
        let mut panel = Panel::default();
        let old = Command::Path("first".into(), false);
        Picker::choices(&mut panel, "@f│", vec![Item::new("first", old.clone())]);
        assert_eq!(panel.accept(), Some(old));
        assert!(panel.completion().is_none());

        // Pause the scan so this check never depends on filesystem
        // timing. The line has advanced even if the last frame has not.
        let mut picker = Picker::default();
        picker.set("@fi");
        let (tx, rx) = std::sync::mpsc::channel();
        picker.worker = Some(thread::spawn(move || ("fi".into(), Ok(rx.recv().unwrap()))));
        assert!(picker.refresh(&mut panel, &Controls::default(), Task::Idle));
        assert!(matches!(panel.caption, Caption::Input));
        assert!(panel.accept().is_none() && panel.completion().is_none());

        let new = Command::Path("file.txt".into(), false);
        tx.send(vec![Item::new("file.txt", new.clone())]).unwrap();
        while !picker.worker.as_ref().unwrap().is_finished() {
            thread::yield_now();
        }
        picker.poll(&mut panel, false);
        assert!(matches!(panel.caption, Caption::Input));
        assert_eq!(panel.accept(), Some(new));
        assert!(panel.completion().is_none());
    }

    #[test]
    fn directory_result_cannot_overwrite_an_uncommitted_file_query() {
        use winit::event::Ime;
        let mut picker = Picker::default();
        picker.set("@a");
        picker.requested = Some("a".into());
        picker.worker = Some(thread::spawn(|| {
            ("a".into(), Ok(vec![Item::new("old", Command::New)]))
        }));
        let line = picker.line.as_mut().unwrap();
        assert!(line.ime(Ime::Preedit("b".into(), None)));
        let mut panel = Panel::default();
        assert!(picker.refresh(&mut panel, &Controls::default(), Task::Idle));
        assert!(picker.requested.is_none());
        while !picker.worker.as_ref().unwrap().is_finished() {
            thread::yield_now();
        }
        picker.poll(&mut panel, false);
        assert!(picker.worker.is_none());
        assert!(panel.title.contains("@ab│"));
        assert!(panel.accept().is_none());
    }

    #[test]
    fn path_picker_limits_search_to_the_requested_folder_and_accepts_spaces() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        std::fs::create_dir(root.join("Other"))?;
        std::fs::write(root.join("my report.txt"), "a")?;
        std::fs::write(root.join("Other/report.txt"), "b")?;
        let results = list(&root.join("mrpt").to_string_lossy())?;
        assert_eq!(results.len(), 1);
        assert_eq!(
            results[0].command,
            Some(Command::Path(root.join("my report.txt"), false))
        );
        assert_eq!(resolve(root, "~/Other/").1, "");
        Ok(())
    }

    #[test]
    fn returning_to_text_moves_only_the_command_into_an_empty_draft() {
        use crate::input::Voice;
        let mut input = Input::default();
        input.set_voice(Voice::Native);
        let mut picker = Picker::default();
        picker.set("/");
        assert!(input.adopt_command(picker.line.as_ref().unwrap()));
        assert_eq!(input.command(), Some(""));
        input.set_command("");
        assert!(input.toggle_voice());
        picker.set("/settihgs");
        let line = picker.line.as_mut().unwrap();
        line.place(6, false);
        line.place(7, true);
        assert!(!input.adopt_command(line));
        assert!(input.toggle_voice());
        assert!(input.adopt_command(line));
        input.replace("n");
        assert_eq!(input.command(), Some("settings"));
        assert_eq!(input.device_state(), crate::audio::State::Paused);
        input.set_command("");
        input.replace("draft");
        assert!(!input.adopt_command(line));
        assert_eq!(input.value(), "draft");
        input.fill_text("");
        picker.set("@file");
        assert!(!input.adopt_command(picker.line.as_ref().unwrap()));
    }

    #[test]
    fn a_recalled_slash_line_is_a_message_even_after_undo() {
        let mut input = Input::default();
        input.fill_text("/stop");
        assert!(input.command().is_none());
        input.fill_text("");
        input.undo();
        assert_eq!(input.value(), "/stop");
        assert!(input.command().is_none());
        input.fill_text("");
        input.replace("/stop");
        assert_eq!(input.command(), Some("stop"));
    }

    #[test]
    fn up_and_down_skip_voice_and_stop_when_the_user_edits_a_recalled_line() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut log = Session::open(
            &tmp.path().join("agent"),
            None,
            false,
            String::new(),
            String::new(),
        )?;
        log.record("user", "first")?;
        log.record_event("user", "voice", serde_json::json!({"voice":true}))?;
        log.record("guidance", "last")?;
        let mut recall = Recall::read(tmp.path(), &log.id)?;
        let mut input = Input::default();
        assert!(recall.step(&mut input, true));
        assert_eq!(input.value(), "last");
        assert!(recall.step(&mut input, true));
        assert_eq!(input.value(), "first");
        assert!(recall.step(&mut input, false));
        assert_eq!(input.value(), "last");
        assert!(recall.step(&mut input, false));
        assert!(input.empty());
        assert!(recall.step(&mut input, false));
        input.replace(" bit");
        assert!(!recall.step(&mut input, true));
        assert_eq!(input.value(), "last bit");
        Ok(())
    }
}
