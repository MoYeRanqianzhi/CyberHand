//! Local corrections can contain a cloud file or a recording that still
//! needs its final audio packet. Reserve their order before starting I/O.
//! Keep an editable copy until admission, without freezing later input.
use super::{Draft, Event, Message, Signal, interaction};
use crate::remote::Receipt;
use crate::{App, audio::Recorder, controls::InputProfile, input::Unsent, palette::Panel};
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeMap, sync::Arc, thread, time::Duration};
use tokio::sync::oneshot;
use winit::event_loop::ActiveEventLoop;

struct Backup {
    pin: Option<String>,
    editor: Unsent,
    voice: Option<(Box<Recorder>, InputProfile)>,
    bytes: usize,
}

struct Pending {
    ticket: interaction::Guidance,
    backup: Backup,
    // Closing the request drops this sender. Do not keep a command-line
    // caller waiting for a cancelled background read to return from the OS.
    _cancel: oneshot::Sender<()>,
}

#[derive(Default)]
pub(crate) struct Outbox {
    // IDs increase across turns. An old worker can finish long after a
    // forced stop or a change of pin. Neither can revive its reservation.
    pending: BTreeMap<u64, Pending>,
    failed: BTreeMap<u64, Backup>,
    readers: Option<Arc<tokio::sync::Semaphore>>,
}

impl Outbox {
    pub fn loading(&self) -> usize {
        self.pending.len()
    }

    pub fn unsent(&self) -> usize {
        self.failed.len()
    }

    // Exit protection counts every conversation. Local editing, the
    // next microphone turn and IPC recovery belong to the current pin.
    pub fn count_for(&self, pin: Option<&str>) -> usize {
        self.failed
            .values()
            .filter(|b| b.pin.as_deref() == pin)
            .count()
    }

    // Expose a count per pin, never a file name, spoken content or
    // message preview. A failed reader can outlive the recent list.
    pub fn sessions(&self) -> BTreeMap<&str, usize> {
        let mut counts = BTreeMap::new();
        for pin in self.failed.values().filter_map(|b| b.pin.as_deref()) {
            *counts.entry(pin).or_insert(0) += 1;
        }
        counts
    }

    fn capacity(&self, bytes: usize) -> Result<()> {
        // Waiting entries are bounded independently of the model inbox.
        // Keep enough room for a full ten-minute PCM take and clipboard
        // images, and never evict an earlier unsubmitted draft.
        let held = self
            .pending
            .values()
            .map(|entry| &entry.backup)
            .chain(self.failed.values());
        ensure!(
            self.pending.len() + self.failed.len() < 32
                && held.map(|b| b.bytes).sum::<usize>() + bytes <= 128 << 20,
            "too many pending drafts"
        );
        Ok(())
    }
}

impl App {
    // A cross-model Continue may leave a paused or live editor take on
    // the old service. A subsequent Show must get the admitted model's
    // microphone and ASR policy before it can start streaming an answer.
    pub(crate) fn suspended_voice_for(&mut self, next: &InputProfile) -> Result<Option<Unsent>> {
        let Some(take) = self.input().retained_take() else {
            return Ok(None);
        };
        if self.controls.same_recording_destination(next) {
            return Ok(None);
        }
        self.outbox.capacity(20 << 20)?;
        // Pause before transferring ownership. A failed admission leaves
        // the take accessible in the editor and never a live mic in storage.
        if let Some(view) = &mut self.preview {
            view.recorder.set(crate::audio::State::Paused)?;
            view.input.pause_recording();
            view.refresh_state();
        } else {
            self.resources
                .as_mut()
                .context("missing parked recorder")?
                .recorder
                .set(crate::audio::State::Paused)?;
            self.parked.pause_recording();
        }
        Ok(Some(take))
    }

    pub(crate) fn shelve_recording(&mut self, editor: Unsent, next: InputProfile) {
        let original = self
            .controls
            .bound_input
            .replace(next)
            .unwrap_or_else(|| self.controls.chosen_input());
        let recorder = match &mut self.preview {
            Some(v) => &mut v.recorder,
            None => {
                &mut self
                    .resources
                    .as_mut()
                    .expect("checked parked recorder")
                    .recorder
            }
        };
        let mut take = std::mem::take(recorder);
        // A recovery copy needs only its PCM. Cancel any partial ASR
        // stream, then replay the whole take on explicit transcription.
        take.live = None;
        recorder.configure(&self.controls, self.engine.sharing_desktop());
        self.engine.sequence += 1;
        self.outbox.failed.insert(
            self.engine.sequence,
            Backup {
                pin: self.controls.app.pinned_session.clone(),
                editor,
                voice: Some((Box::new(take), original)),
                bytes: 20 << 20,
            },
        );
        let voice = self.controls.voice();
        self.input_mut().discard_recording();
        self.input_mut().set_voice(voice);
        self.hint_unsent();
    }

