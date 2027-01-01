//! One authenticated local exchange per invocation. Only the UI thread
//! changes the running instance. A message is always literal input, never
//! a slash command, shell invocation or configuration patch.
use crate::{
    App, Command, Event, Setting, SettingsError, Shortcut, Task, audio, context::Summary,
    controls::AppSettings, input::Voice, runtime, wake::Wake,
};
use anyhow::{Result, ensure};
use cyberhand::agent::compaction;
use cyberhand_computer_use::{
    annotation::{self, Board, Picture},
    ipc::LocalListener,
    session::Session,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::oneshot,
    task::JoinSet,
    time::timeout,
};
use winit::event_loop::{ActiveEventLoop, EventLoopProxy};

const CHANNEL: &str = "harness";
const MAGIC: [u8; 4] = *b"CHH1";
// Only UTF-8 text and path names travel in the request. Binary attachments
// are read off the event thread by the normal bounded submission path.
const MAX_CALL: usize = 128 * 1024;
const MAX_REPLY: usize = 2 * 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, clap::ValueEnum, Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Switch {
    On,
    Off,
}

#[derive(clap::Subcommand, Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(tag = "command", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Operation {
    // The public command is nested under user-voice. Only the request
    // to open a window needs IPC, never the recording or its Base64.
    #[command(skip)]
    UserVoiceRecorder,
    // A second launch behaves like a tray click, including the recorder
    // and pending-answer rules. Focus can instead reveal an older card.
    #[command(skip)]
    Recall,
    /// Open the visual provider and model editor, also when Harness is not running.
    Providers,
    /// Read effective settings and task state without opening the editor.
    Status,
    /// Reload settings in the running instance without changing focus.
    Reload,
    /// Focus the active question, result or editor without starting recording.
    #[command(visible_alias = "show")]
    Focus,
    /// Hide the editor, keeping its draft and any running task.
    Hide,
    /// Hide every window without answering or dismissing a pending question.
    HideAll,
    /// Acknowledge a visible notice. Use answer ID --cancel to skip a question.
    Dismiss,
    /// Acknowledge all open notices without cancelling a pending reply.
    DismissAll,
    /// Restore the live stack, optionally selecting a one-based page.
    Shows { page: Option<usize> },
    /// Temporarily hide the live stack without hiding the input editor.
    HideShows,
    /// Exit an idle instance. Refuse to discard drafts, recordings or tasks.
    Quit,
    /// Read the final answer and files for the most recently admitted request.
    Result {
        #[arg(value_name = "REQUEST_ID")]
        id: String,
    },
    /// Submit literal text and files without consuming the editor's draft.
    Send {
        /// Pass - to read UTF-8 from stdin.
        text: Option<String>,
        /// Append a file. Repeat for multiple attachments.
        #[arg(long, value_name = "FILE")]
        attach: Vec<PathBuf>,
        /// Instead submit the prepared text draft and its attachments.
        #[arg(long, conflicts_with_all = ["text", "attach"])]
        draft: bool,
        /// Add guidance only to this running request from status.
        #[arg(long, value_name = "REQUEST_ID")]
        steer: Option<String>,
        /// Stream the primary screen to the selected model for this task only.
        #[arg(long, conflicts_with = "steer")]
        #[serde(default)]
        live_screen: bool,
    },
    /// Restore the oldest unsent correction for this conversation without sending.
    Unsent,
    /// Insert local files at the draft caret without sending it.
    Attach {
        /// Also show the editor, without starting a recording.
        #[arg(long)]
        focus: bool,
        #[arg(required = true, value_name = "FILE")]
        files: Vec<PathBuf>,
    },
    /// Read the current question and its one-use ID.
    Question,
    /// Reply to that exact question, using text, a 1-based choice or cancellation.
    Answer {
        id: String,
        /// Pass - to read UTF-8 from stdin.
        #[arg(required_unless_present_any = ["choice", "cancel"])]
        text: Option<String>,
        #[arg(long, conflicts_with = "text")]
        choice: Option<usize>,
        #[arg(long, conflicts_with_all = ["text", "choice"])]
        cancel: bool,
    },
    /// List available main models or select one.
    Model {
        profile: Option<String>,
        /// Apply until reload or exit without saving.
        #[arg(long, requires = "profile")]
        temporary: bool,
    },
    /// List or set reasoning levels. Use none to turn reasoning off, default to restore the model default.
    Effort {
        level: Option<String>,
        /// Apply until reload or exit without saving.
        #[arg(long, requires = "level")]
        temporary: bool,
    },
    /// List or set declared inference speeds. Use default to restore the model default.
    Speed {
        tier: Option<String>,
        /// Apply until reload or exit without saving.
        #[arg(long, requires = "tier")]
        temporary: bool,
    },
    /// List input device IDs or select a microphone. Use default to follow the system.
    #[command(visible_alias = "microphone")]
    Mic {
        #[arg(value_name = "DEVICE_ID")]
        device: Option<String>,
        #[arg(long, requires = "device")]
        temporary: bool,
    },
    /// Choose the glass or ordinary coordinate pointer.
    GlassCursor {
        value: Switch,
        #[arg(long)]
        temporary: bool,
    },
    /// Switch the glass finish on screen annotations independently of the cursor.
    GlassAnnotations {
        value: Switch,
        #[arg(long)]
        temporary: bool,
    },
    /// Use glass traffic lights for the available window actions.
    TrafficLights {
        value: Switch,
        #[arg(long)]
        temporary: bool,
    },
    /// Use a single theme-based text color instead of local contrast.
    UniformText {
        value: Switch,
        #[arg(long)]
        temporary: bool,
    },
    /// Reduce background detail with a translucent frosted backing.
    FrostedGlass {
        value: Switch,
        #[arg(long)]
        temporary: bool,
    },
    /// Draw and manage this Harness's overlays. Defaults to the pinned session.
    #[command(
        after_help = "Use the same drawing words as cyberhand use annotate. Pass batch - for JSON on stdin.
  cyberhand-harness annotate arrow 70 80 220 160 --layer guide
  cyberhand-harness annotate image crop.jpg 130 240 --scale 2
  cyberhand-harness annotate list
  cyberhand-harness annotate --session UUID undo
  cyberhand-harness annotate overview | stash-all | restore-all
Without a pin the current Harness instance keeps a separate temporary drawing."
    )]
    Annotate {
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        display: Option<String>,
        #[arg(required = true, trailing_var_arg = true)]
        action: Vec<String>,
    },
    /// Inspect or change proactive parallel work for subsequent requests.
    Ultrahand {
        value: Option<Switch>,
        #[arg(long, requires = "value")]
        temporary: bool,
    },
    /// Inspect or change persistent reasoning on a supported Responses model.
    Persistent {
        value: Option<Switch>,
        #[arg(long, requires = "value")]
        temporary: bool,
    },
    /// Ease physical pointer movement on the next desktop task.
    SmoothPointer {
        value: Switch,
        #[arg(long)]
        temporary: bool,
    },
    /// Keep the editor visible after sending.
    KeepOpenAfterSend {
        value: Switch,
        #[arg(long)]
        temporary: bool,
    },
    /// After a spoken turn, record the next take when the reply finishes.
    AutoRecordNextTurn {
        value: Switch,
        #[arg(long)]
        temporary: bool,
    },
    /// Turn configured voice wake on or off. Enabling starts microphone monitoring even when hidden.
    VoiceWake {
        value: Switch,
        #[arg(long)]
        temporary: bool,
    },
    /// Inspect shortcuts or set one to a sequence of chords, default or off.
    #[command(visible_alias = "shortcuts")]
    Shortcut {
        name: Option<String>,
        #[arg(value_name = "CHORD", requires = "name")]
        keys: Vec<String>,
        #[arg(long, requires = "keys")]
        interval_ms: Option<u32>,
        #[arg(long, requires = "keys")]
        temporary: bool,
    },
    /// List recent main conversation IDs.
    Sessions {
        /// Include a map of display titles, which can contain personal information.
        #[arg(long)]
        #[serde(default)]
        titles: bool,
    },
    /// Set the current conversation's title without sending a model message.
    Rename { title: String },
    /// Browse cards and speech. Only the pinned conversation is read by default.
    Messages {
        #[arg(value_name = "ID")]
        id: Option<String>,
        /// Return the previous 64 summaries before this ID.
        #[arg(long, value_name = "ID", conflicts_with_all = ["id", "open", "play", "timeline", "attach"])]
        before: Option<String>,
        /// Include other local conversations for this invocation without changing the pin.
        #[arg(long)]
        all_sessions: bool,
        /// Open the time-ordered picker, optionally highlighting ID.
        #[arg(long, conflicts_with_all = ["open", "play"])]
        timeline: bool,
        /// Insert this message as one attachment in the editor without sending.
        #[arg(long, requires = "id", conflicts_with_all = ["timeline", "open", "play"])]
        attach: bool,
        /// Open the newest message or a specified one on the desktop.
        #[arg(long)]
        open: bool,
        /// Open this speech message and play its original recording.
        #[arg(long, requires = "id")]
        play: bool,
    },
    /// Create and pin a new conversation.
    New,
    /// Pin an existing main conversation by full ID.
    #[command(visible_alias = "pin")]
    Resume { id: String },
    /// Continue the stopped request, preserving the editor draft.
    #[command(visible_alias = "retry")]
    Continue,
    /// List active child, shell, desktop and browser instance IDs.
    Tasks,
    /// Open the selected browser's private review window.
    BrowserShow {
        id: String,
        /// Close the review window and leave the selected browser running.
        #[arg(long)]
        close: bool,
    },
    /// Resume exactly one browser script pause reported by tasks.
    BrowserResume {
        id: String,
        pause_id: String,
        /// Stop before the next browser action.
        #[arg(long)]
        step: bool,
    },
    /// Request an orderly stop, or cancel just one task by ID.
    Stop { id: Option<String> },
    /// Interrupt the current run and its closing report. Pause voice wake.
    ForceStop,
    /// Inspect context size, usage and compaction state.
    #[command(visible_alias = "usage")]
    Context,
    /// Request a summary of the pinned conversation, optionally with a focus.
    Compact { focus: Option<String> },
}

