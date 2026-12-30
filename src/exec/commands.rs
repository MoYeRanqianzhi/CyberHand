//! Skydive sends previews and deltas before a command becomes executable.
//! Cache the receipt, including cancellation, so a redelivery cannot repeat
//! a physical input. Command IDs only have meaning within one RTC connection.
use super::{Finish, Turn, memory};
use crate::desktop::{Action, Point};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{collections::HashMap, fmt::Write, sync::Arc};

// An evicted command ID would make an old click executable again. End the
// delegation at a bounded ledger instead. The limits apply independently
// to many small commands and to commands returning large memory pages.
const RECEIPT_COUNT: usize = 65_536;
const RECEIPT_BYTES: usize = 8 << 20;

#[derive(serde::Serialize)]
struct ResultItem<'a> {
    command_id: &'a str,
    #[serde(flatten)]
    receipt: &'a Value,
}

/// Store only references in the outgoing batch. Hundreds of repeated
/// inspections can otherwise expand one small packet into many megabytes.
pub(super) struct ResultBatch<'a>(Vec<(&'a str, Arc<Value>)>);

impl ResultBatch<'_> {
    pub fn encoded(&self) -> impl Iterator<Item = Result<String>> {
        self.0.iter().map(|(command_id, receipt)| {
            Ok(serde_json::to_string(&ResultItem {
                command_id,
                receipt,
            })?)
        })
    }
}

#[derive(Default)]
pub(super) struct Commands {
    receipts: HashMap<String, Arc<Value>>,
    bytes: usize,
    last_memory: Option<Value>,
    inspection: Option<Arc<Value>>,
    frame_input: Option<u64>,
    frame_output: Option<u64>,
    pub paused: bool,
}

fn location(c: &Value, key: &str, size: Point) -> Result<Point> {
    let point = match c.get(key) {
        Some(v) => v,
        None if key != "to" => c,
        None => bail!("Supply the drag destination in to"),
    };
    let (x, y) = if let Some(pair) = point.as_array() {
        ensure!(pair.len() == 2, "Supply each point as [x,y]");
        (&pair[0], &pair[1])
    } else {
        (&point["x"], &point["y"])
    };
    let axes = x.is_object() || y.is_object();
    let absolute = c
        .get("absolute")
        .map(|v| v.as_bool().context("absolute must be true or false"))
        .transpose()?;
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
        .context("Supply numeric x and y coordinates")?;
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
    ensure!(
        p[0] < size[0] && p[1] < size[1],
        "Position outside the {}x{} screen",
        size[0],
        size[1]
    );
    Ok(p)
}

fn action(kind: &str, c: &Value, size: Point) -> Result<Action> {
    ensure!(
        c.get("relative").is_none_or(|v| v == false),
        "relative movement is unsupported"
    );
    let button = || {
        c.get("button")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .context("Use left, middle or right for button")
            .map(|b| b.unwrap_or_default())
    };
    let delta = |key: &str| -> Result<i32> {
        Ok(c.get(key)
            .map(|v| v.as_f64().context("invalid scroll delta"))
            .transpose()?
            .unwrap_or(0.)
            .round() as i32)
    };
    let a = match kind {
        "move" => Action::Move {
            at: location(c, "at", size)?,
        },
        "click" | "double" => {
            let at = location(c, "at", size)?;
            let button = button()?;
            if kind == "double" {
                Action::Double { at, button }
            } else {
                Action::Click { at, button }
            }
        }
        "drag" => Action::Drag {
            at: location(c, "from", size)?,
            to: location(c, "to", size)?,
            button: button()?,
        },
        "scroll" => {
            let at = if ["x", "y", "at"].iter().any(|k| c.get(k).is_some()) {
                Some(location(c, "at", size)?)
            } else {
                None
            };
            Action::Scroll {
                at,
                dx: delta("dx")?,
                dy: delta("dy")?,
            }
        }
        "hotkey" | "press" => Action::Press {
            key: ["key", "name", "character"]
                .iter()
                .find_map(|k| c[*k].as_str().filter(|s| !s.is_empty()))
                .context("missing key")?
                .into(),
        },
        "text" => Action::Text {
            text: c["text"].as_str().context("missing text")?.into(),
        },
        "sleep" | "wait" => Action::Wait {
            ms: c["ms"]
                .as_u64()
                .context("Supply ms as a nonnegative integer")?,
        },
        _ => bail!("This command requires direct control"),
    };
    a.validate(size)?;
    Ok(a)
}

struct Update<'a> {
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
                "begin" | "delta" | "cancelled" => (),
                _ => bail!("unknown command operation"),
            }
            Ok(Update {
                id,
                op,
                kind: kind.strip_prefix("computer.").unwrap_or(kind),
                command,
            })
        })
        .collect()
}

impl Commands {
    // Frame telemetry is optional and may be partial. Do not accumulate
    // it as billable usage or use it to infer the server's retained history.
    pub(super) fn frame_tokens(&mut self, totals: &Value) {
        self.frame_input = totals["input_tokens"].as_u64();
        self.frame_output = totals["output_tokens"].as_u64();
    }

    fn status(&self, turn: &Turn<'_>) -> String {
        let mut text = String::new();
        crate::runtime::begin(&mut text, turn.started, None);
        text.push_str("Context: managed by the server\n");
        if let Some(window) = turn.request.client.context_window() {
            writeln!(text, "Context window: {window} tokens").unwrap();
        }
        if let Some(input) = self.frame_input {
            writeln!(text, "Latest frame input: {input} tokens").unwrap();
        }
        if let Some(output) = self.frame_output {
            writeln!(text, "Latest frame output: {output} tokens").unwrap();
        }
        text.push_str("</runtime>");
        text
    }

