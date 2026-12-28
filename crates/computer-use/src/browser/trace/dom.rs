//! Convert the browser's columnar snapshot to a passive tree. Read native
//! document data rather than invoking accessors supplied by page scripts.
//! Frames, including cross-process documents, retain their native IDs.
use super::Page;
use anyhow::Result;
use serde_json::{Value, json};

// The frame ID comes from the protocol, never the document. Keep a
// shared work budget across all origins of one observation.
pub(super) async fn inspect(page: &Page<'_>, id: &str, budget: &mut u64) -> Result<Vec<Value>> {
    let world = page.world(false).await?;
    let snapshot=crate::browser::value(page.call("Runtime.callFunctionOn",json!({
        "executionContextId":world,"returnByValue":true,"functionDeclaration":include_str!("document.js"),
        "arguments":[{"value":*budget}]
    })).await?)?;
    *budget = snapshot["remaining"].as_u64().unwrap_or(0).min(*budget);
    let mut frames = documents(&snapshot);
    for frame in &mut frames {
        frame["frameId"] = json!(id);
    }
    Ok(frames)
}

fn string<'a>(table: &'a Value, index: &Value) -> &'a str {
    index
        .as_u64()
        .and_then(|i| table[i as usize].as_str())
        .unwrap_or("")
}

pub(super) fn documents(snapshot: &Value) -> Vec<Value> {
    let strings = &snapshot["strings"];
    let mut result = vec![];
    let mut remaining = 2usize << 20;
    for doc in snapshot["documents"]
        .as_array()
        .into_iter()
        .flatten()
        .take(128)
    {
        let nodes = &doc["nodes"];
        let count = nodes["nodeType"].as_array().map_or(0, Vec::len).min(32_768);
        let mut trees = Vec::<Option<Value>>::with_capacity(count);
        let mut depths = vec![0; count];
        let mut root = None;
        let mut limited = doc["truncated"] == true;
        let mut values = nodes["inputValue"]["index"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .peekable();
        for i in 0..count {
            let parent = nodes["parentIndex"][i]
                .as_u64()
                .map(|n| n as usize)
                .filter(|n| *n < i);
            let value = if values
                .peek()
                .is_some_and(|(_, v)| v.as_u64() == Some(i as u64))
            {
                let (index, _) = values.next().unwrap();
                Some(string(strings, &nodes["inputValue"]["value"][index]))
            } else {
                None
            };
            let kind = nodes["nodeType"][i].as_u64();
            let tag = string(strings, &nodes["nodeName"][i]);
            let is_root = kind == Some(1) && tag == "HTML" && root.is_none();
            if is_root {
                root = Some(i)
            }
            if let Some(p) = parent {
                depths[i] = depths[p] + 1
            }
            if depths[i] > 64 || remaining == 0 {
                limited = true;
                trees.push(None);
                continue;
            }
            if !is_root && parent.is_none_or(|p| trees[p].is_none()) {
                trees.push(None);
                continue;
            }
            let mut charge = |text: &str| {
                if text.len() > remaining {
                    limited = true;
                    remaining = 0;
                    false
                } else {
                    remaining -= text.len();
                    true
                }
            };
            let item = match kind {
                Some(3) => {
                    let text = string(strings, &nodes["nodeValue"][i]);
                    charge(text).then(|| json!(text))
                }
                Some(1)
                    if !matches!(
                        tag,
                        "SCRIPT" | "NOSCRIPT" | "OBJECT" | "EMBED" | "BASE" | "META"
                    ) && charge(tag) =>
                {
                    let mut attrs = serde_json::Map::new();
                    for pair in nodes["attributes"][i]
                        .as_array()
                        .map(Vec::as_slice)
                        .unwrap_or_default()
                        .as_chunks::<2>()
                        .0
                    {
                        let key = string(strings, &pair[0]);
                        let val = string(strings, &pair[1]);
                        let lower = key.to_ascii_lowercase();
                        if lower.starts_with("on")
                            || matches!(
                                lower.as_str(),
                                "srcdoc"
                                    | "nonce"
                                    | "integrity"
                                    | "value"
                                    | "formaction"
                                    | "action"
                            )
                            || val
                                .trim_start()
                                .to_ascii_lowercase()
                                .starts_with("javascript:")
                        {
                            continue;
                        }
                        if !charge(key) || !charge(val) {
                            break;
                        }
                        attrs.insert(key.to_owned(), json!(val));
                    }
                    if let Some(val) = value
                        && !matches!(
                            attrs
                                .get("type")
                                .and_then(Value::as_str)
                                .map(str::to_ascii_lowercase)
                                .as_deref(),
                            Some("password" | "hidden" | "file")
                        )
                        && charge(val)
                    {
                        attrs.insert("value".into(), json!(val));
                    }
                    Some(json!([tag, attrs]))
                }
                _ => None,
            };
            trees.push(item);
        }
        let Some(root) = root else { continue };
        // Move each child just once. Reverse traversal puts siblings in
        // reverse order, corrected locally when their parent is complete.
        for i in (root..count).rev() {
            if let Some(Value::Array(node)) = &mut trees[i] {
                node[2..].reverse()
            }
            if i != root
                && let Some(child) = trees[i].take()
                && let Some(p) = nodes["parentIndex"][i].as_u64()
                && let Some(Value::Array(parent)) = &mut trees[p as usize]
            {
                parent.push(child)
            }
        }
        if let Some(tree) = trees[root].take() {
            let mut data = json!({"frameId":string(strings,&doc["frameId"]),
                "frameUrl":string(strings,&doc["documentURL"]),"doctype":"html",
                "resourceOverrides":[],"truncated":limited || nodes["nodeType"].as_array().is_some_and(|nodes|nodes.len()>count)});
            data["html"] = tree;
            result.push(data)
        }
        if remaining == 0 {
            break;
        }
    }
    result
}
