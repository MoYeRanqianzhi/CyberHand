//! Unsubmitted edits belong to a conversation, whether or not its editor
//! currently has a native window. Keep them in memory only. Never serialize
//! clipboard bytes, paths or a command the user has not executed.
use super::{App, Input, Task, audio};
use cyberhand_computer_use::session::Session;
use std::collections::BTreeMap;

#[derive(Default)]
struct Draft {
    editor: Input,
    line: Option<Input>,
    bytes: usize,
}

#[derive(Default)]
pub(super) struct Drafts(BTreeMap<Option<String>, Draft>);

impl Drafts {
    pub fn sessions(&self) -> impl Iterator<Item = &str> {
        self.0.keys().filter_map(Option::as_deref)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }
}

#[derive(Debug)]
pub(super) struct Full;

impl std::fmt::Display for Full {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("finish an existing draft before switching conversations")
    }
}

impl std::error::Error for Full {}

// A stopped request can have an empty editor. Derive its action from the
// selected journal on both restart and pin changes instead of attaching
// it to a parked draft. A new turn from another client supersedes it.
// Playback interruption inside a live call is not a stopped agent.
pub(super) fn restore_task(input: &mut Input, pin: Option<&str>) {
    input.task = Task::Idle;
    input.reattach = false;
    if let Some(id) = pin
        && let Ok(home) = cyberhand_config::home()
        && let Ok(Some(last)) = Session::last_receipt(&home.join("agent"), id)
        && resumable(&last)
    {
        input.task = Task::Stopped;
        input.reattach = last.details["unconfirmed_attachments"]
            .as_u64()
            .is_some_and(|n| n > 0);
    }
}

fn resumable(last: &cyberhand_computer_use::session::Entry) -> bool {
    last.role == "failed"
        || (last.role == "interrupted"
            && last.details["run"].is_object()
            && last.details["playback"] != true)
}

impl App {
    // Reserve room before persisting a new pin. Switching back to an
    // existing draft releases its slot. Never evict an unsent message to
    // make space, or create a new journal on a failed capacity check.
    pub(super) fn can_park(&self, target: Option<&str>) -> bool {
        if self.input().value().is_empty() && self.query_line().is_none() {
            return true;
        }
        let mut count = 0;
        let mut bytes =
            self.input().draft_bytes() + self.query_line().map_or(0, Input::draft_bytes);
        for (id, draft) in &self.drafts.0 {
            if id.as_deref() != target {
                count += 1;
                bytes += draft.bytes;
            }
        }
        count < 64 && bytes <= 128 << 20
    }