    fn remember(&mut self, id: &str, receipt: Arc<Value>) -> Option<Finish> {
        // Charge the encoded result even if its page is shared. No entry
        // can be forgotten while another update is eligible to execute.
        self.bytes += id.len() + receipt.to_string().len();
        if self.receipts.len() + 1 >= RECEIPT_COUNT || self.bytes >= RECEIPT_BYTES {
            return Some(Finish {
                status: "handoff",
                message: "The Skydive command history is full. Verify progress before continuing in a new connection.".into(),
            });
        }
        self.receipts.insert(id.into(), receipt);
        None
    }

    pub async fn apply<'a>(
        &mut self,
        turn: &mut Turn<'_>,
        input: &'a Value,
    ) -> Result<(ResultBatch<'a>, Option<Finish>)> {
        ensure!(!self.paused, "desktop control is paused for review");
        let size = turn.operator.desktop()?.size();
        let mut results = vec![];
        let mut finish = None;
        let mut sent_status = false;
        let mut blocked = false;
        for Update {
            id,
            op,
            kind,
            command: c,
        } in updates(input)?
        {
            if op == "cancelled" && !self.receipts.contains_key(id) {
                let receipt = Arc::new(json!({"status":"failed","code":"cancelled",
                    "output":{"error":"Command cancelled before execution."}}));
                if let Some(limit) = self.remember(id, receipt) {
                    finish = Some(limit);
                    break;
                }
            }
            if op != "ready" {
                continue;
            }
            if let Some(saved) = self.receipts.get(id) {
                results.push((id, saved.clone()));
                continue;
            }
            let mut receipt = json!({"status":"succeeded"});
            match kind {
                // Every ID still receives a durable receipt. Otherwise a
                // repeated update could execute the stale tail on retry.
                _ if blocked && kind != "inspect" => {
                    receipt = json!({"status":"failed","code":"skipped_after_input_failure",
                        "output":{"error":"Skipped after a pointer conflict. Inspect the current target."}});
                }
                "inspect" => {
                    if self.inspection.is_none() {
                        receipt["output"] =
                            json!({"width":size[0],"height":size[1],"os":std::env::consts::OS});
                        if let Some(result) = self.last_memory.take() {
                            receipt["output"]["memory"] = result;
                        }
                        self.inspection = Some(Arc::new(receipt.take()));
                    }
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
                        _ => {
                            json!({"error":"After @memory supply one JSON object with type read, write, edit, glob, grep, move or delete."})
                        }
                    };
                    receipt["output"] = result.clone();
                    self.last_memory = Some(result);
                    self.inspection = None;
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
                _ => match action(kind, c, size) {
                    Ok(a) => {
                        if let Some(feedback) = turn.act(serde_json::to_value(a)?).await? {
                            if let Some(code) = feedback.get("error_code") {
                                receipt["status"] = json!("failed");
                                receipt["code"] = code.clone();
                                blocked = true;
                            }
                            receipt["output"] = feedback;
                        }
                    }
                    Err(reason) => {
                        // action() only exposes fixed field diagnostics and
                        // display bounds. The command and parser sources can
                        // contain private text. Keep them out of both replies.
                        let (code, message) = if kind == "confirm" {
                            (
                                "needs_confirmation",
                                "The desktop task requires confirmation.".to_owned(),
                            )
                        } else {
                            (
                                "unsupported_action",
                                format!(
                                    "Command rejected. {reason}. Check earlier effects before continuing."
                                ),
                            )
                        };
                        receipt["status"] = json!("failed");
                        receipt["code"] = json!(code);
                        receipt["output"]["error"] = json!(message);
                        finish = Some(Finish {
                            status: "handoff",
                            message,
                        });
                    }
                },
            }
            let mut receipt = if kind == "inspect" {
                self.inspection.as_ref().unwrap().clone()
            } else {
                Arc::new(receipt)
            };
            if finish.is_none() {
                // Skydive has no client-side inference boundary. Piggyback
                // one snapshot on the first new result, never append a fake
                // user message. Keep the shared inspection free of old
                // clocks and replay an acknowledged ID byte-for-byte.
                if !sent_status {
                    Arc::make_mut(&mut receipt)["output"]["runtime"] = json!(self.status(turn));
                    sent_status = true;
                }
                finish = self.remember(id, receipt.clone());
            }
            results.push((id, receipt));
            if finish.is_some() {
                break;
            }
        }
        Ok((ResultBatch(results), finish))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_ledgers_hand_back_control_without_evicting_earlier_results() {
        let mut commands = Commands::default();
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
    fn command_rejections_identify_the_field_without_echoing_it() {
        let click = json!({"at":[0,0],"button":"private-value"});
        let error = action("click", &click, [640, 480]).unwrap_err().to_string();
        assert!(error.contains("button") && !error.contains("private-value"));
        let outside = json!({"at":[650,20]});
        let error = action("move", &outside, [640, 480])
            .unwrap_err()
            .to_string();
        assert!(error.contains("640x480"));
    }

    #[test]
    fn points_have_no_implicit_origin() {
        let pos = |c: Value| location(&c, "at", [640, 480]);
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
        assert!(action("drag", &json!({"x":0,"y":0}), [640, 480]).is_err());
    }

    #[test]
    fn validate_whole_envelope_and_distinguish_previews() {
        let mut batch = json!([{"op":"begin","command_id":"a"},{"op":"delta","id":"a"},
            {"op":"ready","id":"a","command":{"type":"computer.click"}}]);
        assert_eq!(updates(&batch).unwrap()[2].kind, "click");
        batch
            .as_array_mut()
            .unwrap()
            .push(json!({"op":"ready","id":"b"}));
        assert!(updates(&batch).is_err());
        assert!(updates(&json!([{"op":"begin","id":"x","command_id":"y"}])).is_err());
    }
}
