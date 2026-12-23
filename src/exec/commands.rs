//! Skydive sends previews and deltas before a command becomes executable.
//! Cache the receipt, including cancellation, so a redelivery cannot repeat
//! a physical input. Command IDs only have meaning within one RTC connection.
mod drawing;

use super::{Finish, Turn, memory};
use crate::agent::skydive::{Event, Host};
use crate::desktop::{Action, Button, Desktop, InputSequence, Point};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::watch;

// An evicted command ID would make an old click executable again. End the
// delegation at a bounded ledger instead. The limits apply independently
// to many small commands and to commands returning large memory pages.
const RECEIPT_COUNT: usize = 65_536;
const RECEIPT_BYTES: usize = 8 << 20;

#[derive(serde::Serialize)]
struct ResultItem<'a> {
    command_id: &'a str,
    timestamp: u64,
    #[serde(flatten)]
    receipt: &'a Value,
}

/// Store only references in the outgoing batch. Hundreds of repeated
/// inspections can otherwise expand one small packet into many megabytes.
pub(super) struct ResultBatch<'a>(Vec<(&'a str, Arc<Value>, u64)>);

impl ResultBatch<'_> {
    pub fn encoded(&self) -> impl Iterator<Item = Result<String>> {
        self.0.iter().map(|(command_id, receipt, timestamp)| {
            Ok(serde_json::to_string(&ResultItem {
                command_id,
                timestamp: *timestamp,
                receipt,
            })?)
        })
    }
}

pub(super) struct Commands<'d> {
    input: Option<InputSequence<'d>>,
    start: Instant,
    frame: watch::Receiver<Option<Instant>>,
    pub interval: Duration,
    last_gesture: Option<Instant>,
    batch_seq: Option<u64>,
    call: bool,
    host: Option<Host>,
    paused: bool,
    pub blocked: bool,
    drawing: drawing::Drawing,
    active_task: Option<String>,
    receipts: HashMap<String, Arc<Value>>,
    // A tool and a computer action can have the same wire ID. Their
    // replay ledgers share one memory budget but never share results.
    tools: HashMap<String, Value>,
    // A command can begin before a voice interruption and arrive ready
    // afterwards. Remember the generation of its first preview, even
    // across unrelated batches, until it is completed or cancelled.
    // None retires a preview received without an active input grant.
    previews: HashMap<String, Option<u64>>,
    bytes: usize,
    last_memory: Option<Value>,
    inspection: Option<Arc<Value>>,
}

fn location(
    c: &Value,
    key: &str,
    size: Point,
    pointer: impl FnOnce() -> Result<Point>,
) -> Result<Point> {
    let point = match c.get(key) {
        Some(v) => v,
        None if key != "to" => c,
        None => bail!("missing drag destination"),
    };
    let (x, y) = if let Some(pair) = point.as_array() {
        ensure!(pair.len() == 2, "invalid point");
        (&pair[0], &pair[1])
    } else {
        (&point["x"], &point["y"])
    };
    let axes = x.is_object() || y.is_object();
    let absolute = c
        .get("absolute")
        .map(|v| v.as_bool().context("invalid absolute flag"))
        .transpose()?;
    let relative = c
        .get("relative")
        .map(|v| v.as_bool().context("invalid relative flag"))
        .transpose()?;
    let offset =
        relative == Some(true) || x.get("relative").is_some() || y.get("relative").is_some();
    if offset {
        ensure!(
            absolute != Some(true) && relative != Some(false),
            "conflicting axis modes"
        );
        let origin = pointer()?;
        let mut dest = origin;
        for (i, v) in [x, y].into_iter().enumerate() {
            let delta = if axes {
                ensure!(v.get("absolute").is_none(), "mixed axes");
                v["relative"].as_f64()
            } else {
                v.as_f64()
            }
            .context("missing relative axis")?;
            dest[i] = origin[i]
                .checked_add(delta.round() as i32)
                .context("coordinate overflow")?;
            ensure!(
                (0..size[i]).contains(&dest[i]),
                "relative movement outside display"
            );
        }
        return Ok(dest);
    }
    let mut xy = [0.; 2];
    for (i, v) in [x, y].into_iter().enumerate() {
        xy[i] = if axes {
            ensure!(
                absolute != Some(false) && v.get("relative").is_none(),
                "conflicting axis modes"
            );
            v["absolute"].as_f64()
        } else {
            v.as_f64()
        }
        .context("incomplete point")?;
        ensure!(xy[i] >= 0., "negative position");
    }
    // Normalized endpoints map to the first and last addressable pixels.
    // Explicit absolute axes preserve small coordinates such as (1, 1).
    let normalized = !axes && absolute != Some(true) && xy.iter().all(|v| *v <= 1.);
    let p = std::array::from_fn(|i| {
        let scale = if normalized {
            f64::from(size[i] - 1)
        } else {
            1.
        };
        (xy[i] * scale).round() as i32
    });
    ensure!(p[0] < size[0] && p[1] < size[1], "position outside screen");
    Ok(p)
}