    pub(crate) fn stage_guidance(
        &mut self,
        draft: Draft,
        reply: &mut Option<Receipt>,
    ) -> Result<()> {
        self.stage_snapshot(
            draft,
            reply,
            self.input().unsent(),
            self.input().attached_bytes(),
        )
    }

    // Voice wake submits a standalone message even above a typed caption.
    // Attach only the admitted utterance to the ordinary ordered queue,
    // so cancellation never replays or clears the user's other work.
    pub(crate) fn stage_keyword_guidance(&mut self, draft: Draft) -> Result<()> {
        let editor = self
            .input()
            .retained_take()
            .context("missing accepted recording")?;
        self.stage_snapshot(draft, &mut None, editor, 0)?;
        self.finish_keyword_take();
        Ok(())
    }

    fn stage_snapshot(
        &mut self,
        draft: Draft,
        reply: &mut Option<Receipt>,
        editor: Unsent,
        attached_bytes: usize,
    ) -> Result<()> {
        let run = self.engine.run.as_ref().context("request ended")?;
        ensure!(
            run.admitted && !run.stopping && run.duplex.is_none(),
            "request is stopping"
        );
        let owner = run.id;
        let voice = draft.recording.is_some();
        ensure!(
            !voice
                || run
                    .guidance_input()
                    .is_some_and(|p| self.controls.same_recording_destination(&p)),
            "recording model changed"
        );
        let bytes = attached_bytes + if voice { 20 << 20 } else { 0 };
        self.outbox.capacity(bytes)?;
        let ticket = run.control.prepare_guidance()?;
        let proxy = self.engine.proxy()?;
        let input = voice.then(|| {
            self.controls
                .bound_input
                .clone()
                .unwrap_or_else(|| self.controls.chosen_input())
        });
        self.engine.sequence += 1;
        let key = self.engine.sequence;
        // Keep the reservation and recovery data on the event thread.
        // Losing the reader must resolve it just like a failed file open.
        // A single turn can accept further text while the reader waits.
        let (cancel, cancelled) = oneshot::channel();
        if let Some(handle) = &self.engine.background {
            // Keep the permit on the actual OS read. Dropping a caller's
            // timeout detaches spawn_blocking but cannot interrupt its I/O.
            let readers = self
                .outbox
                .readers
                .get_or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(2)))
                .clone();
            let mut reply = reply.take();
            handle.spawn(async move {
                let read = async move {
                    let permit = readers.acquire_owned().await?;
                    tokio::task::spawn_blocking(move || {
                        let _permit = permit;
                        draft.load()
                    })
                    .await?
                };
                let message = tokio::select! {
                    biased;
                    _ = cancelled => {
                        if let Some(reply) = reply { reply.reject("cancelled"); }
                        return;
                    }
                    result = async {
                        match &mut reply {
                            Some(receipt) => receipt.while_connected(read).await,
                            // A local file has no pipe deadline. Give slow
                            // providers time to hydrate it, then free the
                            // queue and keep the draft for manual recovery.
                            None => tokio::time::timeout(Duration::from_secs(60), read)
                                .await.context("attachment read timed out")?,
                        }
                    } => result,
                };
                let _ = proxy.send_event(Event::Agent(
                    owner,
                    Signal::EditorLoaded(key, message, reply),
                ));
            });
        } else {
            ensure!(reply.is_none(), "missing IPC runtime");
            thread::Builder::new()
                .name("editor-guidance".into())
                .spawn(move || {
                    let message =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| draft.load()))
                            .unwrap_or_else(|_| {
                                Err(anyhow::anyhow!("input reader stopped unexpectedly"))
                            });
                    let _ = proxy.send_event(Event::Agent(
                        owner,
                        Signal::EditorLoaded(key, message, None),
                    ));
                })?;
        }
        let voice = input.map(|profile| {
            // submit() has already paused the device. Keep the original
            // samples recoverable until validation ends. The next take
            // gets a fresh meter and cannot append to a submitted message.
            let recorder = if let Some(view) = &mut self.preview {
                &mut view.recorder
            } else {
                &mut self
                    .resources
                    .as_mut()
                    .expect("parked voice input")
                    .recorder
            };
            let take = std::mem::take(recorder);
            recorder.configure(&self.controls, self.engine.sharing_desktop());
            (Box::new(take), profile)
        });
        self.engine.submitted_medium(voice.is_some());
        self.engine.preserve_draft = false;
        let backup = Backup {
            editor,
            voice,
            bytes,
            pin: self.controls.app.pinned_session.clone(),
        };
        self.outbox.pending.insert(
            key,
            Pending {
                ticket,
                backup,
                _cancel: cancel,
            },
        );
        self.refresh_report();
        Ok(())
    }

    pub(super) fn editor_loaded(
        &mut self,
        key: u64,
        message: Result<Message>,
        reply: Option<Receipt>,
    ) {
        let Some(Pending { ticket, backup, .. }) = self.outbox.pending.remove(&key) else {
            if let Some(reply) = reply {
                reply.reject("cancelled");
            }
            return;
        };
        let expired = reply.as_ref().is_some_and(Receipt::expired);
        let accepted = if expired {
            drop(ticket);
            Err(anyhow::anyhow!("submission expired"))
        } else {
            message.and_then(|message| ticket.submit(message))
        };
        if let Err(error) = accepted {
            self.outbox.failed.insert(key, backup);
            self.input_mut().disarm_next_take();
            // An editor the user has already moved on from must never
            // lose focus or be replaced by this older submission's error.
            let remote = reply.is_some();
            if self.preview.is_some()
                && !self.pending_question()
                && self.outbox.failed[&key]
                    .editor
                    .can_auto_restore(self.input())
                && self.try_restore(key)
            {
                if !remote {
                    self.request_problem(error);
                }
            } else {
                self.hint_unsent();
            }
            self.sync_tray();
            if let Some(reply) = reply {
                reply.reject(if expired { "timeout" } else { "input_rejected" });
            }
        } else if let Some(reply) = reply {
            self.answer_submission(reply, Ok(()));
        }
    }

    pub(super) fn retire_guidance(&mut self) {
        if let Some(readers) = self.outbox.readers.take() {
            readers.close();
        }
        let pending = std::mem::take(&mut self.outbox.pending);
        if pending.is_empty() {
            return;
        }
        self.outbox
            .failed
            .extend(pending.into_iter().map(|(key, entry)| (key, entry.backup)));
        // Never overwrite a queued Continue. A cancelled file must not
        // hitch a ride on that new submission, even if the line is empty.
        self.hint_unsent();
    }

    fn hint_unsent(&mut self) {
        self.refresh_sessions();
        if let Some(v) = &mut self.preview
            && (!v.panel.active() || v.panel.expires.is_some())
            && v.picker.line.is_none()
            && v.input.command().is_none()
        {
            v.notice(
                "有未发出的输入，用 /unsent 取回",
                "Unsent input. Use /unsent to recover",
            );
        }
    }

    fn try_restore(&mut self, key: u64) -> bool {
        let backup = &self.outbox.failed[&key];
        if self.engine.preparing
            || self.engine.dictation.is_some()
            // The answer has its own editor and reply channel. A deliberate
            // text recovery can be used for steering while it is open, but
            // must never replace or compete for the question's microphone.
            || (backup.voice.is_some() && self.pending_question())
            || self.snip.is_some()
            || self.pasting.is_some()
            || self.insertion_pending()
            || self.user_voice.is_some()
            || self
                .providers
                .as_ref()
                .is_some_and(|editor| editor.visible())
            || self.query_line().is_some()
            || self.preview.as_ref().is_some_and(|v| {
                v.showcase.is_some() || (v.panel.active() && v.panel.expires.is_none())
            })
            || backup.pin != self.controls.app.pinned_session
            || !backup.editor.can_restore(self.input())
            || backup
                .voice
                .as_ref()
                .is_some_and(|(_, previous)| !self.controls.same_recording_destination(previous))
        {
            return false;
        }
        let backup = self.outbox.failed.remove(&key).unwrap();
        backup.editor.restore(self.input_mut());
        if let Some((mut recorder, _)) = backup.voice {
            recorder.configure(&self.controls, self.engine.sharing_desktop());
            if let Some(view) = &mut self.preview {
                view.recorder = *recorder;
            } else {
                self.resources.as_mut().expect("parked recorder").recorder = *recorder;
            }
        }
        if let Some(view) = &mut self.preview {
            view.update();
        }
        true
    }

    /// Remote recovery acts only on the selected conversation. It never
    /// sends, switches pins, reads files again or interrupts a newer draft.
    pub(crate) fn restore_unsent(&mut self) -> Result<(), &'static str> {
        // Never let a voice deployment that is no longer available hide
        // subsequent text or files. Keep its recording in place so that
        // switching back later restores the original order.
        let mut matching = self
            .outbox
            .failed
            .iter()
            .filter(|(_, b)| b.pin == self.controls.app.pinned_session)
            .peekable();
        if matching.peek().is_none() {
            return Err("no_unsent_draft");
        }
        let waiting = self.pending_question();
        let Some((&key, _)) = matching.find(|(_, b)| {
            b.voice
                .as_ref()
                .is_none_or(|(_, p)| !waiting && self.controls.same_recording_destination(p))
        }) else {
            return Err(if waiting {
                "answer_before_voice_recovery"
            } else {
                "recording_model_changed"
            });
        };
        if !self.try_restore(key) {
            return Err("draft_in_use");
        }
        self.refresh_sessions();
        self.sync_tray();
        Ok(())
    }

    pub(crate) fn recover_unsent(&mut self, events: &ActiveEventLoop) -> Result<()> {
        if self.preview.is_none() {
            self.show(events)?;
        }
        let Err(issue) = self.restore_unsent() else {
            return Ok(());
        };
        let pin = &self.controls.app.pinned_session;
        let item = self.outbox.failed.iter().find(|(_, b)| &b.pin == pin);
        let c = &self.controls;
        let hint = if let Some((_, backup)) = item {
            if issue == "answer_before_voice_recovery" {
                c.tr(
                    "请先回答问题，再用 /unsent 取回录音",
                    "Answer the question before recovering voice with /unsent",
                )
                .into()
            } else if issue == "recording_model_changed"
                && let Some((_, profile)) = &backup.voice
            {
                format!(
                    "{}  {}",
                    c.tr("切换回原录音模型", "Return to the recording model"),
                    profile.model
                )
            } else {
                self.controls
                    .tr(
                        "请先处理当前输入，再用 /unsent",
                        "Finish this draft, then use /unsent",
                    )
                    .into()
            }
        } else if self.outbox.unsent() > 0 {
            // Do not require copying a UUID from a three-second toast.
            // A deliberate choice changes the pin, never submits a draft.
            return self.open_sessions(events, true);
        } else if !self.outbox.pending.is_empty() {
            c.tr("正在读取附件或录音", "Still loading input").into()
        } else {
            c.tr("暂无未发送的输入", "No unsent input").into()
        };
        self.panel(events, Panel::notice(hint))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{Input, Task, Voice};
    use crate::runtime::Fragment;

    // The native question fixture owns the real answer field and recorder.
    // Keep construction of failed submissions inside the outbox boundary.
    #[cfg(windows)]
    impl App {
        pub(crate) fn check_recovery_during_question(&mut self) {
            assert!(self.pending_question());
            let previous = std::mem::take(self.input_mut());
            let mut input = Input::default();
            input.set_voice(Voice::Native);
            assert!(input.voice_once());
            input.pause_recording();
            self.outbox.failed.insert(
                1,
                Backup {
                    pin: self.controls.app.pinned_session.clone(),
                    editor: input.unsent(),
                    bytes: 0,
                    voice: Some((Box::default(), self.controls.chosen_input())),
                },
            );
            let mut input = Input::default();
            assert!(input.insert_plain("separate draft"));
            assert!(input.attach_files(vec!["local.txt".into()]));
            self.outbox.failed.insert(
                2,
                Backup {
                    pin: self.controls.app.pinned_session.clone(),
                    editor: input.unsent(),
                    bytes: 0,
                    voice: None,
                },
            );
            self.restore_unsent().unwrap();
            assert!(matches!(self.input().fragments().as_slice(),
                [Fragment::Text(text), Fragment::File(_)] if text == "separate draft"
            ));
            *self.input_mut() = previous;
            assert_eq!(self.restore_unsent(), Err("answer_before_voice_recovery"));
            assert!(self.pending_question());
            assert_eq!(self.outbox.unsent(), 1);
            self.outbox.failed.remove(&1);
        }
    }

    #[test]
    fn a_failed_file_restores_its_original_position_without_overwriting_newer_work() {
        let mut app = App::default();
        app.controls.app.pinned_session = Some("6b3ebc54-6a91-4d28-98df-ee938d3d122e".into());
        let input = app.input_mut();
        input.task = Task::Running;
        assert!(input.insert_plain("before"));
        assert!(input.attach_files(vec!["local.txt".into()]));
        assert!(input.insert_plain("after"));
        let backup = Backup {
            pin: Some("6b3ebc54-6a91-4d28-98df-ee938d3d122e".into()),
            editor: input.unsent(),
            bytes: 0,
            voice: None,
        };
        input.activate(false);
        assert!(input.insert_plain("newer"));
        app.outbox.failed.insert(1, backup);
        assert!(app.confirm_exit());
        assert_eq!(app.restore_unsent(), Err("draft_in_use"));
        assert_eq!(app.input().value(), "newer");
        app.input_mut().activate(false);
        app.controls.app.pinned_session = Some("5812db44-b2a7-4b61-90a1-20d1fe21e868".into());
        assert_eq!(app.restore_unsent(), Err("no_unsent_draft"));
        app.controls.app.pinned_session = Some("6b3ebc54-6a91-4d28-98df-ee938d3d122e".into());
        app.restore_unsent().unwrap();
        assert!(matches!(app.input().fragments().as_slice(),
            [Fragment::Text(left), Fragment::File(_), Fragment::Text(right)] if left == "before" && right == "after"
        ));
        assert_eq!(app.outbox.unsent(), 0);
        assert_eq!(app.restore_unsent(), Err("no_unsent_draft"));
    }

    #[test]
    fn another_pins_draft_and_an_incompatible_recording_do_not_block_text_recovery() {
        let mut app = App::default();
        let make = |pin: &str, voice| {
            let mut input = Input::default();
            assert!(input.insert_plain("still editable"));
            Backup {
                pin: Some(pin.into()),
                editor: input.unsent(),
                bytes: 0,
                voice,
            }
        };
        let voice = (Box::<Recorder>::default(), app.controls.chosen_input());
        app.outbox
            .failed
            .insert(1, make("5812db44-b2a7-4b61-90a1-20d1fe21e868", None));
        app.outbox
            .failed
            .insert(2, make("6b3ebc54-6a91-4d28-98df-ee938d3d122e", Some(voice)));
        app.outbox
            .failed
            .insert(3, make("6b3ebc54-6a91-4d28-98df-ee938d3d122e", None));
        assert_eq!(app.outbox.count_for(Some("fresh")), 0);
        assert_eq!(
            app.outbox.sessions()["6b3ebc54-6a91-4d28-98df-ee938d3d122e"],
            2
        );
        let only_other: Vec<_> = app.recovery_choices().collect();
        assert_eq!(only_other.len(), 1);
        assert_eq!(only_other[0].command, Some(crate::Command::UnsentSessions));
        app.controls.app.pinned_session = Some("6b3ebc54-6a91-4d28-98df-ee938d3d122e".into());
        app.restore_unsent().unwrap();
        assert_eq!(app.input().value(), "still editable");
        assert_eq!(
            app.outbox
                .count_for(Some("6b3ebc54-6a91-4d28-98df-ee938d3d122e")),
            1
        );
        assert_eq!(app.outbox.unsent(), 2);
        let here_and_elsewhere: Vec<_> = app.recovery_choices().collect();
        assert_eq!(here_and_elsewhere.len(), 2);
        assert_eq!(here_and_elsewhere[0].command, Some(crate::Command::Unsent));
        assert_eq!(
            here_and_elsewhere[1].command,
            Some(crate::Command::UnsentSessions)
        );
        assert_eq!(app.restore_unsent(), Err("recording_model_changed"));
    }

    #[test]
    fn recovering_a_paused_take_preserves_the_current_parked_text() {
        let mut input = Input::default();
        input.task = Task::Running;
        input.set_voice(Voice::Native);
        assert!(input.insert_plain("parked"));
        assert!(input.voice_once());
        input.set_voice_seconds(12);
        input.pause_recording();
        assert!(input.attach_files(vec!["notes.txt".into()]));
        let original = input.unsent();
        input.activate(false);
        assert!(input.insert_plain(" later"));
        assert!(!original.can_auto_restore(&input));
        assert!(!input.native());
        assert_eq!(input.value(), "parked later");
        assert!(original.can_restore(&input));
        original.restore(&mut input);
        assert_eq!(input.recording(), crate::audio::State::Paused);
        assert_eq!(input.voice_seconds(), Some(12));
        assert!(matches!(input.fragments().as_slice(), [Fragment::File(_)]));
        input.activate(false);
        assert_eq!(input.value(), "parked later");
    }
}
