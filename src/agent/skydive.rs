//! User controls for a single Skydive connection. This channel is owned
//! by the embedding UI, never exposed to model tools or to child agents.
pub mod account;

use super::{duplex::Device, interaction::Answer};
use anyhow::{Context, Result, ensure};
use cyberhand_computer_use::{
    cursor::annotations::LayerId,
    desktop::{Display, Region},
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{mpsc, oneshot, watch};

/// Per-call preferences. These can affect an already granted session,
/// but cannot authorize opening a microphone or sharing another display.
#[derive(Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// User-authored context for this destination only.
    pub instructions: String,
    /// Minimum time between completed desktop gestures and the next
    /// one. The default leaves pacing to the peer.
    pub action_interval_ms: u64,
    /// Permit returning timing records to the configured peer.
    pub telemetry: bool,
}

impl Settings {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.instructions.len() <= 32 * 1024 && !self.instructions.contains('\0'),
            "invalid Skydive instructions"
        );
        ensure!(
            self.action_interval_ms <= 5000,
            "Skydive action interval exceeds 5 seconds"
        );
        Ok(())
    }
}

/// A separate, explicitly authorized copy of desktop playback. A source
/// opens only after the RTC session and audio directions are validated.
/// Return 40 ms of mono PCM16LE at 16 kHz, just like a microphone block.
/// Drop or stop must release capture, including pending reads.
pub trait SystemAudio: Send {
    fn start(&mut self) -> Result<()>;
    fn poll(&mut self, cx: &mut std::task::Context<'_>) -> std::task::Poll<Result<[u8; 1280]>>;
    fn stop(&mut self);
}

/// Local classification for a call's controls. No title, model text,
/// drawing name or image needs to cross into the control menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnnotationKind {
    Stroke,
    Text,
    Shape,
    Background,
    Selection,
}

/// One committed object on the visible canvas. The opaque ID belongs to
/// this particular layer, even when the peer reuses a drawing name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Annotation {
    pub id: LayerId,
    pub kind: AnnotationKind,
    pub region: Region,
}

pub(crate) type AnnotationList = Arc<Mutex<Vec<Annotation>>>;

/// Only a local gesture may issue these requests. Interrupt leaves the
/// peer and the media connected while retiring pending desktop actions.
pub enum Command {
    Text(String),
    Interrupt,
    Resume,
    /// Locally dismiss one layer from an earlier snapshot. A stale
    /// selection is harmless and never clears the rest of the canvas.
    Remove(LayerId),
    Clear,
    Microphone(bool),
    SystemAudio(bool),
    Display(Display),
}

/// Notifications contain no media. A confirmation is one-shot and only
/// the explicit second option (Allow) authorizes the proposed operation.
pub enum Event {
    Connected,
    Sharing(Display),
    Microphone(bool),
    /// An inactive secondary m-line can require one shared Opus track.
    SystemAudio {
        active: bool,
        mixed: bool,
    },
    Paused(bool),
    TextAccepted,
    /// Delivery is uncertain. Retain the draft for local review and
    /// never enqueue it again without an explicit user gesture.
    TextUnconfirmed,
    Review(bool),
    Inspecting,
    Confirm {
        text: String,
        reply: oneshot::Sender<Result<Answer>>,
    },
    DismissConfirmation,
}

pub struct Control {
    annotations: AnnotationList,
    tx: mpsc::Sender<Command>,
    interrupt: watch::Sender<u64>,
    microphone: watch::Sender<bool>,
    system: watch::Sender<bool>,
}

impl Control {
    /// Read a bounded snapshot without touching the desktop or waiting
    /// for a command, network response or outstanding confirmation.
    pub fn annotations(&self) -> Vec<Annotation> {
        if self.tx.is_closed() {
            return Vec::new();
        }
        self.annotations.lock().unwrap().clone()
    }

    /// Never block the event loop on the peer. Reserve capacity before
    /// cutting playback so a rejected message cannot interrupt a call.
    pub fn send(&self, command: Command) -> Result<()> {
        // Muting must overtake a blocking desktop command, a full queue,
        // and any confirmation. The audio worker owns its own watch.
        if let Command::Microphone(on) = command {
            return self
                .microphone
                .send(on)
                .ok()
                .context("Skydive audio unavailable");
        }
        if let Command::SystemAudio(on) = command {
            return self
                .system
                .send(on)
                .ok()
                .context("Skydive output capture unavailable");
        }
        if let Command::Text(s) = &command {
            ensure!(
                !s.trim().is_empty() && serde_json::to_string(s)?.len() <= 65_376,
                "invalid Skydive text"
            );
        }
        let slot = self
            .tx
            .try_reserve()
            .ok()
            .context("Skydive control unavailable")?;
        if matches!(
            command,
            Command::Text(_) | Command::Interrupt | Command::Resume | Command::Display(_)
        ) {
            self.interrupt.send_modify(|epoch| *epoch += 1);
        }
        slot.send(command);
        Ok(())
    }
}

/// Attach the receiving half to one [super::interaction::Interaction].
/// A muted start opens no microphone. Its first activation is explicit.
pub struct Interface {
    pub(crate) settings: Settings,
    pub(crate) display: Option<Display>,
    pub(crate) commands: mpsc::Receiver<Command>,
    pub(crate) interrupt: watch::Sender<u64>,
    pub(crate) microphone: watch::Receiver<bool>,
    pub(crate) system: watch::Receiver<bool>,
    pub(crate) output: Option<Box<dyn SystemAudio>>,
    pub(crate) host: Host,
}