fn button(c: &Value) -> Result<Button> {
    Ok(c.get("button")
        .cloned()
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default())
}

fn key(c: &Value) -> Result<String> {
    let value = ["key", "character", "name"]
        .iter()
        .find_map(|k| c[*k].as_str().filter(|s| !s.is_empty()))
        .context("missing key")?;
    let lower = value.to_ascii_lowercase();
    Ok(lower
        .split('+')
        .map(|part| match part.trim() {
            "cmd" | "command" | "win" | "meta" | "windows" => "super",
            "option" => "alt",
            "control" => "ctrl",
            "arrowup" => "up",
            "arrowdown" => "down",
            "arrowleft" => "left",
            "arrowright" => "right",
            "return" => "enter",
            "escape" => "esc",
            "spotlight" => "super",
            "" if value == " " => "space",
            name => name,
        })
        .collect::<Vec<_>>()
        .join("+"))
}

fn action(
    kind: &str,
    c: &Value,
    size: Point,
    pointer: impl Fn() -> Result<Point>,
) -> Result<Action> {
    let positioned = ["x", "y", "at"].iter().any(|k| c.get(k).is_some());
    let delta = |key: &str| -> Result<i32> {
        Ok(c.get(key)
            .map(|v| v.as_f64().context("invalid scroll delta"))
            .transpose()?
            .unwrap_or(0.)
            .round() as i32)
    };
    let a = match kind {
        "move" => Action::Move {
            at: location(c, "at", size, pointer)?,
        },
        "click" | "double" => {
            let at = if positioned {
                location(c, "at", size, pointer)?
            } else {
                pointer()?
            };
            let button = button(c)?;
            ensure!(
                c.get("count").is_none_or(|v| v == 1 || v == 2),
                "invalid click count"
            );
            if kind == "double" || c["count"] == 2 {
                Action::Double { at, button }
            } else {
                Action::Click { at, button }
            }
        }
        "drag" => Action::Drag {
            at: location(c, "from", size, &pointer)?,
            to: location(c, "to", size, pointer)?,
            button: button(c)?,
        },
        "scroll" => {
            let at = if positioned {
                Some(location(c, "at", size, pointer)?)
            } else {
                None
            };
            Action::Scroll {
                at,
                dx: delta("dx")?,
                dy: delta("dy")?,
            }
        }
        "hotkey" | "press" => Action::Press { key: key(c)? },
        "text" => Action::Text {
            text: c["text"].as_str().context("missing text")?.into(),
        },
        "sleep" | "wait" => Action::Wait {
            ms: match (c.get("ms"), c.get("seconds")) {
                (Some(n), None) => n.as_u64().context("invalid duration")?,
                (None, Some(n)) => (n
                    .as_f64()
                    .filter(|v| (0. ..=60.).contains(v))
                    .context("invalid seconds")?
                    * 1000.)
                    .round() as u64,
                (None, None) if kind == "wait" => 0,
                _ => bail!("missing or ambiguous duration"),
            },
        },
        _ => bail!("unsupported command"),
    };
    a.validate(size)?;
    Ok(a)
}

pub(super) struct Update<'a> {
    wire: &'a Value,
    id: &'a str,
    op: &'a str,
    kind: &'a str,
    command: &'a Value,
}

