//! Chrome trace-event JSON understood by Perfetto. A parallel index is
//! local to one invocation. Merged shards may use the same index at the
//! same instant, so assign overlapping attempts to distinct tracks.
use anyhow::Result;
use serde_json::{Value, json};
use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap};

fn ticks(value: &Value) -> u64 {
    value.as_u64().unwrap_or_default().saturating_mul(1000)
}

fn color(row: &Value) -> &'static str {
    match row["status"].as_str() {
        Some("failed") => "bad",
        Some("timedOut") => "terrible",
        Some("interrupted") => "yellow",
        Some("skipped") => "grey",
        _ if row["error"].is_object() => "bad",
        _ => "good",
    }
}

pub(super) fn render(out: &Value) -> Result<Vec<u8>> {
    let mut attempts = vec![];
    let mut origin = ticks(&out["startTime"]);
    for test in out["tests"].as_array().unwrap() {
        for row in test["results"].as_array().unwrap() {
            let start = ticks(row.get("startTime").unwrap_or(&out["startTime"]));
            origin = origin.min(start);
            attempts.push((start, test, row))
        }
    }
    attempts.sort_by_key(|v| v.0);
    let mut events = vec![];
    let mut used = BTreeSet::<u64>::new();
    let mut occupied = BTreeSet::<u64>::new();
    let mut available = BTreeSet::new();
    let mut finishing = BinaryHeap::new();
    for (time, test, row) in attempts {
        let start = time - origin;
        let steps = || row["steps"].as_array().into_iter().flatten();
        let mut end = start.saturating_add(ticks(&row["duration"]));
        for step in steps() {
            let when = ticks(&step["startTime"]).saturating_sub(origin).max(start);
            end = end.max(when.saturating_add(ticks(&step["duration"])));
        }
        while let Some(&Reverse((until, tid))) = finishing.peek() {
            if until > start {
                break;
            }
            occupied.remove(&tid);
            available.insert(tid);
            finishing.pop();
        }
        let preferred = row["parallelIndex"]
            .as_u64()
            .unwrap_or(0)
            .min(u32::MAX as u64)
            + 1;
        let tid = if occupied.contains(&preferred) {
            // A new synthetic track never changes the parallel index
            // reported in the event arguments.
            available
                .pop_first()
                .unwrap_or_else(|| used.last().copied().unwrap_or(0) + 1)
        } else {
            preferred
        };
        available.remove(&tid);
        occupied.insert(tid);
        used.insert(tid);
        finishing.push(Reverse((end, tid)));
        let attachments = row["attachments"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|a| json!({"name":a["name"],"contentType":a["contentType"],"path":a["path"]}))
            .collect::<Vec<_>>();
        events.push(json!({"name":test["title"],"cat":"test","ph":"X","pid":1,"tid":tid,
            "ts":start,"dur":end-start,"cname":color(row),
            "args":{"project":test["project"],"testId":test["testId"],"titlePath":test["titlePath"],
            "workerIndex":row["workerIndex"],"parallelIndex":row["parallelIndex"],"retry":row["retry"],
            "status":row["status"],"expectedStatus":row["expectedStatus"],"timeout":test["timeout"],
            "location":{"file":test["file"],"line":test["line"],"column":test["column"]},
            "tags":test["tags"],"annotations":row["annotations"],"attachments":attachments,"errors":row["errors"]}}));
        // Quantized wall times can put a child a millisecond outside
        // its parent. Clip at each ancestor so nesting remains valid.
        let mut stack = vec![];
        for step in steps() {
            let depth = step["titlePath"].as_array().map_or(1, Vec::len).max(1);
            stack.truncate(depth - 1);
            let (left, right) = stack.last().copied().unwrap_or((start, end));
            let when = ticks(&step["startTime"])
                .saturating_sub(origin)
                .clamp(left, right);
            let until = when.saturating_add(ticks(&step["duration"])).min(right);
            stack.push((when, until));
            events.push(json!({"name":step["title"],"ph":"X","cat":step["category"].as_str().unwrap_or("test.step"),
                "ts":when,"dur":until-when,"pid":1,"tid":tid,"cname":color(step),
                "args":{"location":step["location"],"error":step["error"],"annotations":step["annotations"]}}))
        }
    }
    for error in out["errors"].as_array().into_iter().flatten() {
        events.push(json!({"name":"error","cat":"error","ph":"i","s":"g","pid":1,"tid":0,
            "ts":ticks(&out["startTime"]).saturating_sub(origin).saturating_add(ticks(&out["duration"])),
            "args":error}));
    }
    events.sort_by_key(|e| e["ts"].as_u64());
    let mut rows = vec![
        json!({"name":"process_name","cat":"__metadata","ph":"M","ts":0,"pid":1,"tid":0,
        "args":{"name":"CyberHand Test"}}),
    ];
    for tid in used {
        rows.push(
            json!({"name":"thread_name","cat":"__metadata","ph":"M","ts":0,"pid":1,"tid":tid,
            "args":{"name":format!("Worker {}",tid-1)}}),
        );
    }
    rows.append(&mut events);
    let mut data = json!({"displayTimeUnit":"ms","metadata":{"cyberhand-version":env!("CARGO_PKG_VERSION"),
        "start-time":super::report::timestamp(&out["startTime"])?,"duration":out["duration"],"status":out["result"]}});
    data["traceEvents"] = Value::Array(rows);
    Ok(serde_json::to_vec(&data)?)
}
