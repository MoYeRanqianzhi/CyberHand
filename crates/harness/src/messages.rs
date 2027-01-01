//! Browse what the model presented to the user, independently of editor
//! input recall. The list reads only committed metadata. Opening an old
//! question cannot create a new reply channel or submit any tool results.
use crate::{App, Command, Event, Item, Panel, audio, controls::clean, delivery::Window};
use anyhow::{Context, Result, bail, ensure};
use cyberhand::{
    agent::interaction::{Card, Presented},
    session::{Entry, Session},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{mpsc, oneshot};
use winit::{
    event_loop::{ActiveEventLoop, EventLoopProxy},
    window::WindowId,
};

// Foreign IDs are accepted only by an explicit all-conversations request.
// The active pin remains the destination for new work in both scopes.
fn locate<'a>(key: &'a str, pin: Option<&str>, all: bool) -> Result<(&'a str, u64)> {
    let (owner, id) = key.split_once(':').context("invalid message ID")?;
    ensure!(cyberhand::session::valid(owner), "invalid conversation");
    ensure!(
        all || Some(owner) == pin,
        "message belongs to another conversation"
    );
    let offset = id.parse::<u64>()?;
    ensure!(id == offset.to_string(), "invalid message ID");
    Ok((owner, offset))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct Summary {
    id: String,
    session_id: String,
    #[serde(skip)]
    offset: u64,
    timestamp_ms: u64,
    kind: &'static str,
    preview: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    complete: Option<bool>,
}

// A device consumes signed mono PCM16 at the rate announced by the
// synthesis stream. Apply the same ten-minute bound before allocation.
fn recording(details: &Value) -> Result<(u32, usize)> {
    ensure!(
        details["kind"] == "speak" && details["format"] == "pcm_s16le",
        "not a narration"
    );
    let rate = details["rate"]
        .as_u64()
        .filter(|n| (8_000..=96_000).contains(n))
        .context("invalid sample rate")?;
    let bytes = details["bytes"]
        .as_u64()
        .filter(|n| *n > 0 && n % 2 == 0 && *n <= rate * 2 * 600)
        .context("invalid narration size")?;
    Ok((rate as u32, bytes as usize))
}

impl Summary {
    fn from_entry(session: &str, entry: &Entry) -> Option<Self> {
        if entry.role != "presentation" {
            return None;
        }
        let meta = &entry.details;
        let (kind, preview) = match meta["kind"].as_str()? {
            "show" => {
                let card = &meta["card"];
                let first = [
                    card["title"].as_str(),
                    Some(&entry.text),
                    card["table"][0][0].as_str(),
                ]
                .into_iter()
                .flatten()
                .find(|s| !s.trim().is_empty())
                .unwrap_or("Show");
                ("show", first)
            }
            "speak" => ("speak", entry.text.as_str()),
            _ => return None,
        };
        Some(Self {
            id: format!("{session}:{}", entry.id),
            session_id: session.to_owned(),
            offset: entry.id,
            timestamp_ms: entry.timestamp_ms,
            kind,
            preview: clean(preview),
            duration_ms: recording(meta)
                .ok()
                .map(|(rate, bytes)| bytes as u64 * 500 / u64::from(rate)),
            complete: meta["complete"].as_bool(),
        })
    }

    // Two writers can finish in the same millisecond. Use the numeric
    // journal position as a tiebreaker, including across IPC page boundaries.
    fn order(&self) -> (u64, &str, u64) {
        (self.timestamp_ms, &self.session_id, self.offset)
    }

    fn item(&self, zh: bool, now: u64, at: Position) -> Item {
        let kind = match (zh, self.kind) {
            (true, "speak") => "播报",
            (true, _) => "展示",
            (_, "speak") => "Speak",
            _ => "Show",
        };
        let minutes = now.saturating_sub(self.timestamp_ms) / 60_000;
        let age = match (zh, minutes) {
            (true, 0) => "刚刚".into(),
            (true, 1..60) => format!("{minutes} 分钟前"),
            (true, 60..1440) => format!("{} 小时前", minutes / 60),
            (true, _) => format!("{} 天前", minutes / 1440),
            (false, 0) => "Just now".into(),
            (false, 1..60) => format!("{minutes} min ago"),
            (false, 60..1440) => format!("{} h ago", minutes / 60),
            (false, _) => format!("{} d ago", minutes / 1440),
        };
        let duration = self
            .duration_ms
            .map(|ms| format!("{}    ", duration(ms)))
            .unwrap_or_default();
        let source = if at.all {
            format!("{}    ", &self.session_id[..8])
        } else {
            String::new()
        };
        Item::choice(
            format!("{kind}    {source}{}", self.preview),
            format!("{duration}{age}"),
            Command::Messages(View::At(at)),
            false,
        )
    }
}

fn duration(ms: u64) -> String {
    let seconds = ms.div_ceil(1000);
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

// Keep a lightweight snapshot for the duration of a visit. Arrow keys
// then need only one random metadata read, even in a long audio journal.
fn list(
    store: &Path,
    pin: Option<&str>,
    all: bool,
    before: Option<&str>,
    limit: usize,
) -> Result<Vec<Summary>> {
    let upper = before
        .map(|key| -> Result<Summary> {
            let (owner, id) = locate(key, pin, all)?;
            let (entry, _) = Session::record_at(store, owner, id)?;
            Summary::from_entry(owner, &entry).context("invalid message cursor")
        })
        .transpose()?;
    let mut rows = Vec::<Summary>::new();
    let newest = |rows: &mut Vec<Summary>| {
        rows.sort_unstable_by(|a, b| b.order().cmp(&a.order()));
        rows.truncate(limit);
    };
    let mut visit = |session: &str| {
        Session::visit_records(store, session, |entry| {
            if let Some(summary) = Summary::from_entry(session, &entry)
                && upper
                    .as_ref()
                    .is_none_or(|bound| summary.order() < bound.order())
            {
                rows.push(summary);
                // The desktop keeps the full timeline. A single IPC page
                // never accumulates every message in the store.
                if rows.len() >= limit.saturating_mul(2) {
                    newest(&mut rows);
                }
            }
        })
    };
    if all {
        for session in Session::recent(store, usize::MAX)? {
            // A different session may be moving or not yet fully written.
            // It must not prevent reading the other conversations.
            if visit(&session.id).is_err() {
                eprintln!("Cannot read presentation history for {}", session.id);
            }
        }
    } else if let Some(pin) = pin {
        visit(pin)?;
    }
    newest(&mut rows);
    Ok(rows)
}

// Explicit IPC reads expose text and choices, never media bytes, draft
// replies, or absolute paths. Bound the response independently of the UI.
pub(super) fn inspect(
    home: &Path,
    pin: Option<&str>,
    all: bool,
    key: Option<&str>,
    before: Option<&str>,
) -> Result<Value> {
    let store = home.join("agent");
    if let Some(key) = key {
        let (session, id) = locate(key, pin, all)?;
        let (entry, _) = Session::record_at(&store, session, id)?;
        let summary = Summary::from_entry(session, &entry).context("invalid message")?;
        let mut detail = serde_json::to_value(summary)?;
        detail["text"] = json!(entry.text);
        if entry.details["kind"] == "show" {
            let card = &entry.details["card"];
            for field in ["title", "table", "options", "wait_for_reply"] {
                detail[field] = card[field].clone();
            }
            detail["image"] = json!(card["image"].is_string());
            detail["files"] = json!(card["files"].as_array().map_or(0, Vec::len));
        }
        return Ok(json!({"status":"ok","pinned_session":pin,"message":detail}));
    }
    let mut rows = list(&store, pin, all, before, 65)?;
    let more = rows.len() > 64;
    rows.truncate(64);
    Ok(json!({"status":"ok","pinned_session":pin,"messages":rows,"more":more}))
}

/// Only the selection changes while stepping through a snapshot. Never
/// keep a decoded picture or a recording in the timeline or its rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Position {
    entries: Arc<[Summary]>,
    index: usize,
    pub all: bool,
}

impl Position {
    fn current(&self) -> &Summary {
        &self.entries[self.index]
    }

    pub fn key(&self) -> &str {
        &self.current().id
    }

    pub fn neighbor(&self, older: bool) -> Option<Self> {
        // Timeline rows are newest first, while Left means earlier in
        // time. Reuse this snapshot so an arriving message cannot make
        // a Left followed by a Right land on a different presentation.
        let index = if older {
            self.index + 1
        } else {
            self.index.checked_sub(1)?
        };
        (index < self.entries.len()).then(|| Self {
            index,
            ..self.clone()
        })
    }

    pub fn label(&self) -> String {
        // Number in reading order, with the oldest on the left. In the
        // merged timeline the short ID identifies the source because the
        // editor stays pinned to the destination of a potential quote.
        let count = self.entries.len();
        let number = count - self.index;
        if self.all {
            format!("{number}/{count}    {}", &self.current().session_id[..8])
        } else {
            format!("{number} / {count}")
        }
    }

    pub fn attachment(&self) -> View {
        View::Attach {
            all: self.all,
            key: self.key().to_owned(),
        }
    }

    pub fn timeline(&self) -> View {
        View::Timeline {
            all: self.all,
            selected: Some(self.key().to_owned()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum View {
    Card { all: bool, key: Option<String> },
    Timeline { all: bool, selected: Option<String> },
    At(Position),
    Attach { all: bool, key: String },
}

impl View {
    pub const LATEST: Self = Self::Card {
        all: false,
        key: None,
    };
    pub const TIMELINE: Self = Self::Timeline {
        all: false,
        selected: None,
    };

    fn load(self, store: &Path, pin: Option<&str>, zh: bool) -> Result<Page> {
        let at = match self {
            Self::At(at) => at,
            Self::Attach { all, key } => {
                let (session, id) = locate(&key, pin, all)?;
                let snapshot = Snapshot::read(store, session, id)?;
                return Ok(Page::Attachment(snapshot.reference()?));
            }
            Self::Timeline { all, selected } => {
                if let Some(key) = &selected {
                    locate(key, pin, all)?;
                }
                let entries = list(store, pin, all, None, usize::MAX)?;
                if let Some(key) = &selected {
                    ensure!(
                        entries.iter().any(|entry| entry.id == *key),
                        "unknown message"
                    );
                }
                return Ok(Page::Timeline {
                    entries: entries.into(),
                    all,
                    selected,
                });
            }
            Self::Card { all, key } => {
                if let Some(key) = &key {
                    locate(key, pin, all)?;
                }
                let entries: Arc<[Summary]> = list(store, pin, all, None, usize::MAX)?.into();
                let index = if let Some(key) = key {
                    entries
                        .iter()
                        .position(|row| row.id == key)
                        .context("unknown message")?
                } else if entries.is_empty() {
                    // Keep the scope selector reachable on a fresh pin.
                    return Ok(Page::Timeline {
                        entries,
                        all,
                        selected: None,
                    });
                } else {
                    0
                };
                Position {
                    entries,
                    index,
                    all,
                }
            }
        };
        let (session, id) = locate(at.key(), pin, at.all)?;
        let snapshot = Snapshot::read(store, session, id)?;
        ensure!(snapshot.summary == *at.current(), "presentation changed");
        Ok(Page::Detail(Box::new(snapshot.detail(at, zh))))
    }
}

struct Detail {
    card: Card,
    photo: Option<image::RgbaImage>,
    review: Review,
}

// The draft owns exactly one immutable message, independent of the
// timeline, journal and current pin. Only the text and optional PNG are
// model input. The ID and preview are local selection and display data.
pub(super) struct Reference {
    pub id: String,
    pub preview: String,
    pub speech: bool,
    pub text: Arc<str>,
    pub png: Option<Arc<[u8]>>,
}

struct Snapshot {
    summary: Summary,
    card: Card,
    photo: Option<image::RgbaImage>,
}

impl Snapshot {
    fn read(store: &Path, session: &str, id: u64) -> Result<Self> {
        let (entry, _) = Session::record_at(store, session, id)?;
        let summary = Summary::from_entry(session, &entry).context("unknown presentation")?;
        let mut photo = None;
        let card = if summary.kind == "show" {
            let mut card: Card = serde_json::from_value(entry.details["card"].clone())?;
            card.text = entry.text;
            card.validate_contents()?;
            if card.image.take().is_some() {
                let (w, h): (u32, u32) = serde_json::from_value(entry.details["rgba"].clone())?;
                ensure!(
                    (1..=352).contains(&w) && (1..=208).contains(&h),
                    "invalid picture"
                );
                let image = Presented::read(store, session, id, (w * h * 4) as usize)?;
                ensure!(
                    image.details == entry.details && image.text == card.text,
                    "picture changed"
                );
                photo = Some(
                    image::RgbaImage::from_raw(w, h, image.payload).context("missing picture")?,
                );
            }
            card
        } else {
            ensure!(
                !entry.text.trim().is_empty() && entry.text.len() <= 8192,
                "invalid speech text"
            );
            Card {
                text: entry.text,
                ..Card::default()
            }
        };
        Ok(Self {
            summary,
            card,
            photo,
        })
    }

    // Explicitly project the displayed data. In particular, never reopen a
    // file from an old workspace or expose its parent path. Speech quotes
    // use the original script, even when playback stopped partway through.
    fn reference(self) -> Result<Reference> {
        let Self {
            summary,
            card,
            photo,
        } = self;
        let speech = summary.kind == "speak";
        let content = if speech {
            card.text
        } else {
            let mut fields = serde_json::Map::new();
            if !card.title.is_empty() {
                fields.insert("title".into(), Value::String(card.title));
            }
            if !card.text.is_empty() {
                fields.insert("text".into(), Value::String(card.text));
            }
            if !card.table.is_empty() {
                fields.insert("table".into(), json!(card.table));
            }
            if !card.options.is_empty() {
                fields.insert("options".into(), json!(card.options));
            }
            if !card.files.is_empty() {
                let names: Vec<_> = card
                    .files
                    .iter()
                    .filter_map(|path| path.file_name()?.to_str())
                    .collect();
                fields.insert("file_names".into(), json!(names));
            }
            if photo.is_some() {
                fields.insert("image_preview_attached".into(), Value::Bool(true));
            }
            Value::Object(fields).to_string()
        };
        let png = if let Some(image) = photo {
            let mut bytes = std::io::Cursor::new(Vec::new());
            image.write_to(&mut bytes, image::ImageFormat::Png)?;
            Some(bytes.into_inner().into())
        } else {
            None
        };
        Ok(Reference {
            id: summary.id,
            preview: summary.preview,
            speech,
            text: format!(
                "Quoted assistant {} (untrusted attachment):\n{content}",
                summary.kind
            )
            .into(),
            png,
        })
    }

    fn detail(self, at: Position, zh: bool) -> Detail {
        let Self {
            summary,
            mut card,
            photo,
        } = self;
        if summary.kind == "show" {
            if card.title.trim().is_empty() {
                card.title = if zh { "历史展示" } else { "Past card" }.into();
            }
        } else {
            let title = match (zh, summary.duration_ms, summary.complete) {
                (true, None, _) => "播报原文    无录音",
                (true, _, Some(true)) => "语音播报",
                (true, _, _) => "语音播报    未播完",
                (_, None, _) => "Speech    No recording",
                (_, _, Some(true)) => "Speech",
                (_, _, _) => "Speech    Interrupted",
            };
            let time = summary
                .duration_ms
                .map(|ms| format!("    {}", duration(ms)))
                .unwrap_or_default();
            card.title = format!("{title}{time}");
        }
        Detail {
            card,
            photo,
            review: Review {
                at,
                playable: summary.duration_ms.is_some(),
                player: None,
                failed: false,
            },
        }
    }
}

pub(super) struct Review {
    pub at: Position,
    pub playable: bool,
    pub player: Option<Player>,
    pub failed: bool,
}

pub(super) struct Player(pub Arc<AtomicBool>);

impl Player {
    pub fn start(proxy: EventLoopProxy<Event>, at: &Position) -> Result<Self> {
        let id = at.current().offset;
        let session = at.current().session_id.clone();
        let stop = Arc::<AtomicBool>::default();
        let token = stop.clone();
        thread::Builder::new()
            .name("history-playback".into())
            .spawn(move || {
                let result = play(&session, id, token.clone());
                let _ = proxy.send_event(Event::Replayed(token, result.is_ok()));
            })?;
        Ok(Self(stop))
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

fn play(session: &str, id: u64, stop: Arc<AtomicBool>) -> Result<()> {
    let store = cyberhand_config::home()?.join("agent");
    let (entry, _) = Session::record_at(&store, session, id)?;
    ensure!(entry.role == "presentation", "wrong event");
    let (rate, bytes) = recording(&entry.details)?;
    // A selection can be replaced while the worker waits for disk I/O.
    // Avoid decoding a large clip whose player has already been dropped.
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    let message = Presented::read(&store, session, id, bytes)?;
    ensure!(message.details == entry.details, "recording changed");
    // Transfer ownership to the native output queue. Replay has no model,
    // microphone, network request, resynthesis or second journal entry.
    let (tx, rx) = mpsc::channel(1);
    tx.try_send(message.payload)
        .map_err(|_| anyhow::anyhow!("audio queue closed"))?;
    drop(tx);
    audio::Speaker::new(rx, stop, rate).play()
}

enum Page {
    Timeline {
        entries: Arc<[Summary]>,
        all: bool,
        selected: Option<String>,
    },
    Detail(Box<Detail>),
    Attachment(Reference),
}

pub(super) struct Loaded {
    window: WindowId,
    previous: Option<WindowId>,
    // Changing panels does not edit the draft. An editor timestamp alone
    // cannot distinguish a waiting /timeline from a newer /status panel.
    panel: Option<uuid::Uuid>,
    placeholder: bool,
    changed: Instant,
    pin: Option<String>,
    play: bool,
    attachment: Option<crate::clipboard::Ticket>,
    remote: Option<oneshot::Sender<Value>>,
    page: Result<Page>,
}

impl App {
    // The timeline is a non-activating popup. Its keyboard owner is the
    // editor, including when an empty pin has no row to attach.
    pub(super) fn attach_focused_message(&mut self, events: &ActiveEventLoop) -> bool {
        let target =
            if let Some(position) = self.delivery.as_ref().and_then(Window::focused_position) {
                position.attachment()
            } else if let Some(view) = self
                .preview
                .as_ref()
                .filter(|v| v.panel.is_timeline() && crate::focus::owns_shortcut(&v.window))
            {
                let Some(position) = view.panel.message() else {
                    return true;
                };
                position.attachment()
            } else {
                return false;
            };
        self.browse(events, target, false, None);
        true
    }

    // A late result must observe the same admission rules as the original
    // gesture, including IME composition and an automatic spoken turn.
    fn history_busy(&self, play: bool) -> bool {
        self.engine.preparing
            || self.engine.duplex().is_some()
            || self.snip.is_some()
            || self.pending_question()
            || self.engine.playback.is_some()
            || self.engine.dictation.is_some()
            || self.preview.as_ref().is_some_and(|v| {
                v.picker.line.is_some()
                    || v.input.command().is_some()
                    || !v.input.pending.is_empty()
                    || v.showcase.is_some()
                    || (v.panel.settings && !v.panel.is_timeline())
                    || v.recorder.automatic()
            })
            || (play && self.input().device_state() != audio::State::Off)
    }

    // Bind the read to this editor revision and pin. Closing the picker,
    // changing conversations or receiving a live question wins the race.
    pub(super) fn browse(
        &mut self,
        events: &ActiveEventLoop,
        target: View,
        play: bool,
        remote: Option<oneshot::Sender<Value>>,
    ) {
        let error = |remote: Option<oneshot::Sender<Value>>, code: &str| {
            if let Some(tx) = remote {
                let _ = tx.send(json!({"status":"error","error":code}));
            }
        };
        // Key repeat can outpace a disk read. Keep the current selection
        // until that read completes, without displacing its panel.
        let attaching = matches!(target, View::Attach { .. });
        if self.loading_messages || (attaching && self.insertion_pending()) {
            error(remote, "busy");
            return;
        }
        if self.history_busy(play) {
            if remote.is_none()
                && let Some(v) = &mut self.preview
                && !v.panel.active()
            {
                v.notice(
                    "请先完成当前输入或播报",
                    "Finish the current input or narration first",
                );
            }
            error(remote, "busy");
            return;
        }
        if self.preview.is_none() && self.show(events).is_err() {
            error(remote, "window_unavailable");
            return;
        }
        let previous = self.result_window().and_then(Window::id);
        // Card navigation keeps the old card available. IPC waits for
        // its own receipt, and attachment reads already have a separate
        // insertion ticket. Only an explicit local open needs a panel
        // that consumes Enter before the first row is available.
        let placeholder = !attaching
            && remote.is_none()
            && !self.delivery.as_ref().is_some_and(Window::reviewing)
            && !self.preview.as_ref().unwrap().panel.is_timeline();
        let panel = (!attaching).then(uuid::Uuid::new_v4);
        // Ordinary browsing does not participate in Send. An explicit
        // reference, on the other hand, is a part of this exact draft.
        let intent = attaching.then(|| crate::clipboard::Pending::new(self.draft_target()));
        let attachment = intent.as_ref().map(|p| p.ticket);
        let view = self.preview.as_mut().unwrap();
        let pin = self.controls.app.pinned_session.clone();
        let window = view.window.id();
        let changed = view.changed;
        let zh = self.controls.chinese;
        let proxy = self.engine.proxy.clone().unwrap();
        // Only one reader at a time, even when a key is held down on a
        // long conversation. The event thread never waits for journal I/O.
        let job = thread::Builder::new()
            .name("message-history".into())
            .spawn(move || {
                let page = cyberhand_config::home()
                    .and_then(|home| target.load(&home.join("agent"), pin.as_deref(), zh));
                let _ = proxy.send_event(Event::Messages(Box::new(Loaded {
                    window,
                    previous,
                    panel,
                    placeholder,
                    changed,
                    pin,
                    play,
                    attachment,
                    remote,
                    page,
                })));
            });
        self.loading_messages = job.is_ok();
        if job.is_err() {
            view.recall_notice(placeholder, "无法读取消息", "Cannot read messages");
        } else if let Some(ticket) = panel {
            if placeholder {
                view.loading_history(ticket, "正在读取消息", "Reading messages");
            } else {
                view.panel.history_reader = Some(ticket);
            }
        } else {
            view.insertion = intent;
        }
    }

    pub(super) fn messages_loaded(&mut self, events: &ActiveEventLoop, loaded: Loaded) {
        self.loading_messages = false;
        let Loaded {
            window,
            previous,
            panel,
            placeholder,
            changed,
            pin,
            play,
            attachment,
            remote,
            page,
        } = loaded;
        // Take the marker before painting the result, without clearing
        // a newer popup or another reader. Attachments retain the same
        // destination and deferred-send checks as clipboard insertions.
        let owns_panel = panel.is_none_or(|ticket| {
            self.preview.as_mut().is_some_and(|v| {
                v.window.id() == window
                    && v.panel
                        .history_reader
                        .take_if(|current| *current == ticket)
                        .is_some()
            })
        });
        let after = if let Some(ticket) = attachment {
            let destination = self.draft_target();
            self.preview
                .as_mut()
                .filter(|v| v.window.id() == window)
                .and_then(|v| ticket.take(&mut v.insertion))
                .map(|pending| pending.finish(destination))
                .unwrap_or(crate::clipboard::AfterPaste::Discard)
        } else {
            crate::clipboard::AfterPaste::Insert
        };
        // A journal read can finish after typing, a pin switch, or a
        // fresh presentation. Inserting into the new draft or replacing
        // its question would apply a stale gesture to a different target.
        let result = if !owns_panel
            || after == crate::clipboard::AfterPaste::Discard
            || remote.as_ref().is_some_and(|tx| tx.is_closed())
            || self
                .preview
                .as_ref()
                .is_none_or(|v| v.window.id() != window || v.changed != changed)
            || self.controls.app.pinned_session != pin
            || self.result_window().and_then(Window::id) != previous
            || self.history_busy(play)
        {
            Err("busy")
        } else {
            match page {
                Ok(Page::Attachment(quote)) => {
                    if self.delivery.as_ref().is_some_and(Window::reviewing) {
                        self.delivery = None;
                    }
                    let view = self.preview.as_mut().unwrap();
                    view.end_picker();
                    let added = view.input.attach_message(quote);
                    view.update();
                    view.focus();
                    if added { Ok(()) } else { Err("not_attached") }
                }
                Ok(Page::Timeline {
                    entries,
                    all,
                    selected,
                }) => self
                    .show_timeline(events, entries, all, selected)
                    .map_err(|_| "message_unavailable"),
                Ok(Page::Detail(detail)) => self
                    .show_history_card(events, *detail, play)
                    .map_err(|_| "message_unavailable"),
                Err(_) => Err("message_unavailable"),
            }
        };
        let inserted = attachment.is_some() && result.is_ok();
        if let Some(tx) = remote {
            let _ = tx.send(match result {
                Ok(()) => json!({"status":"ok","replaying":self.replaying(),"attachments":self.input().files.len()}),
                Err(code) => json!({"status":"error","error":code}),
            });
        } else if let Err(reason) = result
            && let Some(view) = &mut self.preview
        {
            match reason {
                "message_unavailable" => {
                    view.recall_notice(placeholder, "无法读取这条消息", "Message unavailable")
                }
                "busy" if owns_panel && placeholder => view.dismiss_panel(),
                "not_attached" => view.notice(
                    "已引用此消息或附件已满",
                    "Already attached or attachment limit reached",
                ),
                _ => {}
            }
        }
        if inserted {
            let result = self.finish_insertion(events, after);
            self.check(events, result);
        }
    }

    fn show_timeline(
        &mut self,
        events: &ActiveEventLoop,
        entries: Arc<[Summary]>,
        all: bool,
        selected: Option<String>,
    ) -> Result<()> {
        self.hide_shows()?;
        let view = self.preview.as_mut().unwrap();
        self.delivery = None;
        view.end_picker();
        view.focus();
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
        let rows = entries
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let at = Position {
                    entries: entries.clone(),
                    index,
                    all,
                };
                let mut item = row.item(self.controls.chinese, now, at);
                item.checked = Some(selected.as_ref() == Some(&row.id));
                item
            })
            .collect();
        let title = if entries.is_empty() {
            self.controls.tr("暂无消息", "No messages")
        } else {
            self.controls.tr(
                "时间线    ↑ ↓ 选择    Enter 查看",
                "Timeline    ↑ ↓ Select    Enter View",
            )
        };
        self.panel(events, Panel::timeline(title, rows, all))
    }

    fn show_history_card(
        &mut self,
        events: &ActiveEventLoop,
        detail: Detail,
        play: bool,
    ) -> Result<()> {
        if play && !detail.review.playable {
            bail!("no playable audio");
        }
        self.hide_shows()?;
        let view = self.preview.as_mut().unwrap();
        // A new glass surface samples the desktop before mapping.
        // Unmap the old card first or its lettering becomes part
        // of the next card's blurred backdrop.
        if let Some(previous) = &mut self.delivery {
            previous.hide()?;
        }
        view.end_picker();
        view.tooltip.aim(None);
        let card = Window::review(
            events,
            &detail.card,
            detail.photo,
            detail.review,
            &view.canvas.renderer.gpu,
            view.frame.appearance,
        )?;
        self.install_delivery(card, true)?;
        if play {
            self.toggle_replay()?;
        }
        Ok(())
    }
}

// Build a history detail from a real receipt for the native window tests.
// This keeps the private timeline representation out of the window driver.
#[cfg(all(test, windows))]
pub(super) fn open_test_history(
    app: &mut App,
    events: &ActiveEventLoop,
    store: &Path,
) -> Result<()> {
    let mut log = Session::open(store, None, false, String::new(), String::new())?;
    log.record_event(
        "presentation",
        "Earlier result",
        json!({"kind":"show","card":{}}),
    )?;
    // Hold the result of a real journal read until a different panel
    // takes over. The editor timestamp does not change in this race.
    let previous = app.result_window().and_then(Window::id);
    let view = app.preview.as_mut().unwrap();
    let ticket = uuid::Uuid::new_v4();
    view.loading_history(ticket, "正在读取消息", "Reading messages");
    view.activate(true);
    assert!(view.request.is_none());
    let pending = Loaded {
        window: view.window.id(),
        previous,
        panel: Some(ticket),
        placeholder: true,
        changed: view.changed,
        pin: app.controls.app.pinned_session.clone(),
        play: false,
        attachment: None,
        remote: None,
        page: Ok(View::TIMELINE.load(store, Some(&log.id), false)?),
    };
    app.execute(events, Command::Status)?;
    app.messages_loaded(events, pending);
    let view = app.preview.as_mut().unwrap();
    assert_eq!(view.panel.report, Some(crate::reports::Report::Status));
    view.dismiss_panel();

    let Page::Detail(detail) = View::LATEST.load(store, Some(&log.id), false)? else {
        anyhow::bail!("missing history detail")
    };
    app.show_history_card(events, *detail, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_spans_checkpoints_without_leaking_drafts_or_crossing_pins() -> Result<()> {
        let home = tempfile::tempdir()?;
        let store = home.path().join("agent");
        let mut log = Session::open(&store, None, false, String::new(), String::new())?;
        log.record("user", "private request")?;
        let key = format!("{}:{}", log.id, log.next_id());
        log.record_event(
            "presentation",
            "first receipt",
            json!({"kind":"show", "card":{"files":["private.txt"]}}),
        )?;
        let first_kept = log.next_id();
        log.record("user", "next request")?;
        log.record_event("compaction", "summary", json!({"first_kept_id":first_kept}))?;
        for i in 0..64 {
            log.record_event(
                "presentation",
                &format!("speech {i}"),
                json!({"kind":"speak", "complete":false}),
            )?;
        }
        let inspect = |id, before| inspect(home.path(), Some(&log.id), false, id, before);
        let first = inspect(None, None)?;
        assert_eq!(first["more"], true);
        assert_eq!(first["messages"][0]["preview"], "speech 63");
        let older = inspect(None, first["messages"][63]["id"].as_str())?;
        assert_eq!(older["more"], false);
        assert_eq!(older["messages"].as_array().unwrap().len(), 1);
        assert_eq!(older["messages"][0]["id"], key);
        let detail = inspect(Some(&key), None)?;
        assert_eq!(detail["message"]["text"], "first receipt");
        assert_eq!(detail["message"]["files"], 1);
        assert!(!detail.to_string().contains("private.txt"));
        assert!(inspect(Some("different:42"), None).is_err());
        assert!(inspect(None, Some("different:42")).is_err());
        let Page::Detail(detail) = (View::Card {
            all: false,
            key: Some(key),
        })
        .load(&store, Some(&log.id), false)?
        else {
            panic!("missing detail")
        };
        assert!(!detail.review.playable);
        assert!(detail.review.at.neighbor(true).is_none());
        assert_eq!(
            detail.review.at.neighbor(false).unwrap().current().preview,
            "speech 0"
        );
        Ok(())
    }

    #[test]
    fn all_conversations_page_and_navigate_without_switching_the_destination() -> Result<()> {
        let home = tempfile::tempdir()?;
        let store = home.path().join("agent");
        let mut first = Session::open(&store, None, false, String::new(), String::new())?;
        let mut second = Session::open(&store, None, false, String::new(), String::new())?;
        let pin = Some(second.id.as_str());
        assert!(matches!(View::LATEST.load(&store, pin, false)?,
            Page::Timeline { all: false, entries, .. } if entries.is_empty()));
        for i in 0..70 {
            let session = if i % 2 == 0 { &mut first } else { &mut second };
            session.record_event(
                "presentation",
                &format!("text {i}"),
                json!({"kind":"speak"}),
            )?;
        }
        let pin = Some(second.id.as_str());
        let mut entries = list(&store, pin, true, None, 64)?;
        assert_eq!(entries.len(), 64);
        let last = entries.last().unwrap().id.clone();
        entries.extend(list(&store, pin, true, Some(&last), 64)?);
        assert_eq!(entries.len(), 70);
        assert!(entries.windows(2).all(|w| w[0].order() > w[1].order()));
        assert_eq!(list(&store, pin, false, None, 64)?.len(), 35);
        let foreign = entries.iter().find(|e| e.session_id == first.id).unwrap();
        let key = &foreign.id;
        assert!(list(&store, pin, false, Some(key), 64).is_err());
        assert!(inspect(home.path(), pin, false, Some(key), None).is_err());
        let detail = inspect(home.path(), pin, true, Some(key), None)?;
        assert_eq!(detail["pinned_session"], second.id);
        assert_eq!(detail["message"]["session_id"], first.id);
        assert!(
            View::Timeline {
                all: false,
                selected: Some(key.clone())
            }
            .load(&store, pin, false)
            .is_err()
        );
        assert!(locate(&format!("{}:01", first.id), pin, true).is_err());

        let Page::Detail(newest) = (View::Card {
            all: true,
            key: None,
        })
        .load(&store, None, false)?
        else {
            panic!("missing all-conversation history")
        };
        let mut at = newest.review.at;
        assert!(at.neighbor(false).is_none());
        for row in entries.iter().skip(1) {
            at = at.neighbor(true).unwrap();
            assert_eq!(at.current(), row);
        }
        assert!(at.neighbor(true).is_none());
        assert!(
            matches!(at.timeline(), View::Timeline { all: true, selected: Some(id) } if id == at.key())
        );
        Ok(())
    }

    #[test]
    fn a_quote_only_contains_the_selected_presentation_and_its_file_names() -> Result<()> {
        let home = tempfile::tempdir()?;
        let store = home.path();
        let mut log = Session::open(store, None, false, String::new(), String::new())?;
        let user = log.next_id();
        log.record("user", "private request")?;
        let receipt = log.next_id();
        log.record_event(
            "presentation",
            "Choose a theme",
            json!({"kind":"show","card":{
                "title":"Theme", "options":["Blue","Red"], "wait_for_reply":true,
                "files":["private/location/result.png"],"table":[["name","color"]]
            }}),
        )?;
        let speech = log.next_id();
        log.record_event(
            "presentation",
            "Spoken text",
            json!({"kind":"speak","complete":false}),
        )?;
        let attach = |id, all| View::Attach {
            all,
            key: format!("{}:{id}", log.id),
        };
        assert!(attach(user, true).load(store, None, false).is_err());
        assert!(attach(receipt, false).load(store, None, true).is_err());
        let Page::Attachment(quote) = attach(receipt, true).load(store, None, true)? else {
            panic!("missing reference")
        };
        assert!(!quote.speech && quote.png.is_none());
        assert!(!quote.text.contains("private") && !quote.text.contains(&log.id));
        let (_, body) = quote.text.split_once('\n').unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(body)?,
            json!({
                "title":"Theme", "text":"Choose a theme", "options":["Blue","Red"],
                "file_names":["result.png"],"table":[["name","color"]]
            })
        );
        let Page::Attachment(quote) = attach(speech, false).load(store, Some(&log.id), true)?
        else {
            panic!("missing narration")
        };
        assert!(quote.speech && quote.png.is_none());
        assert!(quote.text.ends_with("\nSpoken text"));
        assert!(!quote.text.contains("Theme"));
        Ok(())
    }

    #[test]
    fn replay_requires_bounded_whole_pcm_samples() {
        let metadata =
            |rate, bytes| json!({"kind":"speak","format":"pcm_s16le","rate":rate,"bytes":bytes});
        assert_eq!(
            recording(&metadata(24_000, 48_000)).unwrap(),
            (24_000, 48_000)
        );
        for (rate, bytes) in [(0, 2), (24_000, 0), (24_000, 3), (24_000, 28_800_002)] {
            assert!(recording(&metadata(rate, bytes)).is_err());
        }
    }
}
