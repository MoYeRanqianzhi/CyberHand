//! A passive document snapshot for each frame. Keep the native owner
//! mapping on the host so identical URLs, srcdoc and cross-origin frames
//! cannot redirect a recorded child to a different element.
use super::Page;
use crate::browser::{Frame, locator::Group};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

pub(super) async fn inspect(
    page: &Page<'_>,
    id: &str,
    frames: &[Frame],
    budget: &mut u64,
    remaining: &mut usize,
) -> Result<Value> {
    let world = page.world(false).await?;
    let group = Group {
        page,
        name: uuid::Uuid::new_v4().to_string(),
    };
    let mut args = vec![json!({"value":*budget})];
    let mut owners = Vec::new();
    for child in frames.iter().filter(|f| f.parent_id.as_deref() == Some(id)) {
        // An owner can vanish during navigation. Omit that reference
        // instead of inferring a correspondence from URL or DOM order.
        let Ok(node) = page.owner_backend(&child.id).await else {
            continue;
        };
        let Ok(object) = page.resolve_backend(&node, world, &group.name).await else {
            continue;
        };
        if let Some(key) = object["objectId"].as_str() {
            owners.push(child.id.as_str());
            args.push(json!({"objectId":key}));
        }
    }
    let snapshot = crate::browser::value(page.call("Runtime.callFunctionOn",json!({
        "executionContextId":world,"returnByValue":true,"functionDeclaration":include_str!("document.js"),
        "arguments":args
    })).await?)?;
    *budget = snapshot["remaining"].as_u64().unwrap_or(0).min(*budget);
    document(&snapshot, id, &owners, remaining)
}

fn document(snapshot: &Value, id: &str, owners: &[&str], remaining: &mut usize) -> Result<Value> {
    let table = snapshot["strings"]
        .as_array()
        .context("missing DOM strings")?;
    let rows = snapshot["rows"].as_array().context("missing DOM rows")?;
    ensure!(rows.len() <= 32768, "too many DOM nodes");
    let string = |index: &Value| {
        index
            .as_u64()
            .and_then(|n| table.get(n as usize))
            .and_then(Value::as_str)
            .context("invalid DOM string")
    };
    let mut nodes = Vec::with_capacity(rows.len());
    let mut limited = snapshot["truncated"] == true;
    // An interned string may be referenced thousands of times. Bound
    // the expanded text separately across the entire frame collection.
    for row in rows {
        let row = row
            .as_array()
            .filter(|r| r.len() >= 3)
            .context("invalid DOM node")?;
        let mut charge = |text: &str| {
            if text.len() > *remaining {
                limited = true;
                *remaining = 0;
                false
            } else {
                *remaining -= text.len();
                true
            }
        };
        let value = if row[1] == -1 {
            let text = string(&row[2])?;
            if !charge(text) {
                break;
            }
            json!(text)
        } else {
            let tag = string(&row[1])?;
            if !charge(tag) {
                break;
            }
            let mut attrs = serde_json::Map::new();
            for [key, val] in row[3..].as_chunks::<2>().0 {
                let (key, val) = (string(key)?, string(val)?);
                if val
                    .trim_start()
                    .get(..11)
                    .is_some_and(|v| v.eq_ignore_ascii_case("javascript:"))
                {
                    continue;
                }
                if !charge(key) || !charge(val) {
                    break;
                }
                attrs.insert(key.to_owned(), json!(val));
            }
            if matches!(tag, "IFRAME" | "FRAME")
                && let Some(frame) = row[2].as_u64().and_then(|i| owners.get(i as usize))
            {
                attrs.insert("src".into(), json!(format!("/snapshot/{frame}")));
            }
            Value::Array(vec![json!(tag), Value::Object(attrs)])
        };
        nodes.push(value);
        if *remaining == 0 {
            limited |= nodes.len() < rows.len();
            break;
        }
    }
    ensure!(
        nodes.first().is_some_and(|n| n[0] == "HTML"),
        "missing document root"
    );
    // Move each child exactly once. Reverse traversal puts siblings in
    // reverse order, corrected locally when their parent is complete.
    for i in (0..nodes.len()).rev() {
        if let Some(node) = nodes[i].as_array_mut() {
            node[2..].reverse()
        }
        if i != 0 {
            let parent = rows[i][0]
                .as_u64()
                .filter(|&n| n < i as u64)
                .context("invalid DOM parent")?;
            let child = nodes[i].take();
            nodes[parent as usize]
                .as_array_mut()
                .context("invalid DOM parent")?
                .push(child);
        }
    }
    let mut frame = json!({"frameId":id,"frameUrl":string(&snapshot["documentURL"])?,
        "doctype":"html","resourceOverrides":[],"truncated":limited});
    frame["html"] = nodes.swap_remove(0);
    Ok(frame)
}