fn error(code: &'static str) -> Value {
    json!({"status":"error","error":code})
}

// Use the same names and constraints as app.json. Optional gestures like
// quote and snip have no default registration, even though their picker
// can suggest a chord when the user explicitly enables them.
fn shortcut_setting(name: &str, keys: &[String], interval: Option<u32>) -> Result<Setting> {
    let kind = Shortcut::ALL
        .into_iter()
        .find(|kind| kind.field() == name)
        .ok_or_else(|| anyhow::anyhow!("unknown shortcut"))?;
    let gesture = match keys {
        [key] if key == "off" && interval.is_none() => None,
        [key] if key == "default" && interval.is_none() => {
            AppSettings::default().shortcut(kind).cloned()
        }
        _ => {
            let wake = Wake {
                keys: keys.iter().map(|s| s.parse()).collect::<Result<_>>()?,
                interval_ms: interval.unwrap_or_else(|| Wake::default().interval_ms),
            };
            wake.validate()?;
            Some(wake)
        }
    };
    Ok(Setting::Shortcut(kind, gesture))
}

/// The final reply is opt-in. Keep the same task status as the CLI,
/// excluding raw cleanup errors, internal desktop IDs and future fields.
/// An overlong report remains available in the original journal.
pub(super) fn public_result(mut report: Value) -> Value {
    if let Some(fields) = report.as_object_mut() {
        fields.retain(|key, _| {
            matches!(
                key.as_str(),
                "status"
                    | "completed"
                    | "reason"
                    | "http_status"
                    | "unconfirmed_attachments"
                    | "forced"
                    | "session"
                    | "message"
                    | "files"
                    | "sources"
                    | "model"
                    | "effort"
                    | "speed"
                    | "reported_tier"
                    | "persistent"
                    | "usage"
            )
        });
    }
    if serde_json::to_vec(&report).map_or(true, |v| v.len() > MAX_REPLY - 256) {
        return error("response_too_large");
    }
    report
}

// Resolve against the invoking process' directory. Never attach a
// different file of the same name relative to the resident's directory.
fn valid_paths(paths: &[PathBuf]) -> bool {
    paths.len() <= crate::input::MAX_FILES
        && paths.iter().all(|p| {
            p.is_absolute()
                && p.file_name().is_some()
                && p.to_str().is_some_and(|s| !s.contains('\0'))
        })
}

async fn read(stream: &mut (impl AsyncRead + Unpin), limit: usize) -> Result<Vec<u8>> {
    let mut magic = [0; 4];
    stream.read_exact(&mut magic).await?;
    ensure!(magic == MAGIC, "wrong control protocol");
    let len = stream.read_u32_le().await? as usize;
    ensure!((1..=limit).contains(&len), "invalid control message length");
    let mut body = vec![0; len];
    stream.read_exact(&mut body).await?;
    Ok(body)
}

async fn write(stream: &mut (impl AsyncWrite + Unpin), body: &[u8]) -> Result<()> {
    stream.write_all(&MAGIC).await?;
    stream.write_u32_le(body.len() as u32).await?;
    stream.write_all(body).await?;
    Ok(())
}

async fn exchange(home: &Path, mut op: Operation) -> Result<Value> {
    // Read local files only in the invoking process. A resident never
    // resolves input paths, and a large bitmap gets its own bounded frame.
    let mut picture = None;
    if let Operation::Annotate { action, .. } = &mut op
        && let [kind, file, ..] = action.as_mut_slice()
        && kind == "image"
    {
        use std::io::Read;
        let path = std::mem::take(file);
        let mut bytes = Vec::new();
        let read = || -> Result<Vec<u8>> {
            ensure!(Path::new(&path).is_file(), "expected a regular image file");
            std::fs::File::open(path)?
                .take(annotation::MAX_BYTES as u64 + 1)
                .read_to_end(&mut bytes)?;
            ensure!(
                (1..=annotation::MAX_BYTES).contains(&bytes.len()),
                "expected up to 8 MiB"
            );
            Ok(bytes)
        };
        let Ok(bytes) = read() else {
            return Ok(error("invalid_image_file"));
        };
        picture = Some(bytes);
    }
    let body = serde_json::to_vec(&op)?;
    if body.len() > MAX_CALL {
        return Ok(error("request_too_large"));
    }
    let Some(mut pipe) = LocalListener::connect(home, CHANNEL).await? else {
        return Ok(json!({"status":"error","error":"not_running","running":false}));
    };
    // After writing, a missing receipt is ambiguous. Never replay a
    // mutation, especially a request to create a new conversation.
    write(&mut pipe, &body).await?;
    if let Some(bytes) = picture {
        write(&mut pipe, &bytes).await?;
    }
    Ok(serde_json::from_slice(&read(&mut pipe, MAX_REPLY).await?)?)
}

// Only the client knows its working directory and owns its stdin. Never
// interpret a literal '-' from a wire peer as a read on the desktop process.
fn prepare_client(op: &mut Operation) -> Result<()> {
    if let Operation::Annotate { action, .. } = op
        && action == &["batch", "-"]
    {
        use std::io::Read;
        let mut input = String::new();
        std::io::stdin()
            .take(MAX_CALL as u64 + 1)
            .read_to_string(&mut input)?;
        ensure!(input.len() <= MAX_CALL, "input too large");
        action[1] = input.trim_start_matches('\u{feff}').to_owned();
    }
    if let Operation::Send { text, .. } | Operation::Answer { text, .. } = op
        && text.as_deref() == Some("-")
    {
        use std::io::Read;
        let mut input = String::new();
        std::io::stdin()
            .take(MAX_CALL as u64 + 1)
            .read_to_string(&mut input)?;
        ensure!(input.len() <= MAX_CALL, "input too large");
        *text = Some(input);
    }
    if let Operation::Attach { files, .. } | Operation::Send { attach: files, .. } = op {
        for file in files {
            *file = std::path::absolute(&*file)?;
            ensure!(file.is_file(), "an attachment is not a regular file");
        }
    }
    Ok(())
}

fn request(op: Operation) -> Result<Value> {
    Ok(runtime::runtime()?
        .block_on(async {
            let home = cyberhand_config::home()?;
            match timeout(DEADLINE + Duration::from_secs(3), exchange(&home, op)).await {
                Ok(result) => result,
                Err(_) => Ok(error("timeout")),
            }
        })
        .unwrap_or_else(|_: anyhow::Error| error("control_unavailable")))
}

/// A desktop has one shortcut and microphone owner. Only the home-scoped
/// control channel can establish that the owner uses this configuration.
/// A startup race can precede binding the pipe, so retry only the probe
/// and only on an explicit absence. Never replay the activation.
pub(super) fn recall() -> Result<()> {
    let mut reply = request(Operation::Status)?;
    for delay in [25, 75, 150] {
        if reply["error"] != "not_running" {
            break;
        }
        thread::sleep(Duration::from_millis(delay));
        reply = request(Operation::Status)?;
    }
    ensure!(
        reply["status"] == "ok",
        "Harness is already running on this desktop but cannot be reached with this CYBERHAND_HOME. Check the directory or exit the other instance first."
    );
    #[cfg(windows)]
    if let Some(pid) = reply["pid"].as_u64().and_then(|n| u32::try_from(n).ok())
        && pid != 0
        && pid != u32::MAX
    {
        // SAFETY: The authenticated owner supplied its process ID. Only
        // that process may receive the launcher's foreground permission.
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(pid) };
    }
    ensure!(
        request(Operation::Recall)?["status"] == "ok",
        "Cannot recall the running Harness window"
    );
    Ok(())
}

// An explicit absence permits an isolated settings-only window. Never
// start another writer when a running owner's response is ambiguous.
pub fn open_providers() -> Result<bool> {
    let reply = request(Operation::Providers)?;
    if reply["error"] == "not_running" {
        return Ok(false);
    }
    println!("{reply}");
    ensure!(reply["status"] == "ok", "Cannot open model settings");
    Ok(true)
}

pub fn call(mut op: Operation) -> Result<()> {
    if prepare_client(&mut op).is_err() {
        println!("{}", error("invalid_input"));
        anyhow::bail!("check stdin and local files");
    }
    let response = request(op)?;
    println!("{response}");
    ensure!(response["status"] == "ok", "Harness command failed");
    Ok(())
}

pub struct Request {
    operation: Operation,
    expires: Instant,
    answer: oneshot::Sender<Value>,
}

// The pipe can close while a cloud file is downloaded or a previous
// worker is releasing its journal. Recheck at admission so a timed-out
// caller can retry without both submissions starting later.
pub(super) struct Receipt {
    expires: Instant,
    answer: oneshot::Sender<Value>,
}

impl Receipt {
    pub(super) fn expired(&self) -> bool {
        self.answer.is_closed() || Instant::now() >= self.expires
    }

    pub(super) fn reject(self, issue: &'static str) {
        let _ = self.answer.send(error(issue));
    }

    // Never hand an admission ticket or response channel to the blocking
    // reader. A cloud drive can hang long after the client disconnects.
    // Cancelling this wait frees the queue position even when the OS
    // cannot cancel the underlying read. The result is then discarded.
    pub(super) async fn while_connected<T>(
        &mut self,
        load: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        tokio::select! {
            biased;
            _ = self.answer.closed() => anyhow::bail!("submission cancelled"),
            _ = tokio::time::sleep_until(self.expires.into()) => anyhow::bail!("submission expired"),
            result = load => result,
        }
    }
}