pub(crate) struct Call<'d> {
    pub device: &'d mut dyn Device,
    pub interface: Option<Interface>,
    pub journal: &'d crate::session::Session,
    pub profile: &'d str,
    pub login_partition: Option<[u8; 16]>,
}

impl Interface {
    /// Grant desktop output sharing for this connection only. Supplying
    /// a source authorizes the additional track, or a mix with the live
    /// microphone when the endpoint only supports one outbound track.
    pub fn with_system_audio(mut self, output: Box<dyn SystemAudio>) -> Self {
        self.output = Some(output);
        self
    }

    /// Validate before negotiating. The options belong to this call
    /// even if the application reloads its preferences while connected.
    pub fn with_settings(mut self, settings: Settings) -> Result<Self> {
        settings.validate()?;
        self.settings = settings;
        Ok(self)
    }

    /// Pin the first frame to the user's exact selection. If the desktop
    /// changed while starting up, no frame is sent to the destination.
    pub fn with_display(mut self, display: Display) -> Self {
        self.display = Some(display);
        self
    }

    pub fn new(
        microphone: bool,
        post: impl Fn(Event) -> Result<()> + Send + Sync + 'static,
    ) -> (Control, Self) {
        let (tx, commands) = mpsc::channel(8);
        let interrupt = watch::channel(0).0;
        let (mic, microphone) = watch::channel(microphone);
        let (system_tx, system) = watch::channel(true);
        let control = Control {
            annotations: AnnotationList::default(),
            tx,
            interrupt: interrupt.clone(),
            microphone: mic,
            system: system_tx,
        };
        let annotations = control.annotations.clone();
        let local = control.tx.downgrade();
        (
            control,
            Self {
                settings: Settings::default(),
                display: None,
                commands,
                interrupt,
                microphone,
                system,
                output: None,
                host: Host {
                    annotations,
                    local,
                    post: Arc::new(post),
                    pending: Arc::default(),
                },
            },
        )
    }
}

#[derive(Clone)]
pub(crate) struct Host {
    pub annotations: AnnotationList,
    // Native controls must not keep a call alive if its owner disappears.
    pub local: mpsc::WeakSender<Command>,
    post: Arc<dyn Fn(Event) -> Result<()> + Send + Sync>,
    pending: Arc<Mutex<HashMap<String, Option<oneshot::Sender<()>>>>>,
}

impl Host {
    pub fn notify(&self, event: Event) -> Result<()> {
        (self.post)(event)
    }

    // Observe the ordered wire before enqueueing. A cancellation can
    // arrive in the same packet, while a question is still queued, or
    // while the command loop is awaiting the local human's decision.
    pub fn observe(&self, event: &serde_json::Value) -> bool {
        let mut pending = self.pending.lock().unwrap();
        let mut update = |cmd: &serde_json::Value, id: Option<&str>| {
            if cmd["type"] == "computer.confirm.cancel" {
                match cmd.get("target_command_id") {
                    None => pending.clear(),
                    Some(target) => {
                        if let Some(target) = target.as_str() {
                            pending.remove(target.trim());
                        }
                    }
                }
            } else if cmd["type"] == "computer.confirm"
                && let Some(id) = id
            {
                pending.entry(id.to_owned()).or_insert(None);
            }
        };
        if event["type"] == "computer.commands" {
            for u in event["updates"].as_array().into_iter().flatten() {
                let id = u
                    .get("command_id")
                    .or_else(|| u.get("id"))
                    .and_then(|s| s.as_str());
                if u["op"] == "ready" {
                    update(&u["command"], id);
                } else if u["op"] == "cancelled"
                    && let Some(id) = id
                {
                    update(
                        &serde_json::json!({"type":"computer.confirm.cancel","target_command_id":id}),
                        None,
                    );
                }
            }
        } else if event["type"] == "computer.confirm.cancel" {
            update(event, None);
        }
        pending.len() <= 128
    }

    // Redelivery or a blocked command may produce a receipt without
    // ever opening a prompt. Release its pending slot in either case.
    pub fn retire(&self, id: &str) {
        self.pending.lock().unwrap().remove(id);
    }

    pub async fn confirm(&self, id: &str, text: String) -> bool {
        // The receiver is dropped on an interrupt, disconnect or timeout.
        // Revoke the visible question on every exit, even cancellation
        // between posting the card and entering the receive future.
        struct Prompt<'a>(&'a Host, &'a str);
        impl Drop for Prompt<'_> {
            fn drop(&mut self) {
                self.0.retire(self.1);
                let _ = self.0.notify(Event::DismissConfirmation);
            }
        }
        let (cancel, cancelled) = oneshot::channel();
        {
            let mut pending = self.pending.lock().unwrap();
            let Some(slot) = pending.get_mut(id) else {
                return false;
            };
            *slot = Some(cancel);
        }
        let _prompt = Prompt(self, id);
        let (reply, answer) = oneshot::channel();
        if self.notify(Event::Confirm { text, reply }).is_err() {
            return false;
        }
        tokio::select! {
            biased;
            _ = cancelled => false,
            // Prefer expiry if both a delayed UI answer and the timer
            // are ready on the same poll after a stalled event loop.
            _ = tokio::time::sleep(Duration::from_secs(90)) => false,
            response = answer => matches!(response, Ok(Ok(Answer::Choice(1)))),
        }
    }
}