// Reject a malformed envelope before any of its commands can run. A delta
// can legally omit the full command, but a ready update cannot.
fn updates(input: &Value) -> Result<Vec<Update<'_>>> {
    input
        .as_array()
        .context("expected command updates")?
        .iter()
        .map(|u| {
            let id = u
                .get("id")
                .or_else(|| u.get("command_id"))
                .and_then(Value::as_str)
                .context("missing command ID")?;
            ensure!(
                (1..=256).contains(&id.len()) && u.get("command_id").is_none_or(|v| v == id),
                "invalid command ID"
            );
            let op = u["op"].as_str().context("missing command operation")?;
            let command = &u["command"];
            let kind = command["type"].as_str().unwrap_or_default();
            match op {
                "ready" => ensure!(!kind.is_empty(), "missing ready command"),
                "delta" => drawing::validate_append(u["field"].as_str(), &u["append"])?,
                "begin" | "cancelled" => (),
                _ => bail!("unknown command operation"),
            }
            Ok(Update {
                wire: u,
                id,
                op,
                kind: kind.strip_prefix("computer.").unwrap_or(kind),
                command,
            })
        })
        .collect()
}

fn cancelled() -> Arc<Value> {
    Arc::new(json!({"status":"failed","code":"cancelled"}))
}

impl<'d> Commands<'d> {
    pub fn new(call: bool, frame: watch::Receiver<Option<Instant>>, host: Option<Host>) -> Self {
        Self {
            call,
            drawing: drawing::Drawing::new(host.as_ref()),
            host,
            paused: false,
            blocked: false,
            start: Instant::now(),
            frame,
            interval: Duration::ZERO,
            last_gesture: None,
            input: None,
            batch_seq: None,
            active_task: None,
            receipts: HashMap::new(),
            tools: HashMap::new(),
            previews: HashMap::new(),
            bytes: 0,
            last_memory: None,
            inspection: None,
        }
    }

    pub async fn interrupt(&mut self, turn: &Turn<'_>) -> Result<()> {
        self.release()?;
        self.drawing
            .discard(turn.operator.desktop()?.capture_display(), None)
            .await?;
        self.drawing.suspend(false).await
    }

    pub fn pause(&mut self, paused: bool) -> Result<()> {
        if self.paused != paused {
            self.paused = paused;
            if let Some(host) = &self.host {
                host.notify(Event::Paused(paused))?;
            }
        }
        Ok(())
    }

    // Keep receipts and preview generations across the entire connection
    // so redelivery after a switch cannot target the new desktop. Retire
    // the old display's geometry, ink and all native hold guards together.
    pub fn retire_display(&mut self) -> Result<()> {
        self.release()?;
        self.input.take();
        self.drawing.reset();
        self.inspection = None;
        self.pause(true)
    }

    pub async fn wait_for_screen(&mut self) -> Result<()> {
        self.frame.mark_unchanged();
        tokio::time::timeout(Duration::from_secs(10), self.frame.changed())
            .await
            .context("Skydive screen switch timed out")??;
        Ok(())
    }

    pub async fn dismiss(
        &mut self,
        turn: &Turn<'_>,
        target: cyberhand_computer_use::cursor::annotations::LayerId,
    ) -> Result<()> {
        self.drawing
            .dismiss(turn.operator.desktop()?.capture_display(), target)
            .await
    }

    pub async fn clear(&mut self, turn: &Turn<'_>, event: &Value) -> Result<()> {
        self.drawing
            .apply(
                turn.operator.desktop()?.capture_display(),
                "annotations.clear",
                event,
            )
            .await?;
        Ok(())
    }

    pub fn holding(&self) -> bool {
        self.input.as_ref().is_some_and(InputSequence::active)
    }

    pub fn check(&self) -> Result<()> {
        if let Some(input) = &self.input {
            input.check()?;
        }
        Ok(())
    }

    pub fn modifiers(&self) -> Vec<&str> {
        self.input
            .iter()
            .flat_map(InputSequence::keys)
            .filter(|k| matches!(*k, "ctrl" | "alt" | "shift" | "super"))
            .collect()
    }

