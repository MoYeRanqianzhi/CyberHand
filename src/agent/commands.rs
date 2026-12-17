//! Skydive sends previews and deltas before a command becomes executable.
//! Cache the receipt, including cancellation, so a redelivery cannot repeat
//! a physical input. Command IDs only have meaning within one RTC connection.
use super::{Finish, Turn, memory};
use crate::desktop::{Action, Point};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Commands {
    receipts: HashMap<String, Value>,
    last_memory: Option<Value>,
    pub paused: bool,
}

fn location(c: &Value, key: &str, size: Point) -> Result<Point> {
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
            ms: c["ms"].as_u64().context("missing duration")?,
        },
        _ => bail!("unsupported command"),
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
    pub async fn apply(
        &mut self,
        turn: &mut Turn<'_>,
        input: &Value,
    ) -> Result<(Vec<Value>, Option<Finish>)> {
        ensure!(!self.paused, "desktop control is paused for review");
        let size = turn.operator.desktop()?.size();
        let mut results = vec![];
        let mut finish = None;
        for Update {
            id,
            op,
            kind,
            command: c,
        } in updates(input)?
        {
            if op == "cancelled" {
                self.receipts.entry(id.into()).or_insert_with(
                    || json!({"command_id":id,"status":"failed","code":"cancelled"}),
                );
            }
            if op != "ready" {
                continue;
            }
            if let Some(saved) = self.receipts.get(id) {
                results.push(saved.clone());
                continue;
            }
            let mut receipt = json!({"command_id":id,"status":"succeeded"});
            match kind {
                "inspect" => {
                    receipt["output"] =
                        json!({"width":size[0],"height":size[1],"os":std::env::consts::OS});
                    if let Some(result) = &self.last_memory {
                        receipt["output"]["memory"] = result.clone();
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
                        _ => json!({"error":"invalid memory call"}),
                    };
                    receipt["output"] = result.clone();
                    self.last_memory = Some(result);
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
            self.receipts.insert(id.into(), receipt.clone());
            results.push(receipt);
            if finish.is_some() {
                break;
            }
        }
        Ok((results, finish))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
