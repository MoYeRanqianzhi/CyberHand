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
    collections::VecDeque,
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

// An offset alone can refer to a different message after /new or /resume.
fn offset(key: &str, session: &str) -> Result<u64> {
    let (owner, id) = key.split_once(':').context("invalid message ID")?;
    ensure!(owner == session, "message belongs to another conversation");
    Ok(id.parse()?)
}

#[derive(Serialize)]
struct Summary {
    id: String,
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
            timestamp_ms: entry.timestamp_ms,
            kind,
            preview: clean(preview),
            duration_ms: recording(meta)
                .ok()
                .map(|(rate, bytes)| bytes as u64 * 500 / u64::from(rate)),
            complete: meta["complete"].as_bool(),
        })
    }

    fn item(self, zh: bool, now: u64) -> Item {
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
        Item {
            hint: format!("{duration}{age}"),
            ..Item::new(
                format!("{kind}    {}", self.preview),
                Command::Message(self.id),
            )
        }
    }
}

fn duration(ms: u64) -> String {
    let seconds = ms.div_ceil(1000);
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn list(
    store: &Path,
    session: &str,
    before: Option<&str>,
    limit: usize,
) -> Result<VecDeque<Summary>> {
    let upper = before
        .map(|key| offset(key, session))
        .transpose()?
        .unwrap_or(u64::MAX);
    let mut rows = VecDeque::new();
    Session::visit_records(store, session, |entry| {
        if entry.id < upper
            && let Some(summary) = Summary::from_entry(session, &entry)
        {
            rows.push_front(summary);
            rows.truncate(limit);
        }
    })?;
    Ok(rows)
}

// Explicit IPC reads expose text and choices, never media bytes, draft
// replies, or absolute paths. Bound the response independently of the UI.
pub(super) fn inspect(
    home: &Path,
    session: Option<&str>,
    key: Option<&str>,
    before: Option<&str>,
) -> Result<Value> {
    let store = home.join("agent");
    let Some(session) = session else {
        ensure!(key.is_none() && before.is_none(), "no conversation");
        return Ok(json!({"status":"ok","messages":[],"pinned_session":null}));
    };
    if let Some(key) = key {
        let id = offset(key, session)?;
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
        return Ok(json!({"status":"ok","pinned_session":session,"message":detail}));
    }
    let mut rows = list(&store, session, before, 65)?;
    let more = rows.len() > 64;
    rows.truncate(64);
    Ok(json!({"status":"ok","pinned_session":session,"messages":rows,"more":more}))
}

struct Detail {
    card: Card,
    photo: Option<image::RgbaImage>,
    review: Review,
}

impl Detail {
    fn read(store: &Path, session: &str, key: String, zh: bool) -> Result<Self> {
        let id = offset(&key, session)?;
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
                photo = Some(
                    image::RgbaImage::from_raw(w, h, image.payload).context("missing picture")?,
                );
            }
            if card.title.trim().is_empty() {
                card.title = if zh { "历史展示" } else { "Past card" }.into();
            }
            card
        } else {
            ensure!(
                !entry.text.trim().is_empty() && entry.text.len() <= 8192,
                "invalid speech text"
            );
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
            Card {
                title: format!("{title}{time}"),
                text: entry.text,
                ..Card::default()
            }
        };
        Ok(Self {
            card,
            photo,
            review: Review {
                key,
                playable: summary.duration_ms.is_some(),
                player: None,
                failed: false,
            },
        })
    }
}

pub(super) struct Review {
    pub key: String,
    pub playable: bool,
    pub player: Option<Player>,
    pub failed: bool,
}

pub(super) struct Player(pub Arc<AtomicBool>);