    fn held(&mut self, desktop: &'d Desktop) -> Result<&mut InputSequence<'d>> {
        if self.input.is_none() {
            self.input = Some(desktop.input_sequence()?);
        }
        Ok(self.input.as_mut().unwrap())
    }

    fn release(&mut self) -> Result<()> {
        if let Some(input) = &mut self.input {
            input.release()?;
        }
        Ok(())
    }

    // Ordered delivery allows a single forward sequence. Known command
    // IDs are safe to repeat, but a stale batch cannot introduce a new ID.
    pub fn accept<'a>(&mut self, batch: &'a Value) -> Result<Vec<Update<'a>>> {
        let parsed = updates(&batch["updates"])?;
        if let Some(seq) = batch.get("batch_seq") {
            let seq = seq.as_u64().context("invalid batch sequence")?;
            if self.batch_seq.is_some_and(|last| seq <= last) {
                ensure!(
                    parsed.iter().all(|u| self.receipts.contains_key(u.id)),
                    "stale command batch"
                );
            } else {
                self.batch_seq = Some(seq);
            }
        }
        Ok(parsed)
    }

    fn timestamp(&self) -> u64 {
        self.start.elapsed().as_micros() as u64
    }

    pub async fn label(&mut self, turn: &Turn<'_>, event: &Value) -> Result<()> {
        self.drawing
            .apply(turn.operator.desktop()?.capture_display(), "label", event)
            .await?;
        Ok(())
    }

    fn remember(&mut self, id: &str, receipt: Arc<Value>) -> Option<Finish> {
        // Charge the encoded result even if its page is shared. No entry
        // can be forgotten while another update is eligible to execute.
        self.bytes += id.len() + receipt.to_string().len();
        if self.receipts.len() + self.tools.len() + 1 >= RECEIPT_COUNT
            || self.bytes >= RECEIPT_BYTES
        {
            return Some(Finish {
                status: "handoff",
                message: "The Skydive command history is full. Verify progress before continuing in a new connection.".into(),
            });
        }
        self.receipts.insert(id.into(), receipt);
        None
    }

    // The generic wire envelope has no authority to run shell commands,
    // access real files or call tools from the parent conversation. Only
    // this desktop task's typed note operations and geometry are exposed.
    pub async fn tool(
        &mut self,
        turn: &Turn<'d>,
        event: &Value,
        generation: &mut watch::Receiver<u64>,
        epoch: u64,
    ) -> Result<Value> {
        let id = event["call_id"]
            .as_str()
            .filter(|s| (1..=256).contains(&s.len()))
            .context("invalid Skydive tool ID")?;
        if let Some(saved) = self.tools.get(id) {
            return Ok(saved.clone());
        }
        self.check()?;
        let run = async {
            let name = event["name"].as_str().unwrap_or_default();
            let mut args = match &event["arguments"] {
                Value::Object(_) => event["arguments"].clone(),
                Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
                Value::Null => json!({}),
                _ => Value::Null,
            };
            if !args.is_object() || args.get("type").is_some() {
                return Ok(json!({"error":"invalid arguments"}));
            }
            if name == "computer.inspect" && args == json!({}) {
                let [width, height] = turn.operator.desktop()?.size();
                return Ok(json!({"width":width,"height":height,"os":std::env::consts::OS}));
            }
            if !memory::is_tool(name) {
                return Ok(json!({"error":"unsupported tool"}));
            }
            args["type"] = json!(name);
            Ok::<_, anyhow::Error>(turn.memory.call(args).await)
        };
        let output = if self.paused || self.blocked {
            json!({"error":"cancelled"})
        } else {
            tokio::select! {
                biased;
                _ = generation.wait_for(|&g| g != epoch) => json!({"error":"cancelled"}),
                output = run => output?,
            }
        };
        let status = if output.get("error").is_some() {
            "failed"
        } else {
            "succeeded"
        };
        let receipt =
            json!({"type":"tool.result.submit","call_id":id,"status":status,"output":output});
        self.bytes += id.len() + receipt.to_string().len();
        ensure!(
            self.receipts.len() + self.tools.len() + 1 < RECEIPT_COUNT
                && self.bytes < RECEIPT_BYTES,
            "Skydive tool history is full"
        );
        self.tools.insert(id.into(), receipt.clone());
        Ok(receipt)
    }

    pub async fn apply<'a>(
        &mut self,
        turn: &mut Turn<'d>,
        input: Vec<Update<'a>>,
        generation: &mut watch::Receiver<u64>,
        epoch: u64,
        timing: &mut super::skydive::Telemetry,
    ) -> Result<(ResultBatch<'a>, Option<Finish>)> {
        let size = turn.operator.desktop()?.size();
        let mut results = vec![];
        let mut finish = None;
        for Update {
            wire,
            id,
            op,
            kind,
            command: c,
        } in input
        {
            if matches!(op, "begin" | "delta") {
                if !self.receipts.contains_key(id) {
                    // A later receipt or safety verdict must never make a
                    // partial command received behind the gate executable.
                    let started = self.previews.entry(id.into()).or_insert(Some(epoch));
                    if self.blocked {
                        *started = None;
                    }
                    let show = *started == Some(*generation.borrow());
                    ensure!(
                        self.previews.len() <= 1024,
                        "too many pending Skydive commands"
                    );
                    if show {
                        self.drawing
                            .preview(turn.operator.desktop()?.capture_display(), id, wire)
                            .await?;
                    }
                }
                continue;
            }
            self.drawing
                .discard(turn.operator.desktop()?.capture_display(), Some(id))
                .await?;
            let started = self.previews.remove(id).unwrap_or(Some(epoch));
            if op == "cancelled" {
                if !self.receipts.contains_key(id) {
                    finish = self.remember(id, cancelled());
                    if finish.is_some() {
                        break;
                    }
                }
                continue;
            }
            if let Some(saved) = self.receipts.get(id) {
                if kind == "confirm"
                    && let Some(host) = &self.host
                {
                    host.retire(id);
                }
                results.push((id, saved.clone(), self.timestamp()));
                continue;
            }
            // One gate covers desktop input, task memory and termination.
            // Dropping an operation releases held input. Never re-run an
            // ambiguous operation even if the peer redelivers it as ready.
            // Conversation, cancellation and visible answers remain
            // available while control is paused. No @memory writes,
            // pointer, keyboard or subsequent questions can get through.
            let passive = matches!(kind, "release" | "hangup" | "stop" | "confirm.cancel")
                || !self.blocked && drawing::supported(kind) && kind != "label";
            let began = Instant::now();
            let (receipt, completed) = if started != Some(*generation.borrow())
                || (self.paused || self.blocked) && !passive
            {
                (cancelled(), None)
            } else {
                tokio::select! {
                    biased;
                    _ = generation.wait_for(|&g| Some(g) != started) => {
                        turn.session.record("interrupted",
                            "A Skydive interruption cut off a command. Check partial effects before repeating it.")?;
                        (cancelled(), None)
                    }
                    result = self.execute(turn, id, kind, c, size) => result?,
                }
            };
            if kind == "confirm"
                && let Some(host) = &self.host
            {
                // The generation can change before the prompt is shown or
                // while awaiting the local answer. Both cases are denials.
                host.retire(id);
                if receipt["status"] != "succeeded" {
                    self.pause(true)?;
                }
            }
            if receipt["status"] != "succeeded" || completed.is_some() {
                self.release()?;
            }
            timing.command(id, wire, began);
            finish = completed.or_else(|| self.remember(id, receipt.clone()));
            results.push((id, receipt, self.timestamp()));
            if finish.is_some() {
                break;
            }
        }
        // A multi-batch drag keeps the native close control disabled
        // until the button and held modifiers have actually been released.
        if !self.holding() {
            self.drawing.suspend(false).await?;
        }
        Ok((ResultBatch(results), finish))
    }

    async fn execute(
        &mut self,
        turn: &mut Turn<'d>,
        id: &str,
        kind: &str,
        c: &Value,
        size: Point,
    ) -> Result<(Arc<Value>, Option<Finish>)> {
        let mut finish = None;
        let mut receipt = json!({"status":"succeeded"});
        let desktop = turn.operator.desktop()?;
        if kind != "release" {
            self.check()?;
        }
        let gesture = matches!(
            kind,
            "hold" | "press" | "hotkey" | "text" | "move" | "drag" | "click" | "double" | "scroll"
        );
        if gesture {
            // An interval spaces complete gestures. Never lengthen a
            // held chord, drag or release, or delay the local stop path.
            if !self.holding()
                && let Some(last) = self.last_gesture
                && let Some(wait) = self.interval.checked_sub(last.elapsed())
            {
                tokio::time::sleep(wait).await;
            }
            // Waiting for the first picture must leave the media loop
            // runnable. Check again for each command after a long sleep.
            let frame = &mut self.frame;
            let fresh = tokio::time::timeout(
                Duration::from_secs(2),
                frame.wait_for(|last| last.is_some_and(|t| t.elapsed() < Duration::from_secs(2))),
            )
            .await;
            if !matches!(fresh, Ok(Ok(_))) {
                return Ok((
                    Arc::new(json!({"status":"failed","code":"stale_frame"})),
                    None,
                ));
            }
        }
        if matches!(kind, "move" | "click" | "double" | "scroll" | "drag") {
            self.drawing.suspend(true).await?;
        }
        match kind {
            "confirm.cancel" => (),
            "confirm" if self.host.is_some() => {
                // No further desktop command can be polled while the UI
                // owns the question. Release input before showing it.
                self.release()?;
                let text = ["title", "text", "message"]
                    .iter()
                    .filter_map(|k| c[*k].as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                if text.is_empty() || !self.host.as_ref().unwrap().confirm(id, text).await {
                    receipt = json!({"status":"failed","code":"execution_failed"});
                }
            }
            "stop" if self.host.is_some() => {
                self.interrupt(turn).await?;
                self.pause(true)?;
            }
            "hold" => {
                let name = key(c)?;
                self.held(desktop)?.hold(&name).await?;
                turn.actions += 1;
                turn.session.record("action", "hold key")?;
            }
            "drag" if c.get("to").is_none() => {
                let at = if c.get("from").is_some() {
                    location(c, "from", size, || desktop.pointer_position())?
                } else if ["x", "y", "at"].iter().any(|k| c.get(k).is_some()) {
                    location(c, "at", size, || desktop.pointer_position())?
                } else {
                    desktop.pointer_position()?
                };
                self.held(desktop)?.drag(at, button(c)?).await?;
                turn.actions += 1;
                turn.session.record("action", "begin drag")?;
            }
            "release" => {
                if c.get("button").is_some() {
                    self.held(desktop)?.release_button(button(c)?)?;
                } else if ["key", "character", "name"]
                    .iter()
                    .any(|k| c.get(k).is_some())
                {
                    self.held(desktop)?.release_key(&key(c)?)?;
                } else {
                    self.release()?;
                }
                turn.actions += 1;
                turn.session.record("action", "release input")?;
            }
            "inspect" => {
                if self.inspection.is_none() {
                    receipt["output"] =
                        json!({"width":size[0],"height":size[1],"os":std::env::consts::OS});
                    if let Some(result) = self.last_memory.take() {
                        receipt["output"]["memory"] = result;
                    }
                    self.inspection = Some(Arc::new(receipt));
                }
                return Ok((self.inspection.as_ref().unwrap().clone(), None));
            }
            // Only the reserved label is intercepted. Normal computer.text
            // input, even text resembling JSON, remains ordinary typing.
            "label"
                if c["text"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("@memory ")) =>
            {
                let raw = c["text"].as_str().unwrap().trim_start_matches("@memory ");
                let result = match serde_json::from_str::<Value>(raw) {
                    Ok(input) if input["type"].as_str().is_some_and(memory::is_tool) => {
                        turn.memory.call(input).await
                    }
                    _ => json!({"error":"invalid memory call"}),
                };
                receipt["output"] = result.clone();
                self.last_memory = Some(result);
                self.inspection = None;
            }
            kind if drawing::supported(kind) => {
                match self
                    .drawing
                    .apply(turn.operator.desktop()?.capture_display(), kind, c)
                    .await
                {
                    Ok(Some(output)) => receipt["output"] = output,
                    Ok(None) => (),
                    Err(_) => {
                        receipt["status"] = json!("failed");
                        receipt["code"] = json!("execution_failed");
                    }
                }
            }
            "task.activate" | "task.dismiss" | "task.finish" if self.call => {
                // The desktop call can contain many tasks. A completion
                // retires one objective without closing either media track.
                let task = c.get("task_id").map(Value::to_string);
                if kind == "task.activate" {
                    self.active_task = task;
                } else if task.is_none() || task == self.active_task {
                    self.active_task = None;
                }
                let text = c["title"]
                    .as_str()
                    .or_else(|| c["text"].as_str())
                    .unwrap_or_default();
                turn.session.record(kind, text)?;
                if !text.is_empty() || kind != "task.activate" {
                    self.label(turn, &json!({"label_id":"task", "title":text}))
                        .await?;
                }
            }
            "task.activate" | "task.dismiss" => (),
            "stop" | "hangup" | "task.finish" => {
                let message = c["text"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .or_else(|| c["title"].as_str())
                    .unwrap_or("");
                finish = Some(Finish {
                    status: "done",
                    message: message.into(),
                });
            }
            _ => match action(kind, c, size, || desktop.pointer_position()) {
                Ok(Action::Wait { ms }) if self.holding() => {
                    let deadline = tokio::time::Instant::now() + Duration::from_millis(ms);
                    loop {
                        tokio::time::sleep_until(
                            deadline.min(tokio::time::Instant::now() + Duration::from_millis(50)),
                        )
                        .await;
                        self.check()?;
                        if tokio::time::Instant::now() >= deadline {
                            break;
                        }
                    }
                    turn.actions += 1;
                    turn.session.record("action", "wait with held input")?;
                }
                Ok(a) => turn.act(serde_json::to_value(a)?).await?,
                Err(_) => {
                    let (code, message) = if kind == "confirm" {
                        (
                            "needs_confirmation",
                            "The desktop task requires confirmation.",
                        )
                    } else {
                        (
                            "unsupported_action",
                            "The requested desktop action requires direct control.",
                        )
                    };
                    receipt["status"] = json!("failed");
                    receipt["code"] = json!(code);
                    finish = Some(Finish {
                        status: "handoff",
                        message: message.into(),
                    });
                }
            },
        }
        if gesture && receipt["status"] == "succeeded" {
            self.last_gesture = Some(Instant::now());
        }
        Ok((Arc::new(receipt), finish))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_ledgers_hand_back_control_without_evicting_earlier_results() {
        let mut commands = Commands::new(false, watch::channel(None).1, None);
        let first = Arc::new(json!({"status":"failed","code":"cancelled"}));
        assert!(commands.remember("old", first.clone()).is_none());
        commands.bytes = RECEIPT_BYTES - 1;
        assert_eq!(
            commands.remember("new", first.clone()).unwrap().status,
            "handoff"
        );
        assert!(Arc::ptr_eq(&commands.receipts["old"], &first));
        assert!(!commands.receipts.contains_key("new"));
    }

    #[test]
    fn points_have_no_implicit_origin() {
        let pos = |c: Value| location(&c, "at", [640, 480], || Ok([48, 72]));
        assert_eq!(
            pos(json!({"relative":true,"x":-8,"y":7})).unwrap(),
            [40, 79]
        );
        assert_eq!(
            pos(json!({"x":{"relative":4},"y":{"relative":-2}})).unwrap(),
            [52, 70]
        );
        assert_eq!(pos(json!({"at":{"x":0.5,"y":0.25}})).unwrap(), [320, 120]);
        assert_eq!(pos(json!({"at":[1,1]})).unwrap(), [639, 479]);
        assert_eq!(
            pos(json!({"x":{"absolute":1},"y":{"absolute":1}})).unwrap(),
            [1, 1]
        );
        for bad in [
            json!({"at":[1]}),
            json!({"x":0}),
            json!({"x":1,"y":-0.1}),
            json!({"x":{"absolute":5},"y":{"relative":4}}),
            json!({"at":[640,3]}),
        ] {
            assert!(pos(bad).is_err());
        }
        assert!(action("drag", &json!({"x":0,"y":0}), [640, 480], || Ok([0, 0])).is_err());
    }

    #[test]
    fn validate_whole_envelope_and_distinguish_previews() {
        let mut batch = json!([{"op":"begin","command_id":"a"},{"op":"delta","id":"a","append":"note"},
            {"op":"ready","id":"a","command":{"type":"computer.click"}}]);
        assert_eq!(updates(&batch).unwrap()[2].kind, "click");
        batch
            .as_array_mut()
            .unwrap()
            .push(json!({"op":"ready","id":"b"}));
        assert!(updates(&batch).is_err());
        assert!(updates(&json!([{"op":"begin","id":"x","command_id":"y"}])).is_err());
        assert!(
            updates(&json!([{"op":"delta","id":"x","field":"points","append":"1,2"}])).is_err()
        );
    }
}