// History traversal never blocks the winit event loop. Resolve the pin
// from its receipt rather than the file, which may have un-reloaded edits.
pub(super) fn history(home: &Path, mut response: Value, sessions: Option<bool>) -> Result<Value> {
    if let Some(titles) = sessions {
        // Resolve against the UI's actual pin, including unsaved draft
        // pins, even when 64 other journals have been modified since.
        let extra = response["pinned_session"].as_str().into_iter().chain(
            response["draft_sessions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str),
        );
        let extra = extra.chain(
            response["unsent_sessions"]
                .as_object()
                .into_iter()
                .flat_map(|counts| counts.keys())
                .map(String::as_str),
        );
        let recent = Session::recent_including(&home.join("agent"), 64, extra)?;
        // Preserve the ID array and keep display text out of ordinary
        // machine-readable status checks unless explicitly requested.
        if titles {
            response["session_titles"] = Value::Object(
                recent
                    .iter()
                    .map(|s| (s.id.clone(), json!(s.title)))
                    .collect(),
            );
        }
        let ids: Vec<_> = recent.into_iter().map(|s| s.id).collect();
        response["sessions"] = json!(ids);
    } else if let Some(pin) = response["pinned_session"].as_str() {
        let summary = Summary::read(home, pin)?;
        response["metrics"] = json!(summary.latest);
        response["outcome"] = json!(summary.outcome);
        response["compacted"] = json!(summary.compacted);
    }
    Ok(response)
}

async fn dispatch(
    home: &Path,
    proxy: &EventLoopProxy<Event>,
    mut operation: Operation,
    board: &Board,
    picture: Option<Picture>,
) -> Result<Value> {
    // The UI validates its current modal state and supplies the live pin.
    // Keep parsing, image decoding and the native commit off that thread.
    let drawing = match &mut operation {
        Operation::Annotate {
            session,
            display,
            action,
        } => Some((session.take(), display.take(), std::mem::take(action))),
        _ => None,
    };
    let sessions = match operation {
        Operation::Sessions { titles } => Some(titles),
        _ => None,
    };
    let context = operation == Operation::Context;
    let messages = match &operation {
        Operation::Messages {
            id,
            before,
            all_sessions,
            timeline: false,
            attach: false,
            open: false,
            play: false,
        } => Some((*all_sessions, id.clone(), before.clone())),
        _ => None,
    };
    // Only an explicit mic command can inspect endpoint identifiers.
    // The driver query can block and belongs off both the window thread
    // and the single-threaded IPC reactor. Following the system default
    // must remain possible even after a driver has stopped responding.
    let inputs = match &operation {
        Operation::Mic { device, .. } if device.as_deref() != Some("default") => {
            let Ok(inputs) = tokio::task::spawn_blocking(audio::inputs).await? else {
                return Ok(error("microphone_unavailable"));
            };
            if let Some(id) = device {
                if !inputs.devices.iter().any(|d| d.id == *id) {
                    return Ok(error("microphone_unavailable"));
                }
                None
            } else {
                Some(inputs)
            }
        }
        _ => None,
    };
    let (answer, wait) = oneshot::channel();
    let request = Request {
        operation,
        expires: Instant::now() + DEADLINE,
        answer,
    };
    proxy
        .send_event(Event::Control(request))
        .map_err(|_| anyhow::anyhow!("editor closed"))?;
    let mut response = wait.await?;
    if response["status"] == "ok"
        && let Some((session, display, action)) = drawing
    {
        let result = crate::annotations::remote(
            board,
            home,
            session,
            display,
            action,
            picture,
            response["default_session"].as_str().unwrap(),
        )
        .await;
        return Ok(match result {
            Ok(data) => json!({"status":"ok","session":data["isolation"],"data":data}),
            Err(e) if e.is::<cyberhand_computer_use::desktop::Takeover>() => error("user_stop"),
            Err(e) => json!({"status":"error","error":"annotation_failed","message":e.to_string()}),
        });
    }
    if response["status"] == "ok"
        && let Some((all, key, before)) = messages
    {
        let home = home.to_owned();
        return Ok(tokio::task::spawn_blocking(move || {
            crate::messages::inspect(
                &home,
                response["pinned_session"].as_str(),
                all,
                key.as_deref(),
                before.as_deref(),
            )
        })
        .await?
        .unwrap_or_else(|_| error("message_unavailable")));
    }
    if response["status"] == "ok"
        && let Some(inputs) = inputs
    {
        response["default_microphone"] = json!(inputs.default);
        response["microphones"] = Value::Array(
            inputs
                .devices
                .iter()
                .map(|device| json!({"id":device.id,"name":device.name}))
                .collect(),
        );
    }
    if response["status"] == "ok" && (sessions.is_some() || context && response["active"] == false)
    {
        let home = home.to_owned();
        return Ok(
            tokio::task::spawn_blocking(move || history(&home, response, sessions))
                .await?
                .unwrap_or_else(|_| error("history_unavailable")),
        );
    }
    Ok(response)
}

async fn serve(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    proxy: EventLoopProxy<Event>,
    board: Board,
) -> Result<()> {
    let body = timeout(Duration::from_secs(2), read(&mut stream, MAX_CALL)).await??;
    let response = match serde_json::from_slice::<Operation>(&body) {
        Err(_) => error("invalid_request"),
        Ok(operation) => {
            let home = cyberhand_config::home()?;
            let mut picture = None;
            if let Operation::Annotate { action, .. } = &operation
                && let [kind, file, ..] = action.as_slice()
                && kind == "image"
            {
                ensure!(file.is_empty(), "no image path on the wire");
                picture = Some(Picture::new(
                    timeout(DEADLINE, read(&mut stream, annotation::MAX_BYTES)).await??,
                )?);
            }
            // A disconnected client relinquishes a still-queued operation.
            // The reply channel closes before the UI can accept it.
            tokio::select! {
                biased;
                _ = stream.read_u8() => return Ok(()),
                result = timeout(DEADLINE, dispatch(&home, &proxy, operation, &board, picture)) => {
                    match result {
                        Ok(result) => result?,
                        Err(_) => error("timeout"),
                    }
                }
            }
        }
    };
    let mut bytes = serde_json::to_vec(&response)?;
    if bytes.len() > MAX_REPLY {
        bytes = serde_json::to_vec(&error("response_too_large"))?;
    }
    timeout(DEADLINE, write(&mut stream, &bytes)).await??;
    // Windows discards unread bytes when its server handle closes.
    // Wait for the reader to consume the response, never a second command.
    let _ = timeout(Duration::from_secs(1), stream.read_u8()).await;
    Ok(())
}

/// The dedicated current-thread reactor blocks on native I/O while idle.
/// Bound both partial frames and UI waiters. Dropping the server revokes
/// queued requests and releases the listener before the app returns.
pub struct Server {
    // Unlike a foreground turn, this I/O reactor is alive for the whole
    // app session. Metadata tasks are cancelled on application shutdown.
    pub handle: tokio::runtime::Handle,
    stop: Option<oneshot::Sender<()>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Server {
    pub fn start(proxy: EventLoopProxy<Event>, board: Board) -> Result<Self> {
        let runtime = runtime::runtime()?;
        let handle = runtime.handle().clone();
        let mut listener = {
            let _entered = runtime.enter();
            LocalListener::bind(&cyberhand_config::home()?, CHANNEL)?
        };
        let (stop, mut shutdown) = oneshot::channel();
        let worker = thread::Builder::new()
            .name("harness-control".into())
            .spawn(move || {
                runtime.block_on(async {
                    let mut active = JoinSet::new();
                    loop {
                        tokio::select! {
                            biased;
                            _ = &mut shutdown => break,
                            Some(_) = active.join_next(), if !active.is_empty() => {},
                            client = listener.accept(), if active.len() < 8 => {
                                let Ok(client) = client else { break };
                                active.spawn(serve(client, proxy.clone(),board.clone()));
                            }
                        }
                    }
                    // The event loop can exit immediately after accepting
                    // quit. Give already accepted clients time to read their
                    // final frame, without waiting on incomplete requests.
                    let _ = timeout(Duration::from_millis(300), async {
                        while active.join_next().await.is_some() {}
                    })
                    .await;
                });
                runtime.shutdown_timeout(Duration::from_millis(200));
            })?;
        Ok(Self {
            handle,
            stop: Some(stop),
            worker: Some(worker),
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl App {
    // A remote caller can disconnect while the first attachment is
    // hydrating. Schedule one wake at the existing pipe deadline even
    // with no visible windows. Never interrupt an admitted model turn or
    // a previous worker that is retiring for a queued Continue.
    pub(super) fn admission_deadline(&mut self) -> Option<Instant> {
        let receipt = self.engine.remote_submission.as_ref()?;
        let run = self.engine.run.as_ref()?;
        if run.admitted || run.stopping {
            return None;
        }
        if receipt.expired() {
            self.stop_request();
            return None;
        }
        Some(receipt.expires)
    }

    // An external message with its own text and paths does not borrow
    // the editor. Give each pipe its own receipt and reserve its position
    // before starting I/O. The user can keep typing or answering a card.
    fn steer_external(
        &self,
        id: &str,
        text: Option<String>,
        files: Vec<PathBuf>,
        mut receipt: Receipt,
    ) {
        use runtime::{Draft, Fragment};
        let Some(run) = self
            .engine
            .run
            .as_ref()
            .filter(|r| r.request_id == id && r.admitted && !r.stopping && r.duplex.is_none())
        else {
            let _ = receipt.answer.send(error("stale_request"));
            return;
        };
        let text = text.filter(|s| !s.trim().is_empty());
        if !valid_paths(&files) || !(1..=64).contains(&(files.len() + usize::from(text.is_some())))
        {
            let _ = receipt.answer.send(error("invalid_input"));
            return;
        }
        let control = run.control.clone();
        let Ok(ticket) = control.prepare_guidance() else {
            let _ = receipt.answer.send(error("stale_request"));
            return;
        };
        let io = !files.is_empty();
        let worker = self.engine.background.as_ref();
        if io && worker.is_none() {
            let _ = receipt.answer.send(error("cannot_submit"));
            return;
        }
        let mut status = self.remote_status();
        let draft = Draft {
            recording: None,
            parts: text
                .into_iter()
                .map(Fragment::Text)
                .chain(files.into_iter().map(Fragment::File))
                .collect(),
        };
        let deliver = move |message: Result<cyberhand::agent::Message>, receipt: Receipt| {
            if receipt.expired() {
                receipt.reject("timeout");
                return;
            }
            let result = message.and_then(|message| ticket.submit(message));
            let _ = receipt.answer.send(match result {
                Ok(()) => {
                    status["queued_messages"] = json!(control.queued_messages());
                    status
                }
                Err(_) => error("input_rejected"),
            });
        };
        if io {
            worker.expect("checked file worker").spawn(async move {
                // Detached reads still consume capacity after a timeout.
                // Bound those too, independently of the eight active pipes.
                static READERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
                let message = receipt
                    .while_connected(async move {
                        let permit = READERS.acquire().await?;
                        tokio::task::spawn_blocking(move || {
                            let _permit = permit;
                            draft.load()
                        })
                        .await?
                    })
                    .await;
                deliver(message, receipt);
            });
        } else {
            deliver(draft.load(), receipt);
        }
    }

    pub(super) fn submit_message(
        &mut self,
        text: Option<String>,
        files: Vec<PathBuf>,
        draft: bool,
        steer: Option<String>,
        live_screen: bool,
        receipt: &mut Option<Receipt>,
    ) -> Result<(), &'static str> {
        use runtime::{Draft, Fragment, Submission};
        let mode = match (steer.is_some(), live_screen) {
            (true, true) => return Err("invalid_input"),
            (true, false) => Submission::Steer,
            (false, true) if !self.controls.supports_live_screen() => {
                return Err("unsupported_live_screen");
            }
            (false, true) => Submission::LiveScreen,
            (false, false) => Submission::Start,
        };
        if self.engine.preparing
            || self.engine.dictation.is_some()
            || self.context.busy()
            // A correction targets a request ID. It does not consume
            // or answer the separate question channel on that request.
            || (self.pending_question() && mode != Submission::Steer)
            || self.input().device_state() != audio::State::Off
        {
            return Err("busy");
        }
        // A delayed start must never become guidance for an unrelated
        // task, and a delayed correction must never start a new task.
        match (&self.engine.run, &steer) {
            (Some(run), Some(id)) if &run.request_id == id && run.admitted && !run.stopping => {}
            (_, Some(_)) => return Err("stale_request"),
            (Some(_), None) => return Err("busy"),
            _ => {}
        }
        let parts = if draft {
            // An explicit --draft snapshots the same editor as Enter. A
            // pending clipboard conversion must not omit its attachment.
            if self.pasting.is_some() || self.insertion_pending() || self.encoding_snip {
                return Err("draft_pending");
            }
            let input = self.input();
            if text.is_some()
                || !files.is_empty()
                || input.native()
                || input.editing_command()
                || input.intent(true).is_none()
                || self.query_line().is_some()
            {
                return Err("draft_unavailable");
            }
            // Mirror Enter before allocating a backup: activate() also
            // refuses this draft. Enqueuing it first would keep the same
            // audio in both the editor and /unsent after a rejected read.
            if input.unsupported_audio() {
                return Err("unsupported_audio");
            }
            input.fragments()
        } else {
            if !valid_paths(&files) {
                return Err("invalid_input");
            }
            text.filter(|s| !s.trim().is_empty())
                .into_iter()
                .map(Fragment::Text)
                .chain(files.into_iter().map(Fragment::File))
                .collect()
        };
        if !(1..=64).contains(&parts.len()) {
            return Err("invalid_input");
        }
        let message = Draft {
            parts,
            recording: None,
        };
        if mode == Submission::Steer && message.requires_reader() {
            // --draft --steer owns the same editing snapshot as Enter.
            // Its later receipt must not claim another request's Continue.
            return self
                .stage_guidance(message, receipt)
                .map_err(|_| "cannot_submit");
        }
        self.engine
            .submit(&self.controls, message, mode)
            .map_err(|_| "cannot_submit")?;
        self.engine.preserve_draft = !draft;
        Ok(())
    }

    pub(super) fn answer_submission(&self, reply: Receipt, result: Result<(), &'static str>) {
        let _ = reply
            .answer
            .send(result.map_or_else(error, |_| self.remote_status()));
    }

    pub(super) fn acknowledge_submission(&mut self, result: Result<(), &'static str>) {
        if let Some(reply) = self.engine.remote_submission.take() {
            self.answer_submission(reply, result);
        }
    }

    /// Project only public, effective state. Never serialize the settings,
    /// draft, user questions, file paths, wake words or provider errors.
    fn remote_status(&self) -> Value {
        let c = &self.controls;
        let task = match self.input().task {
            Task::Idle => "idle",
            Task::Running => "running",
            Task::Stopping => "stopping",
            Task::Stopped => "stopped",
        };
        let voice = match c.voice() {
            Voice::Unavailable => "unavailable",
            Voice::Native => "native",
            Voice::Dictation => "dictation",
        };
        // Capability and current mode differ. A native audio model also
        // accepts typed turns. Report the recorder that the shortcuts control.
        let input = self.input();
        let mode = if input.native() {
            "voice"
        } else if input.recording() != audio::State::Off {
            "dictation"
        } else {
            "text"
        };
        // An open endpoint can still be negotiating the input format or
        // draining old packets. Only accepted samples make a take usable.
        let (recorder, ready, live_audio) = if let Some(editor) = &self.user_voice {
            editor.recording()
        } else if let Some(view) = self
            .delivery
            .as_ref()
            .filter(|v| v.has_take() && !self.editor_owns_recording())
        {
            (view.recording(), view.recording_ready(), view.live_audio())
        } else {
            let editor = self
                .preview
                .as_ref()
                .map(|v| &v.recorder)
                .or_else(|| self.resources.as_ref().map(|r| &r.recorder));
            (
                input.device_state(),
                editor.is_some_and(|r| r.snapshot().ready),
                editor.is_some_and(audio::Recorder::live_audio),
            )
        };
        let recording = match recorder {
            audio::State::Off => "off",
            audio::State::Listening => "listening",
            audio::State::Paused => "paused",
        };
        let shortcuts: serde_json::Map<_, _> = Shortcut::ALL
            .into_iter()
            .map(|kind| {
                (
                    kind.field().to_owned(),
                    json!(c.app.shortcut(kind).map(|key| key.label())),
                )
            })
            .collect();
        let conflicts: Vec<_> = self
            .shortcuts
            .unavailable
            .iter()
            .map(|key| key.field())
            .collect();
        let retry = self
            .engine
            .run
            .as_ref()
            .filter(|run| !run.stopping)
            .and_then(|r| r.control.retry_status())
            .map(|(attempt, delay)| json!({"attempt":attempt,"delay_ms":delay.as_millis()}));
        let waiting = self.pending_question();
        let compaction = self.compaction_state();
        let duplex = self.engine.duplex();
        // These indicators describe capture for sharing. Buffering still
        // collects samples and any authorized frames for later upload.
        // A network outage must never make the microphone look disabled.
        let calling = duplex.is_some_and(|s| s != audio::duplex::State::Connecting)
            && self.engine.run.as_ref().is_some_and(|run| !run.stopping);
        let mut status = json!({
            "status":"ok", "running":true, "pid":std::process::id(),
            "version":env!("CARGO_PKG_VERSION"), "visible":self.preview.is_some() && self.snip.is_none(),
            "snipping":self.snip.is_some(),
            "user_voice_recorder":self.user_voice.is_some(),
            "providers_visible":self.providers.as_ref().is_some_and(|e|e.visible()),
            "show_visible":self.show_visible(), "waiting_for_reply":waiting,
            "confirming_skip":self.delivery.as_ref().is_some_and(|v| v.confirming_skip()),
            "active":self.engine.run.is_some(), "task":task, "preparing":self.engine.preparing,
            "live_screen":self.engine.sharing_desktop() && !waiting && (duplex.is_none() || calling),
            "live_audio":live_audio || calling, "duplex":duplex,
            "request_id":self.engine.run.as_ref().map(|run| &run.request_id),
            "retry":retry, "config_valid":c.valid(),
            "model":(!c.selected.is_empty()).then_some(&c.selected),
            "pinned_session":c.app.pinned_session, "glass_cursor":c.app.glass_cursor,
            "glass_annotations":c.app.glass_annotations,
            "voice_input":voice, "input_mode":if duplex.is_some() {"duplex"}else{mode},
            "recording":if calling {"listening"}else{recording}, "recording_ready":ready,
            "speech":c.speech().is_some(), "voice_wake":self.wake_enabled(),
            "wake_state":self.wake_state(), "wake_failed":self.voice_failed,
            "transcribing":self.engine.dictation.is_some(),
            "shortcuts":shortcuts, "shortcut_fallback":c.wake_failed, "shortcut_conflicts":conflicts,
            "cache_ttl_minutes":c.cache_ttl_minutes(), "idle_compact":c.app.idle_compact,
            "compacting":compaction.is_some_and(|state| state.active()),
            "compaction_state":compaction
        });
        status["can_cancel_input"] = json!(self.engine.admission_target().is_some());
        status["last_failure"] = json!(self.last_failure());
        status["effort"] = json!(c.effective_effort());
        status["speed"] = json!(c.effective_speed());
        status["browser_controller"] = json!(self.engine.browsers.label());
        let active = self
            .engine
            .run
            .as_ref()
            .and_then(|r| r.control.active_profile());
        status["active_model"] = json!(active.as_ref().map(|p| &p.model));
        status["active_effort"] = json!(active.as_ref().and_then(|p| p.effort.as_deref()));
        status["active_speed"] = json!(active.as_ref().and_then(|p| p.speed.as_deref()));
        status["active_ultrahand"] = json!(self.engine.run.as_ref().map(|r| r.ultrahand));
        status["active_persistent"] = json!(self.engine.run.as_ref().map(|r| r.persistent));
        let channel_pending = self.channel_pending(active.as_ref());
        status["channel_pending"] = json!(channel_pending);
        status["profile_pending"] = json!(
            channel_pending
                || self.modes_pending()
                || active.as_ref().map_or_else(
                    || {
                        c.bound_input
                            .as_ref()
                            .is_some_and(|p| p.model != c.selected)
                    },
                    |p| c.differs_from(p),
                )
        );
        status["reload_pending"] = json!(self.reload_later.is_some());
        status["preparing_messages"] = json!(self.outbox.loading());
        status["unsent_drafts"] = json!(self.outbox.count_for(c.app.pinned_session.as_deref()));
        status["total_unsent_drafts"] = json!(self.outbox.unsent());
        // Activity is a fixed, localized work phase. Session titles and
        // model-proposed pointer captions stay out of default status JSON.
        if let Some(run) = &self.engine.run {
            status["activity"] = json!(run.control.activity().summary);
        }
        status["queued_messages"] = json!(
            self.engine
                .run
                .as_ref()
                .map_or(0, |r| r.control.queued_messages())
        );
        // Expose enough editor state for keyboard and CLI clients to
        // coordinate actions without returning draft or presentation text.
        let message = self
            .delivery
            .as_ref()
            .filter(|v| v.visible())
            .and_then(|v| v.position());
        status["viewing_message"] = json!(message.is_some());
        status["unavailable_services"] = json!(c.unavailable_services());
        if let Some(issue) = c.issue {
            use crate::controls::SelectionIssue;
            status["selection_error"] = match issue {
                SelectionIssue::Missing => json!("model_unavailable"),
                SelectionIssue::Speed => {
                    status["speeds"] = json!(c.speed_levels());
                    json!("unsupported_speed")
                }
                SelectionIssue::Effort => {
                    status["efforts"] = json!(c.effort_levels());
                    json!("unsupported_effort")
                }
            };
        }
        // Keep the same one-based page number across hide and restore.
        // A historical message has its own stable ID and never changes
        // which live page a client will recover with `shows` without a page.
        let pages = self.show_pages();
        status["show_count"] = json!(pages.count);
        status["show_index"] = json!((pages.count > 0).then_some(pages.index + 1));
        status["show_hidden"] = json!(self.shows_hidden());
        status["message_id"] = json!(message.map(|at| at.key()));
        status["timeline"] = json!(self.preview.as_ref().and_then(|v| v.panel.timeline_scope()));
        status["replaying"] = json!(self.replaying());
        status["attachments"] = json!(input.files.len());
        status["parked_drafts"] = json!(self.drafts.len());
        status["editing_command"] = json!(input.editing_command() || self.query_line().is_some());
        status["traffic_lights"] = json!(c.app.traffic_lights);
        status["uniform_text"] = json!(c.app.uniform_text);
        status["frosted_glass"] = json!(c.app.frosted_glass);
        status["smooth_pointer"] = json!(c.app.smooth_pointer);
        status["ultrahand"] = json!(c.ultrahand());
        status["supports_persistent"] = json!(c.supports_persistent());
        status["persistent"] = json!(c.persistent());
        status["keep_open_after_send"] = json!(c.app.keep_open_after_send);
        status["auto_record_next_turn"] = json!(c.app.auto_record_next_turn);
        status["next_recording_pending"] = json!(input.next_take_pending());
        status
    }

    pub(super) fn control(&mut self, events: &ActiveEventLoop, request: Request) {
        let Request {
            operation,
            expires,
            answer,
        } = request;
        if answer.is_closed() || Instant::now() >= expires {
            return;
        }
        // Native window events can change the recording state before
        // winit reaches about_to_wait. Report a state that is already
        // usable, including any conflicts in its newly active shortcuts.
        self.sync_shortcuts();
        if self.user_voice.is_some()
            && !matches!(
                operation,
                Operation::Status
                    | Operation::UserVoiceRecorder
                    | Operation::Recall
                    | Operation::Focus
                    | Operation::Hide
                    | Operation::HideAll
                    | Operation::ForceStop
                    | Operation::VoiceWake {
                        value: Switch::Off,
                        ..
                    }
            )
        {
            let _ = answer.send(error("busy"));
            return;
        }
        if self.snip.is_some() {
            match operation {
                Operation::Status
                | Operation::Tasks
                | Operation::Context
                | Operation::VoiceWake {
                    value: Switch::Off, ..
                }
                | Operation::AutoRecordNextTurn {
                    value: Switch::Off, ..
                }
                | Operation::Result { .. } => {}
                Operation::ForceStop | Operation::Stop { .. } | Operation::HideAll => {
                    self.end_snip(false, None)
                }
                _ => {
                    let _ = answer.send(error("busy"));
                    return;
                }
            }
        }
        let response = match operation {
            Operation::Recall => self
                .execute(events, Command::Show)
                .map(|_| self.remote_status()),
            Operation::Providers => self.open_providers(events).map(|_| self.remote_status()),
            Operation::UserVoiceRecorder if self.user_voice_busy() => Ok(error("busy")),
            Operation::UserVoiceRecorder => {
                self.open_user_voice(events).map(|_| self.remote_status())
            }
            Operation::ForceStop if self.user_voice.is_some() => {
                self.close_user_voice();
                Ok(self.control_state(Operation::ForceStop))
            }
            Operation::Messages {
                id,
                before,
                all_sessions: all,
                timeline,
                attach,
                open,
                play,
            } => {
                use crate::messages::View;
                if ((play || attach) && id.is_none())
                    || (attach && (open || play || timeline))
                    || (timeline && (open || play))
                    || (before.is_some() && (open || play || timeline || id.is_some()))
                {
                    Ok(error("invalid_message"))
                } else if open || play || timeline || attach {
                    let target = if attach {
                        View::Attach {
                            all,
                            key: id.unwrap(),
                        }
                    } else if timeline {
                        View::Timeline { all, selected: id }
                    } else {
                        View::Card { all, key: id }
                    };
                    self.browse(events, target, play, Some(answer));
                    return;
                } else {
                    Ok(json!({"status":"ok","pinned_session":self.controls.app.pinned_session}))
                }
            }
            Operation::Continue => {
                // A stopped worker may still own the journal for its closing
                // report. Only the replacement's Ready event has a useful
                // request ID, including for a command issued during cleanup.
                if self.engine.preparing
                    || self.engine.dictation.is_some()
                    || self.input().device_state() != audio::State::Off
                {
                    Ok(error("busy"))
                } else if self.input().task != Task::Stopped || self.enqueue(None).is_err() {
                    Ok(error("cannot_continue"))
                } else {
                    self.engine.remote_submission = Some(Receipt { expires, answer });
                    return;
                }
            }
            Operation::Send {
                text,
                attach,
                draft: false,
                steer: Some(id),
                live_screen: false,
            } => {
                self.steer_external(&id, text, attach, Receipt { expires, answer });
                return;
            }
            Operation::Send {
                text,
                attach,
                draft,
                steer,
                live_screen,
            } => {
                let mut reply = Some(Receipt { expires, answer });
                match self.submit_message(text, attach, draft, steer, live_screen, &mut reply) {
                    // A successful spawn does not prove that attachments
                    // or model modalities passed validation. Acknowledge
                    // only when the agent has actually accepted the turn.
                    Ok(()) => {
                        self.engine.remote_submission = reply;
                        if !self.engine.preparing && self.admitted(events).is_err() {
                            self.acknowledge_submission(Err("window_unavailable"));
                        }
                    }
                    Err(reason) => {
                        if let Some(reply) = reply {
                            reply.reject(reason);
                        }
                    }
                }
                return;
            }
            Operation::Unsent => Ok(match self.restore_unsent() {
                Ok(()) => self.remote_status(),
                Err(reason) => error(reason),
            }),
            Operation::Attach { files, focus } => {
                let editing = self.input().editing_command()
                    || !self.input().pending.is_empty()
                    || self.query_line().is_some()
                    || self
                        .preview
                        .as_ref()
                        .is_some_and(|v| v.panel.settings || (focus && v.showcase.is_some()));
                if self.engine.duplex().is_some()
                    || self.engine.preparing
                    || self.engine.dictation.is_some()
                    || editing
                    || (focus && self.pending_question())
                {
                    Ok(error("busy"))
                } else if files.is_empty() || !valid_paths(&files) {
                    Ok(error("invalid_input"))
                } else if focus && self.show(events).is_err() {
                    // File managers pass the exact selection as separate
                    // arguments. Reveal before inserting so a failed
                    // activation never silently appends files to a draft.
                    Ok(error("window_unavailable"))
                } else {
                    let input = self
                        .preview
                        .as_mut()
                        .map_or(&mut self.parked, |v| &mut v.input);
                    let added = input.attach_files(files);
                    if let Some(view) = &mut self.preview {
                        view.update();
                    }
                    Ok(if added {
                        self.remote_status()
                    } else {
                        error("not_attached")
                    })
                }
            }
            Operation::Focus => self.focus_surface(events).map(|_| self.remote_status()),
            // A repeated IPC request could be a transport retry, so it
            // cannot serve as the second gesture to skip a question.
            // An older notice in front of that question is safe to close.
            Operation::Dismiss if self.pending_question() && !self.notice_visible() => {
                Ok(error("reply_required"))
            }
            Operation::Dismiss => self.dismiss(events).map(|_| self.remote_status()),
            Operation::DismissAll => self.dismiss_all(events).map(|_| self.remote_status()),
            Operation::HideShows => self.hide_shows().map(|_| self.remote_status()),
            Operation::Shows { page } => {
                let pages = self.show_pages();
                if pages.count == 0 || page.is_some_and(|n| n == 0 || n > pages.count) {
                    Ok(error("show_unavailable"))
                } else {
                    self.restore_page(events, page.map_or(pages.index, |n| n - 1))
                        .map(|_| self.remote_status())
                }
            }
            Operation::HideAll if !self.controls.available => Ok(error("cannot_hide")),
            Operation::HideAll => self
                .execute(events, Command::Key(Shortcut::HideAll))
                .map(|_| self.remote_status()),
            Operation::Quit => {
                let input = self.input();
                if self.engine.preparing
                    || self.engine.run.is_some()
                    || self.engine.dictation.is_some()
                    || self.context.busy()
                    || self.outbox.unsent() != 0
                    || self.insertion_pending()
                    || self.encoding_snip
                    || self.pasting.is_some()
                    || !matches!(input.task, Task::Idle | Task::Stopped)
                    || input.device_state() != audio::State::Off
                    || self.pending_question()
                {
                    Ok(error("busy"))
                } else if self.providers.as_ref().is_some_and(|e| e.dirty())
                    || self.drafts.len() != 0
                    || !input.empty()
                    || self.query_line().is_some()
                {
                    Ok(error("draft_pending"))
                } else {
                    // A stopped task has released its journal. There is
                    // nothing to discard after the draft checks above.
                    // Do not open a confirmation window for a headless
                    // client or require it to resume just to exit.
                    self.execute(events, Command::ConfirmExit)
                        .map(|_| json!({"status":"ok","quitting":true}))
                }
            }
            // Hide can quit a foreground-only app. A remote caller does
            // not own the editor draft, so never fall through to that path.
            Operation::Hide if !self.controls.available => Ok(error("cannot_hide")),
            // Parking the editor preserves its exact input through
            // admission. An in-progress transcript still needs a live
            // insertion target, so do not silently cancel it over IPC.
            Operation::Hide if self.engine.dictation.is_some() => Ok(error("busy")),
            Operation::Hide => self
                .execute(events, Command::Hide)
                .map(|_| self.remote_status()),
            op => Ok(self.control_state(op)),
        };
        let _ = answer.send(response.unwrap_or_else(|_| error("window_unavailable")));
    }

    fn control_state(&mut self, operation: Operation) -> Value {
        use Operation::*;
        let taking_input = self.engine.preparing
            || self.engine.dictation.is_some()
            || self.input().device_state() != audio::State::Off;
        let busy = taking_input || self.engine.run.is_some() || self.context.busy();
        match operation {
            Focus
            | Recall
            | UserVoiceRecorder
            | Providers
            | Hide
            | HideAll
            | Dismiss
            | DismissAll
            | Shows { .. }
            | HideShows
            | Quit
            | Continue
            | Send { .. }
            | Attach { .. }
            | Unsent
            | Messages { .. } => {
                unreachable!("event loop action")
            }
            Result { id } => {
                if self
                    .engine
                    .run
                    .as_ref()
                    .is_some_and(|r| r.admitted && r.request_id == id)
                {
                    return json!({"status":"ok","request_id":id,"active":true,"result":null});
                }
                if let Some(turn) = &self.engine.last_result
                    && turn.request_id == id
                {
                    return json!({"status":"ok","request_id":id,"active":false,"result":turn.report});
                }
                return error("stale_request");
            }
            Question => {
                return self
                    .question_details()
                    .unwrap_or_else(|| error("no_question"));
            }
            Answer {
                id,
                text,
                choice,
                cancel,
            } => {
                if let Err(code) = self.respond_to_question(&id, text, choice, cancel) {
                    return error(code);
                }
            }
            Status => return self.remote_status(),
            Sessions { .. } => {
                let mut status = self.remote_status();
                status["draft_sessions"] = json!(self.drafts.sessions().collect::<Vec<_>>());
                status["unsent_sessions"] = json!(self.outbox.sessions());
                return status;
            }
            Rename { title } => {
                if cyberhand_computer_use::session::title::manual_title(&title).is_err() {
                    return error("invalid_title");
                }
                let Ok(name) = self.rename_session(&title) else {
                    return error("session_unavailable");
                };
                self.refresh_sessions();
                return json!({"status":"ok","pinned_session":self.controls.app.pinned_session,"title":name});
            }
            Annotate { .. } => {
                let id = self
                    .controls
                    .app
                    .pinned_session
                    .as_ref()
                    .unwrap_or_else(|| {
                        self.engine
                            .unpinned_drawing
                            .get_or_init(|| uuid::Uuid::new_v4().to_string())
                    });
                return json!({"status":"ok","default_session":id});
            }
            Model { profile: None, .. } => {
                let mut reply = self.remote_status();
                reply["models"] = json!(self.controls.profile_ids());
                return reply;
            }
            Speed { tier: None, .. } => {
                let mut reply = self.remote_status();
                reply["speeds"] = json!(self.controls.speed_levels());
                reply["default_speed"] = json!(self.controls.default_speed());
                return reply;
            }
            Effort { level: None, .. } => {
                let mut reply = self.remote_status();
                reply["efforts"] = json!(self.controls.effort_levels());
                reply["default_effort"] = json!(self.controls.default_effort());
                return reply;
            }
            Context => {
                let mut reply = self.remote_status();
                reply["context_window"] = json!(self.controls.context_window());
                reply["metrics"] = json!(self.metrics());
                if self.engine.run.is_some() {
                    reply["outcome"] = json!("running");
                }
                return reply;
            }
            Tasks => {
                let mut reply = self.remote_status();
                reply["browsers"] = json!(self.engine.browsers.tasks());
                reply["tasks"] = json!(
                    self.engine
                        .run
                        .as_ref()
                        .map(|r| r.control.tasks())
                        .unwrap_or_default()
                );
                return reply;
            }
            Mic { device: None, .. } => {
                let mut reply = self.remote_status();
                reply["microphone"] = json!(self.controls.app.microphone);
                return reply;
            }
            Shortcut {
                ref name, ref keys, ..
            } if keys.is_empty() => {
                let mut reply = self.remote_status();
                let mut bindings = serde_json::Map::new();
                for kind in crate::Shortcut::ALL {
                    if name.as_deref().is_none_or(|n| n == kind.field()) {
                        let value = self.controls.app.shortcut(kind).map(|w| {
                            json!({
                                "keys":w.keys.iter().map(ToString::to_string).collect::<Vec<_>>(),
                                "interval_ms":w.interval_ms
                            })
                        });
                        bindings.insert(kind.field().to_owned(), json!(value));
                    }
                }
                if bindings.is_empty() {
                    return error("invalid_shortcut");
                }
                reply["bindings"] = Value::Object(bindings);
                return reply;
            }
            // Retargeting the journal is distinct from changing a model
            // preference. Only an idle user can redirect a conversation.
            New | Resume { .. } if busy => {
                return error("busy");
            }
            Mic {
                device: Some(device),
                temporary,
            } => {
                let id = (device != "default").then_some(device);
                let mut reply = self.control_setting(Setting::Microphone(id), temporary);
                if reply["status"] == "ok" {
                    reply["microphone"] = json!(self.controls.app.microphone);
                }
                return reply;
            }
            GlassCursor { value, temporary } => {
                return self.control_setting(Setting::Glass(value == Switch::On), temporary);
            }
            GlassAnnotations { value, temporary } => {
                return self
                    .control_setting(Setting::GlassAnnotations(value == Switch::On), temporary);
            }
            TrafficLights { value, temporary } => {
                return self
                    .control_setting(Setting::TrafficLights(value == Switch::On), temporary);
            }
            UniformText { value, temporary } => {
                return self.control_setting(Setting::UniformText(value == Switch::On), temporary);
            }
            FrostedGlass { value, temporary } => {
                return self.control_setting(Setting::FrostedGlass(value == Switch::On), temporary);
            }
            Ultrahand { value, temporary } => {
                let Some(value) = value else {
                    return self.remote_status();
                };
                return self.control_setting(Setting::Ultrahand(value == Switch::On), temporary);
            }
            Persistent { value, temporary } => {
                if !self.controls.supports_persistent() {
                    return error("persistent_unavailable");
                }
                let Some(value) = value else {
                    return self.remote_status();
                };
                let setting =
                    Setting::Persistent(self.controls.selected.clone(), value == Switch::On);
                return self.control_setting(setting, temporary);
            }
            SmoothPointer { value, temporary } => {
                return self
                    .control_setting(Setting::SmoothPointer(value == Switch::On), temporary);
            }
            KeepOpenAfterSend { value, temporary } => {
                return self
                    .control_setting(Setting::KeepOpenAfterSend(value == Switch::On), temporary);
            }
            AutoRecordNextTurn { value, temporary } => {
                return self
                    .control_setting(Setting::AutoRecordNextTurn(value == Switch::On), temporary);
            }
            VoiceWake { value, temporary } => {
                if self.controls.app.voice_wake.is_none() {
                    return error("voice_wake_unconfigured");
                }
                if value == Switch::On && !self.controls.valid() {
                    return error("invalid_config");
                }
                return self.control_setting(Setting::VoiceWake(value == Switch::On), temporary);
            }
            Shortcut {
                name,
                keys,
                interval_ms,
                temporary,
            } => {
                let Ok(setting) =
                    shortcut_setting(name.as_deref().unwrap_or_default(), &keys, interval_ms)
                else {
                    return error("invalid_shortcut");
                };
                return self.control_setting(setting, temporary);
            }
            Reload => {
                let result = self.change_profile(Command::Reload);
                if result.is_ok() && self.reload_later.is_some() {
                    self.sync_tray();
                    return self.remote_status();
                }
                if result.is_err() || !self.controls.valid() {
                    self.sync_tray();
                    let mut reply = self.remote_status();
                    reply["error"] = json!("invalid_config");
                    reply["status"] = json!("error");
                    return reply;
                }
                self.sync_shortcuts();
                if self.controls.wake_failed || !self.shortcuts.unavailable.is_empty() {
                    self.sync_tray();
                    let mut reply = self.remote_status();
                    reply["status"] = json!("error");
                    reply["error"] = json!("shortcut_conflict");
                    return reply;
                }
            }
            Model {
                profile: Some(id),
                temporary,
            } => {
                if self
                    .change_profile(Command::Apply(Setting::Model(id), !temporary))
                    .is_err()
                {
                    return error("model_unavailable");
                }
            }
            Speed {
                tier: Some(tier),
                temporary,
            } => {
                let setting = Setting::Speed(
                    self.controls.selected.clone(),
                    (tier != "default").then_some(tier),
                );
                if self
                    .change_profile(Command::Apply(setting, !temporary))
                    .is_err()
                {
                    return error("speed_unavailable");
                }
            }
            Effort {
                level: Some(level),
                temporary,
            } => {
                let setting = Setting::Effort(
                    self.controls.selected.clone(),
                    (level != "default").then_some(level),
                );
                if self
                    .change_profile(Command::Apply(setting, !temporary))
                    .is_err()
                {
                    return error("effort_unavailable");
                }
            }
            New | Resume { .. } => {
                let target = match operation {
                    Resume { id } => Some(id),
                    _ => None,
                };
                if let Err(problem) = self.change_pin(target) {
                    return error(if problem.is::<crate::drafts::Full>() {
                        "draft_capacity"
                    } else {
                        "session_unavailable"
                    });
                }
            }
            BrowserShow { id, close } => {
                if !self.engine.browsers.review(&id, !close) {
                    return error("unknown_browser_review");
                }
            }
            BrowserResume { id, pause_id, step } => {
                if !self.engine.browsers.resume(&id, &pause_id, step) {
                    return error("unknown_browser_pause");
                }
            }
            Stop { id: Some(id) } => {
                if !self.engine.browsers.stop(&id)
                    && !self
                        .engine
                        .run
                        .as_ref()
                        .is_some_and(|run| run.control.stop_task(&id).is_ok())
                {
                    return error("unknown_task");
                }
            }
            Stop { id: None } => {
                if self.engine.run.is_none() && !self.context.busy() {
                    return error("no_active_request");
                }
                self.stop_request();
            }
            ForceStop => self.emergency_stop(),
            Compact { focus } => {
                if taking_input || self.context.busy() {
                    return error("busy");
                }
                if focus
                    .as_ref()
                    .is_some_and(|f| f.trim().is_empty() || f.len() > 4096)
                {
                    return error("invalid_focus");
                }
                if let Some(run) = &self.engine.run {
                    if run.control.compact(focus).is_err() {
                        return error("busy");
                    }
                } else if !self.controls.valid()
                    || self.controls.selected.is_empty()
                    || self.controls.app.pinned_session.is_none()
                    || self
                        .start_compaction(compaction::Request::Manual(focus), None, false)
                        .is_err()
                {
                    return error("cannot_compact");
                }
            }
        }
        self.sync_shortcuts();
        self.sync_tray();
        self.remote_status()
    }

    // The native picker probes a shortcut before changing the file.
    // Reuse the entire transaction, including release on write failure
    // and immediate revocation of voice wake even if saving fails.
    fn control_setting(&mut self, setting: Setting, temporary: bool) -> Value {
        let result = self.apply(setting, !temporary);
        if let Some(v) = &mut self.preview {
            v.profile_changed(&self.controls);
        }
        self.sync_shortcuts();
        self.sync_tray();
        match result {
            Ok(()) => self.remote_status(),
            Err(SettingsError::Register(_)) => error("shortcut_conflict"),
            Err(SettingsError::PersistentUnavailable) => error("persistent_unavailable"),
            Err(SettingsError::Annotations(_)) => error("annotation_unavailable"),
            Err(SettingsError::Save(_)) => error("save_failed"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Args, Operation::Control};
    use clap::Parser;

    #[test]
    fn typed_control_commands_do_not_launch_a_second_editor() {
        let cases = [
            (vec!["status"], Operation::Status),
            (
                vec!["persistent", "on", "--temporary"],
                Operation::Persistent {
                    value: Some(Switch::On),
                    temporary: true,
                },
            ),
            (
                vec!["uniform-text", "on", "--temporary"],
                Operation::UniformText {
                    value: Switch::On,
                    temporary: true,
                },
            ),
            (
                vec!["traffic-lights", "off"],
                Operation::TrafficLights {
                    value: Switch::Off,
                    temporary: false,
                },
            ),
            (
                vec!["frosted-glass", "on"],
                Operation::FrostedGlass {
                    value: Switch::On,
                    temporary: false,
                },
            ),
            (
                vec!["glass-annotations", "off", "--temporary"],
                Operation::GlassAnnotations {
                    value: Switch::Off,
                    temporary: true,
                },
            ),
            (
                vec![
                    "annotate",
                    "--display",
                    "left",
                    "copy",
                    "-40",
                    "0",
                    "--layer",
                    "notes",
                ],
                Operation::Annotate {
                    session: None,
                    display: Some("left".into()),
                    action: ["copy", "-40", "0", "--layer", "notes"]
                        .map(String::from)
                        .to_vec(),
                },
            ),
            (vec!["show"], Operation::Focus),
            (vec!["unsent"], Operation::Unsent),
            (vec!["shows"], Operation::Shows { page: None }),
            (vec!["shows", "2"], Operation::Shows { page: Some(2) }),
            (vec!["hide-shows"], Operation::HideShows),
            (vec!["dismiss"], Operation::Dismiss),
            (vec!["dismiss-all"], Operation::DismissAll),
            (
                vec!["messages", "id", "--attach", "--all-sessions"],
                Operation::Messages {
                    id: Some("id".into()),
                    before: None,
                    all_sessions: true,
                    timeline: false,
                    open: false,
                    play: false,
                    attach: true,
                },
            ),
            (vec!["quit"], Operation::Quit),
            (vec!["result", "id"], Operation::Result { id: "id".into() }),
            (
                vec!["attach", "--focus", "--", "-notes", "two words"],
                Operation::Attach {
                    focus: true,
                    files: vec!["-notes".into(), "two words".into()],
                },
            ),
            (
                vec!["attach", "sample.png"],
                Operation::Attach {
                    focus: false,
                    files: vec!["sample.png".into()],
                },
            ),
            (
                vec!["send", "--draft"],
                Operation::Send {
                    text: None,
                    attach: vec![],
                    draft: true,
                    steer: None,
                    live_screen: false,
                },
            ),
            (vec!["question"], Operation::Question),
            (
                vec!["send", "--live-screen", "look"],
                Operation::Send {
                    text: Some("look".into()),
                    attach: vec![],
                    draft: false,
                    steer: None,
                    live_screen: true,
                },
            ),
            (
                vec!["mic"],
                Operation::Mic {
                    device: None,
                    temporary: false,
                },
            ),
            (
                vec!["microphone", "default", "--temporary"],
                Operation::Mic {
                    device: Some("default".into()),
                    temporary: true,
                },
            ),
            (
                vec!["voice-wake", "off"],
                Operation::VoiceWake {
                    value: Switch::Off,
                    temporary: false,
                },
            ),
            (
                vec!["glass-cursor", "on"],
                Operation::GlassCursor {
                    value: Switch::On,
                    temporary: false,
                },
            ),
            (
                vec!["smooth-pointer", "off", "--temporary"],
                Operation::SmoothPointer {
                    value: Switch::Off,
                    temporary: true,
                },
            ),
            (
                vec!["keep-open-after-send", "on"],
                Operation::KeepOpenAfterSend {
                    value: Switch::On,
                    temporary: false,
                },
            ),
            (
                vec!["auto-record-next-turn", "off", "--temporary"],
                Operation::AutoRecordNextTurn {
                    value: Switch::Off,
                    temporary: true,
                },
            ),
            (
                vec!["shortcuts"],
                Operation::Shortcut {
                    name: None,
                    keys: vec![],
                    interval_ms: None,
                    temporary: false,
                },
            ),
            (
                vec![
                    "shortcut",
                    "wake",
                    "alt+k",
                    "alt+k",
                    "--interval-ms",
                    "350",
                    "--temporary",
                ],
                Operation::Shortcut {
                    name: Some("wake".into()),
                    keys: vec!["alt+k".into(), "alt+k".into()],
                    interval_ms: Some(350),
                    temporary: true,
                },
            ),
            (
                vec!["answer", "id", "--cancel"],
                Operation::Answer {
                    id: "id".into(),
                    text: None,
                    choice: None,
                    cancel: true,
                },
            ),
            (vec!["pin", "id"], Operation::Resume { id: "id".into() }),
            (
                vec!["model", "p/m", "--temporary"],
                Operation::Model {
                    profile: Some("p/m".into()),
                    temporary: true,
                },
            ),
            (
                vec!["effort", "default"],
                Operation::Effort {
                    level: Some("default".into()),
                    temporary: false,
                },
            ),
            (
                vec!["stop", "id"],
                Operation::Stop {
                    id: Some("id".into()),
                },
            ),
            (vec!["force-stop"], Operation::ForceStop),
            (vec!["usage"], Operation::Context),
            (
                vec!["compact", "retain ids"],
                Operation::Compact {
                    focus: Some("retain ids".into()),
                },
            ),
            (vec!["retry"], Operation::Continue),
        ];
        for (args, expected) in cases {
            let parsed = Args::try_parse_from(std::iter::once("chh").chain(args)).unwrap();
            let Some(Control(op)) = parsed.command else {
                panic!("missing control command")
            };
            assert_eq!(op, expected);
            assert_eq!(
                serde_json::from_slice::<Operation>(&serde_json::to_vec(&op).unwrap()).unwrap(),
                expected
            );
        }
        for args in [
            ["--background", "reload"],
            ["effort", "--temporary"],
            ["status", "unexpected"],
            ["answer", "id"],
        ] {
            assert!(Args::try_parse_from(std::iter::once("chh").chain(args)).is_err());
        }
        for args in [
            vec!["chh", "mic", "--temporary"],
            vec!["chh", "shortcut", "wake", "--interval-ms", "30"],
            vec!["chh", "glass-cursor", "yes"],
            vec!["chh", "send", "--draft", "new"],
            vec!["chh", "send", "--desktop-video", "look"],
            vec!["chh", "send", "--live-screen", "--steer", "id", "new"],
            vec!["chh", "messages", "--attach"],
            vec!["chh", "messages", "id", "--attach", "--play"],
            vec!["chh", "messages", "id", "--attach", "--timeline"],
            vec!["chh", "answer", "id", "yes", "--cancel"],
            vec!["chh", "answer", "id", "--choice", "1", "--cancel"],
        ] {
            assert!(Args::try_parse_from(args).is_err());
        }
        assert!(!valid_paths(&["relative.jpg".into()]));
        assert!(serde_json::from_str::<Operation>(r#"{"command":"shell"}"#).is_err());
        assert!(
            serde_json::from_str::<Operation>(r#"{"command":"stop","id":null,"script":"extra"}"#)
                .is_err()
        );
    }

    #[test]
    fn shortcut_commands_keep_disabled_presets_and_validate_the_complete_sequence() -> Result<()> {
        let keys = ["alt+x".into(), "alt+x".into()];
        let Setting::Shortcut(Shortcut::Wake, Some(wake)) =
            shortcut_setting("wake", &keys, Some(350))?
        else {
            panic!()
        };
        assert_eq!(wake.interval_ms, 350);
        assert_eq!(wake.label(), "Alt+X  →  Alt+X");
        assert_eq!(
            shortcut_setting("dismiss_all", &["off".into()], None)?,
            Setting::Shortcut(Shortcut::DismissAll, None)
        );
        assert_eq!(
            shortcut_setting("dismiss_all", &["default".into()], None)?,
            Setting::Shortcut(Shortcut::DismissAll, Some(Shortcut::DismissAll.preset()))
        );
        assert_eq!(
            shortcut_setting("snip", &["default".into()], None)?,
            Setting::Shortcut(Shortcut::Snip, None)
        );
        assert_eq!(
            shortcut_setting("wake", &["off".into()], None)?,
            Setting::Shortcut(Shortcut::Wake, None)
        );
        assert!(shortcut_setting("wake", &keys, Some(0)).is_err());
        assert!(shortcut_setting("wake", &["x".into()], None).is_err());
        assert!(shortcut_setting("missing", &keys, None).is_err());
        assert!(shortcut_setting("wake", &["off".into()], Some(100)).is_err());
        Ok(())
    }

    #[test]
    fn results_exclude_diagnostics_and_expire_with_their_request() {
        let mut app = App::default();
        let report = public_result(
            json!({"status":"handoff","reason":"user_stop","message":"stopped",
            "cleanup_errors":{"input":"private endpoint"},"extra":"private"}),
        );
        assert_eq!(
            report,
            json!({"status":"handoff","reason":"user_stop","message":"stopped"})
        );
        app.engine.last_result = Some(crate::runtime::TurnResult {
            request_id: "current".into(),
            report,
            failure: None,
        });
        assert!(app.remote_status()["last_failure"].is_null());
        assert!(!app.remote_status().to_string().contains("user_stop"));
        assert_eq!(
            app.control_state(Operation::Result { id: "old".into() })["error"],
            "stale_request"
        );
        assert_eq!(
            app.control_state(Operation::Result {
                id: "current".into()
            })["result"]["reason"],
            "user_stop"
        );
        let large = public_result(json!({"message":"b".repeat(MAX_REPLY)}));
        assert_eq!(large["error"], "response_too_large");
    }

    #[tokio::test]
    async fn abandoning_an_ipc_reader_drops_its_queue_slot_before_the_file_returns() {
        for disconnect in [false, true] {
            let (answer, client) = oneshot::channel();
            let mut receipt = Receipt {
                answer,
                expires: Instant::now()
                    + if disconnect {
                        DEADLINE
                    } else {
                        Duration::from_millis(20)
                    },
            };
            let (slot, released) = oneshot::channel::<()>();
            let (allow_read, file) = oneshot::channel::<()>();
            let (started, reading) = oneshot::channel();
            let worker = tokio::spawn(async move {
                // The detached reader outlives the expired request. A
                // queued follow-up can run without releasing allow_read.
                let read = tokio::spawn(async move {
                    let _ = started.send(());
                    file.await
                });
                let result = receipt.while_connected(async { Ok(read.await??) }).await;
                drop(slot);
                result
            });
            reading.await.unwrap();
            if disconnect {
                drop(client);
            }
            assert!(
                timeout(Duration::from_secs(1), released)
                    .await
                    .unwrap()
                    .is_err()
            );
            assert!(worker.await.unwrap().is_err());
            allow_read.send(()).unwrap();
        }
    }

    #[tokio::test]
    async fn no_listener_and_incomplete_frames_are_distinct() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let absent = exchange(dir.path(), Operation::Status).await?;
        assert_eq!(absent["error"], "not_running");
        for (magic, count) in [(MAGIC, 0), (MAGIC, MAX_CALL + 1), (MAGIC, 2), (*b"CHU1", 1)] {
            let mut frame = magic.to_vec();
            frame.extend_from_slice(&(count as u32).to_le_bytes());
            frame.push(42);
            assert!(read(&mut &frame[..], MAX_CALL).await.is_err());
        }
        let mut listener = LocalListener::bind(dir.path(), CHANNEL)?;
        let peer = async {
            let mut stream = listener.accept().await?;
            let bytes = read(&mut stream, MAX_CALL).await?;
            assert_eq!(
                serde_json::from_slice::<Operation>(&bytes)?,
                Operation::Status
            );
            write(&mut stream, br#"{"status":"ok","visible":false}"#).await?;
            let _ = stream.read_u8().await;
            Ok::<_, anyhow::Error>(())
        };
        let (reply, _) = timeout(DEADLINE, async {
            tokio::try_join!(exchange(dir.path(), Operation::Status), peer)
        })
        .await??;
        assert_eq!(reply["visible"], false);
        Ok(())
    }

    #[test]
    fn rejecting_unsupported_audio_keeps_a_single_editor_copy() {
        let mut app = App::default();
        assert!(app.input_mut().attach_files(vec!["untouched.wav".into()]));
        for _ in 0..2 {
            assert_eq!(
                app.submit_message(None, vec![], true, None, false, &mut None),
                Err("unsupported_audio")
            );
            assert_eq!(app.input().fragments().len(), 1);
            assert_eq!(app.outbox.unsent(), 0);
        }
    }

    #[test]
    fn preparing_keeps_the_pin_but_accepts_preferences_without_leaking_private_data() -> Result<()>
    {
        let home = tempfile::tempdir()?;
        std::fs::write(
            home.path().join("app.json"),
            r#"{"microphone":"private-id","model":"p/m"}"#,
        )?;
        std::fs::write(
            home.path().join("models.json"),
            r#"{"providers":{"p":{"base_url":"http://127.0.0.1:11991/secret-path","models":[{"id":"m","efforts":["low","high"],"default_effort":"low"},{"id":"spoken","input":["text","audio"]}]}}}"#,
        )?;
        let mut app = App::default();
        app.controls.load(home.path())?;
        app.engine.preparing = true;
        for op in [
            Operation::New,
            Operation::Resume { id: "id".into() },
            Operation::Compact { focus: None },
        ] {
            assert_eq!(app.control_state(op)["error"], "busy");
        }
        let reply = app.control_state(Operation::Status);
        assert_eq!(reply["model"], "p/m");
        assert_eq!(reply["effort"], "low");
        assert_eq!(reply["preparing"], true);
        assert_eq!(reply["input_mode"], "text");
        assert_eq!(reply["wake_state"], "off");
        assert_eq!(reply["recording"], "off");
        assert_eq!(reply["recording_ready"], false);
        assert!(!reply.to_string().contains("private-id"));
        assert!(!reply.to_string().contains("secret-path"));
        assert_eq!(
            app.control_state(Operation::Mic {
                device: None,
                temporary: false
            })["microphone"],
            "private-id"
        );
        assert_eq!(
            app.control_state(Operation::VoiceWake {
                value: Switch::Off,
                temporary: true
            })["error"],
            "voice_wake_unconfigured"
        );
        assert_eq!(app.control_state(Operation::Tasks)["tasks"], json!([]));
        assert_eq!(
            app.control_state(Operation::Effort {
                level: Some("high".into()),
                temporary: true,
            })["effort"],
            "high"
        );
        let selected = app.control_state(Operation::Model {
            profile: Some("p/spoken".into()),
            temporary: true,
        });
        assert_eq!(selected["model"], "p/spoken");
        assert_eq!(selected["profile_pending"], true);
        assert_eq!(selected["voice_input"], "unavailable");
        assert_eq!(
            app.control_state(Operation::GlassCursor {
                value: Switch::Off,
                temporary: true,
            })["glass_cursor"],
            false
        );
        assert_eq!(app.control_state(Operation::Reload)["reload_pending"], true);
        // Avoid loading the real user's settings in a unit test. Release
        // only the captured input route and retain the temporary choice.
        app.reload_later = None;
        app.engine.preparing = false;
        app.release_profile();
        let status = app.control_state(Operation::Status);
        assert_eq!(status["voice_input"], "native");
        assert_eq!(status["profile_pending"], false);
        assert_eq!(
            app.control_state(Operation::Stop {
                id: Some("id".into())
            })["error"],
            "unknown_task"
        );
        Ok(())
    }
}