impl Player {
    pub fn start(proxy: EventLoopProxy<Event>, session: &str, key: &str) -> Result<Self> {
        let id = offset(key, session)?;
        let session = session.to_owned();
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
    List(VecDeque<Summary>),
    Detail(Box<Detail>),
}

pub(super) struct Loaded {
    window: WindowId,
    previous: Option<WindowId>,
    changed: Instant,
    session: String,
    selected: Option<String>,
    play: bool,
    remote: Option<oneshot::Sender<Value>>,
    page: Result<Page>,
}

impl App {
    // Bind the read to this editor revision and pin. Closing the picker,
    // changing conversations or receiving a live question wins the race.
    pub(super) fn browse(
        &mut self,
        events: &ActiveEventLoop,
        key: Option<String>,
        selected: Option<String>,
        play: bool,
        remote: Option<oneshot::Sender<Value>>,
    ) {
        let error = |remote: Option<oneshot::Sender<Value>>, code: &str| {
            if let Some(tx) = remote {
                let _ = tx.send(json!({"status":"error","error":code}));
            }
        };
        if self.loading_messages
            || self.engine.preparing
            || self.snip.is_some()
            || self.pending_question()
            || self.engine.playback.is_some()
            || self.engine.dictation.is_some()
            || (play && self.input().device_state() != audio::State::Off)
        {
            if remote.is_none()
                && let Some(v) = &mut self.preview
            {
                v.notice(
                    "请先完成当前回答或播报",
                    "Finish the current reply or narration first",
                );
            }
            error(remote, "busy");
            return;
        }
        if let Some(key) = &key
            && self
                .controls
                .app
                .pinned_session
                .as_deref()
                .is_none_or(|id| offset(key, id).is_err())
        {
            error(remote, "message_unavailable");
            return;
        }
        if self.preview.is_none() && self.show(events).is_err() {
            error(remote, "window_unavailable");
            return;
        }
        let view = self.preview.as_mut().unwrap();
        let Some(session) = self.controls.app.pinned_session.clone() else {
            view.notice("当前会话没有消息", "No messages in this conversation");
            error(remote, "no_session");
            return;
        };
        let window = view.window.id();
        let previous = self.delivery.as_ref().and_then(Window::id);
        let changed = view.changed;
        let zh = self.controls.chinese;
        let proxy = self.engine.proxy.clone().unwrap();
        // Only one reader at a time, even when a key is held down on a
        // long conversation. The event thread never waits for journal I/O.
        let job = thread::Builder::new()
            .name("message-history".into())
            .spawn(move || {
                let page = cyberhand_config::home().and_then(|home| {
                    let store = home.join("agent");
                    match key {
                        Some(key) => Ok(Page::Detail(Box::new(Detail::read(
                            &store, &session, key, zh,
                        )?))),
                        None => Ok(Page::List(list(&store, &session, None, usize::MAX)?)),
                    }
                });
                let _ = proxy.send_event(Event::Messages(Box::new(Loaded {
                    window,
                    previous,
                    changed,
                    session,
                    selected,
                    play,
                    remote,
                    page,
                })));
            });
        self.loading_messages = job.is_ok();
        if job.is_err() {
            view.notice("无法读取消息", "Cannot read messages");
        }
    }

    pub(super) fn messages_loaded(&mut self, events: &ActiveEventLoop, loaded: Loaded) {
        self.loading_messages = false;
        let Loaded {
            window,
            previous,
            changed,
            session,
            selected,
            play,
            remote,
            page,
        } = loaded;
        let result = if remote.as_ref().is_some_and(|tx| tx.is_closed())
            || self
                .preview
                .as_ref()
                .is_none_or(|v| v.window.id() != window || v.changed != changed)
            || self.controls.app.pinned_session.as_ref() != Some(&session)
            || self.delivery.as_ref().and_then(Window::id) != previous
            || self.engine.preparing
            || self.pending_question()
            || self.engine.playback.is_some()
            || self.engine.dictation.is_some()
            || (play && self.input().device_state() != audio::State::Off)
            || self.snip.is_some()
        {
            Err("busy")
        } else {
            page.and_then(|page| self.display_page(events, page, selected, play))
                .map_err(|_| "message_unavailable")
        };
        if let Some(tx) = remote {
            let _ = tx.send(match result {
                Ok(()) => json!({"status":"ok","replaying":self.replaying()}),
                Err(code) => json!({"status":"error","error":code}),
            });
        } else if matches!(result, Err("message_unavailable"))
            && let Some(view) = &mut self.preview
        {
            view.notice("无法读取这条消息", "Message unavailable");
        }
    }

    fn display_page(
        &mut self,
        events: &ActiveEventLoop,
        page: Page,
        selected: Option<String>,
        play: bool,
    ) -> Result<()> {
        let view = self.preview.as_mut().unwrap();
        match page {
            Page::List(list) => {
                self.delivery = None;
                view.focus();
                if list.is_empty() {
                    view.notice("当前会话没有消息", "No messages in this conversation");
                    return Ok(());
                }
                let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
                let rows = list
                    .into_iter()
                    .map(|row| {
                        let current = selected.as_ref() == Some(&row.id);
                        let mut item = row.item(self.controls.chinese, now);
                        if current {
                            item.checked = Some(true);
                        }
                        item
                    })
                    .collect();
                self.panel(
                    events,
                    Panel::choices(
                        self.controls.tr(
                            "历史消息    ↑ ↓ 选择    Enter 查看",
                            "Messages    ↑ ↓ Select    Enter View",
                        ),
                        rows,
                    ),
                )?;
            }
            Page::Detail(detail) => {
                if play && !detail.review.playable {
                    bail!("no playable audio");
                }
                let card = Window::review(
                    events,
                    &detail.card,
                    detail.photo,
                    detail.review,
                    &view.canvas.renderer.gpu,
                )?;
                self.install_delivery(card, true)?;
                if play {
                    self.toggle_replay()?;
                }
            }
        }
        Ok(())
    }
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
        let inspect = |id, before| inspect(home.path(), Some(&log.id), id, before);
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
        assert!(!Detail::read(&store, &log.id, key, false)?.review.playable);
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