    /// The first implicit pin belongs to the existing editor. An explicit
    /// resume of an older session does not. Preserve an unassigned draft
    /// under None until the user opens a fresh conversation with /new.
    pub(super) fn switched_pin(&mut self, previous: Option<String>, fresh: bool) {
        let next = self.controls.app.pinned_session.clone();
        if previous == next {
            return;
        }
        self.context.invalidate();
        self.engine.last_result = None;
        self.pending_problem = None;
        self.engine.conversation = Default::default();
        self.engine.dictation = None;
        self.engine.playback = None;
        self.clear_listener();
        self.delivery = None;
        self.shows = Default::default();
        // Keep outstanding native reads fenced off until their own reply.
        // Reusing an ID after A -> B -> A must not revive the first read.
        if let Some(read) = &mut self.selecting {
            read.cancel();
        }
        let key = if fresh { None } else { next };
        let (input, line) = if let Some(view) = &mut self.preview {
            view.insertion = None;
            view.pressed = None;
            view.dragging = false;
            view.recall = Default::default();
            view.thumbnails.suspend();
            view.frame.cards.clear();
            view.tooltip.aim(None);
            view.recorder.discard();
            view.recorder
                .configure(&self.controls, self.engine.sharing_desktop());
            view.panel = Default::default();
            let line = view.picker.line.take();
            view.picker = Default::default();
            (&mut view.input, line)
        } else {
            if let Some(resources) = &mut self.resources {
                resources.recorder.discard();
                resources.thumbnails.suspend();
            }
            (&mut self.parked, self.parked_line.take())
        };
        debug_assert_eq!(input.device_state(), audio::State::Off);
        let mut line = line.filter(|edit| !edit.value().is_empty());
        input.park_session();
        if let Some(edit) = &mut line {
            edit.park_session();
        }
        if previous != key {
            let destination = self.drafts.0.remove(&key).unwrap_or_else(|| Draft {
                editor: input.blank_session(),
                ..Draft::default()
            });
            let editor = std::mem::replace(input, destination.editor);
            if !editor.empty() || line.is_some() {
                let bytes = editor.draft_bytes() + line.as_ref().map_or(0, Input::draft_bytes);
                self.drafts.0.insert(
                    previous,
                    Draft {
                        editor,
                        line,
                        bytes,
                    },
                );
            }
            line = destination.line;
        }
        if !fresh {
            restore_task(input, self.controls.app.pinned_session.as_deref());
        }
        input.set_voice(self.controls.voice());
        if let Some(view) = &mut self.preview {
            view.picker.line = line;
            view.window
                .set_ime_allowed(view.picker.line.is_some() || !view.input.native());
            view.update();
            view.refresh_picker(&self.controls);
        } else {
            self.parked_line = line;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn select(app: &mut App, pin: &str, fresh: bool) {
        let old = app.controls.app.pinned_session.replace(pin.into());
        app.switched_pin(old, fresh);
    }

    #[test]
    fn only_a_terminal_agent_failure_or_stop_allows_continuation() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let mut log = Session::open(home.path(), None, false, String::new(), String::new())?;
        let id = log.id.clone();
        let ready = || {
            Session::last_receipt(home.path(), &id)
                .unwrap()
                .as_ref()
                .is_some_and(resumable)
        };
        log.record_event("interrupted", "stop", serde_json::json!({"run":{}}))?;
        assert!(ready());
        log.record("user", "another request")?;
        assert!(!ready());
        log.record_event(
            "interrupted",
            "barge in",
            serde_json::json!({"playback":true}),
        )?;
        assert!(!ready());
        log.record("failed", "failed")?;
        assert!(ready());
        log.record("done", "another client finished")?;
        assert!(!ready());
        Ok(())
    }

    #[test]
    fn parked_conversations_keep_distinct_edits_and_undo_buffers() -> anyhow::Result<()> {
        let mut app = App::default();
        select(&mut app, "a", true);
        app.parked.replace("one");
        app.parked.attach("first.txt".into());
        app.parked.replace("two");
        let mut line = Input::default();
        line.replace("/rename private");
        app.parked_line = Some(line);
        select(&mut app, "b", false);
        assert!(app.input().empty() && app.query_line().is_none());
        assert!(app.confirm_exit());
        app.parked.undo();
        assert!(app.input().empty());
        assert!(matches!(
            app.submit_message(None, vec![], true, None, false, &mut None),
            Err("draft_unavailable")
        ));
        app.parked.replace("other");
        // A reload changing the pin must use the same transfer as IPC.
        app.transition_profile(true, |app| {
            app.controls.app.pinned_session = Some("a".into());
            Ok(())
        })?;
        assert_eq!(app.query_line().unwrap().value(), "/rename private");
        assert_eq!(app.input().files.len(), 1);
        assert!(app.input().value().ends_with("two"));
        app.parked.undo();
        app.parked.undo();
        assert_eq!(app.input().value(), "one");
        assert!(app.input().files.is_empty());
        select(&mut app, "b", false);
        assert_eq!(app.input().value(), "other");
        assert!(app.query_line().is_none());
        Ok(())
    }

    #[test]
    fn an_unassigned_draft_returns_on_new_and_never_attaches_to_resume() {
        let mut app = App::default();
        app.parked.attach("initial.txt".into());
        select(&mut app, "existing", false);
        assert!(app.input().empty());
        select(&mut app, "fresh", true);
        assert_eq!(app.input().files.len(), 1);
        assert_eq!(app.drafts.len(), 0);
    }

    #[test]
    fn capacity_reserves_the_restored_drafts_slot() {
        let mut app = App::default();
        select(&mut app, "first", true);
        for i in 0..64 {
            app.parked.replace("draft");
            assert!(app.can_park(None));
            select(&mut app, &i.to_string(), true);
        }
        app.parked.replace("last");
        assert!(!app.can_park(None));
        assert!(app.can_park(Some("first")));
        select(&mut app, "first", false);
        assert_eq!(app.input().value(), "draft");
    }
}
