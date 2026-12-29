//! ARIA snapshots expose a portable nested tree. The native accessibility
//! snapshot and its diff cursor stay independent. Frame stitching uses
//! protocol adoption, never cross-origin JavaScript in the parent page.
use super::{Locator, Page, locator::Group, value};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
};
use uuid::Uuid;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AriaMode {
    #[default]
    Default,
    Ai,
}

/// Portable snapshots default to the whole document. AI mode includes
/// live references and visible child frames. Coordinates are viewport
/// CSS pixels, including the transforms of all ancestor frames.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AriaOptions {
    pub root: Option<Locator>,
    pub mode: AriaMode,
    pub boxes: bool,
    pub depth: Option<u32>,
    pub timeout: Option<u64>,
}

impl AriaOptions {
    /// The same template language matches portable ARIA snapshots in
    /// embedded JavaScript interpreters and on a browser connection.
    pub const JAVASCRIPT_MATCHER: &str = include_str!("aria_template.js");
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Reference {
    pub frame: String,
    world: i64,
    node: u64,
    session: String,
}

const COLLECT: &str = concat!(
    "function(root,options){",
    include_str!("inspector/nodes.js"),
    "\n",
    include_str!("aria.js"),
    "\nconst query=",
    include_str!("selectors.js"),
    "\nreturn collectAria(root,options,query([], 'semantics', {}))}"
);

impl Page<'_> {
    pub(super) fn aria_reference(&self, name: &str) -> Option<Reference> {
        self.browser
            .wire
            .state(|s| s.find(&self.top)?.cache.aria.get(name).cloned())
    }

    // References issued in one frame cannot name a node in another
    // frame, even when a renderer has recycled numeric object IDs.
    pub(super) async fn aria_object(&self, reference: &Reference, group: &str) -> Result<String> {
        ensure!(
            self.session == reference.session
                && self.frame_id().await? == reference.frame
                && self.world(false).await? == reference.world,
            "stale ARIA reference or wrong frame"
        );
        let result = self
            .call(
                "Runtime.callFunctionOn",
                json!({
                    "executionContextId":reference.world,
                    "functionDeclaration":"key=>globalThis.__cyberhandNodes.resolve(key)",
                    "arguments":[{"value":reference.node}],"objectGroup":group
                }),
            )
            .await?;
        result["result"]["objectId"]
            .as_str()
            .map(str::to_owned)
            .context("stale ARIA element reference")
    }

    /// Read the tree without rendering YAML. A text-only top-level
    /// fragment has role text. Text within a mixed child list is a string.
    pub async fn aria_snapshot_json(&self, options: AriaOptions) -> Result<Value> {
        self.read_aria(options, false).await
    }

    /// Render a snapshot using Playwright's indented ARIA template syntax.
    pub async fn aria_snapshot(&self, options: AriaOptions) -> Result<String> {
        Ok(render(&self.aria_snapshot_json(options).await?))
    }

    pub(super) async fn read_aria(&self, options: AriaOptions, probe: bool) -> Result<Value> {
        let ai = matches!(options.mode, AriaMode::Ai);
        let limit = options.depth.unwrap_or(40).min(40);
        let mut tree = Value::Null;
        let epoch = self
            .browser
            .wire
            .state(|s| s.find(&self.top).map(|t| t.cache.epoch.clone()))
            .context("tab closed")?;
        let mut refs = HashMap::new();
        let mut pending = vec![(self.clone(), String::new(), 0u32)];
        let mut count = 0;
        // Each fragment is read and released before opening the next
        // frame. No nested async calls or retained page object graphs.
        while let Some((page, path, depth)) = pending.pop() {
            count += 1;
            ensure!(count <= 256, "narrow the snapshot to at most 256 frames");
            let group = Group {
                page: &page,
                name: Uuid::new_v4().to_string(),
            };
            let mut root = json!({"value":null});
            let world = page.world(false).await?;
            let frame = page.frame_id().await?;
            if path.is_empty()
                && let Some(locator) = &options.root
            {
                let params = json!({"timeout":options.timeout});
                let node = if probe {
                    let row = page.resolve(locator, "node", &params).await?;
                    if row.get("retry").is_some() {
                        return Ok(Value::Null);
                    }
                    row
                } else {
                    page.query(locator, "node", params).await?
                };
                let obj = page
                    .call(
                        "DOM.resolveNode",
                        json!({"backendNodeId":node["backendNodeId"],
                    "executionContextId":world,"objectGroup":group.name}),
                    )
                    .await?;
                root = json!({"objectId":obj["object"]["objectId"].as_str().context("stale snapshot root")?});
            }
            let mut part=value(page.call("Runtime.callFunctionOn",json!({
                "executionContextId":world,"functionDeclaration":COLLECT,"objectGroup":group.name,
                "returnByValue":true,"arguments":[root,{"value":{"ai":ai,"boxes":options.boxes,
                    "depth":limit-depth,"transform":page.transform}}]
            })).await?)?;
            let rows = part["tree"].take();
            ensure!(rows.is_array(), "missing ARIA tree");
            let mut location = path;
            if location.is_empty() {
                tree = rows;
            } else {
                let owner = tree
                    .pointer_mut(&location)
                    .context("missing iframe in snapshot")?;
                owner["baseURI"] = part["baseURI"].take();
                if rows.as_array().unwrap().is_empty() {
                    continue;
                }
                owner["children"] = rows;
                location.push_str("/children");
            }
            if !ai {
                continue;
            }
            let mut todo = vec![(location, depth)];
            while let Some((base, level)) = todo.pop() {
                let children = tree
                    .pointer_mut(&base)
                    .and_then(Value::as_array_mut)
                    .context("invalid snapshot children")?;
                for (index, row) in children.iter_mut().enumerate() {
                    let Some(item) = row.as_object_mut() else {
                        continue;
                    };
                    if item.contains_key("children") {
                        todo.push((format!("{base}/{index}/children"), level + 1))
                    }
                    let Some(node) = item.remove("_node").and_then(|id| id.as_u64()) else {
                        continue;
                    };
                    let entry = Reference {
                        frame: frame.clone(),
                        session: page.session.clone(),
                        world,
                        node,
                    };
                    let mut hasher = DefaultHasher::new();
                    (
                        &epoch,
                        &entry.session,
                        &frame,
                        world,
                        node,
                        item.get("role"),
                        item.get("name"),
                    )
                        .hash(&mut hasher);
                    let stamp = hasher.finish();
                    let key = if page.frame.is_none() {
                        format!("e{stamp}")
                    } else {
                        format!("f{}e{stamp}", world.unsigned_abs())
                    };
                    item.insert("ref".into(), json!(key));
                    if item.get("role").and_then(Value::as_str) == Some("iframe") && level < limit {
                        let object = page.aria_object(&entry, &group.name).await?;
                        let info = page
                            .call("DOM.describeNode", json!({"objectId":object,"depth":0}))
                            .await?;
                        if info["node"]["frameId"].is_string() {
                            let child = page.frame_from_node(&info["node"]).await?;
                            pending.push((child, format!("{base}/{index}"), level + 1));
                        }
                    }
                    ensure!(refs.len() < 16384, "ARIA snapshot exceeds 16384 references");
                    refs.insert(key, entry);
                }
            }
        }
        ensure!(
            serde_json::to_vec(&tree)?.len() <= 4 << 20,
            "ARIA snapshot exceeds 4 MiB. Narrow the locator"
        );
        if ai {
            self.browser.wire.state(|s| -> Result<()> {
                let cache = &mut s
                    .targets
                    .iter_mut()
                    .find(|t| t.session == self.top && t.cache.epoch == epoch)
                    .context("document changed during snapshot")?
                    .cache;
                if cache.aria.len() + refs.len() > 32768 {
                    cache.aria.clear()
                }
                cache.aria.extend(refs);
                Ok(())
            })?;
        }
        Ok(tree)
    }
}

// Quote only where a plain YAML scalar would change type, split into
// another key or be read as an ARIA regular expression.
fn scalar(text: &str) -> String {
    let reserved = matches!(
        text.to_ascii_lowercase().as_str(),
        "yes" | "no" | "n" | "y" | "true" | "false" | "null" | "on" | "off" | "~" | ".inf" | ".nan"
    );
    // YAML readers also resolve dates, hexadecimal and octal numbers.
    // Quoting every numeric prefix keeps these strings portable across
    // the different implicit scalar types of YAML 1.1 and 1.2.
    let ambiguous = text
        .chars()
        .next()
        .is_none_or(|c| c.is_ascii_digit() || "-+?:!@#%*&\"'{}[]|>,`".contains(c));
    if ambiguous
        || reserved
        || text.starts_with('.') && text.parse::<f64>().is_ok()
        || text.ends_with(':')
        || text.contains(": ")
        || text.contains(" #")
        || (text.len() > 1 && text.starts_with('/') && text.ends_with('/'))
        || text.chars().any(char::is_control)
    {
        json!(text).to_string()
    } else {
        text.into()
    }
}

pub(super) fn render(tree: &Value) -> String {
    render_tree(tree, false)
}

// Snapshot suggestions can generalize counters, timestamps, UUIDs and
// amounts. Escape the rest as literal JavaScript regex text. In
// particular, punctuation in an accessible name cannot form a pattern.
fn dynamic(text: &str) -> Option<String> {
    use std::sync::LazyLock;
    static TOKENS: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?i-u:\b[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}\b)|",
            r"(?-u:\b[0-9]+(?:[.,][0-9]+)*(?:[bkmBKM]+|[hmsp]+)\b)|",
            r"(?-u:\b(?:[0-9]+,[0-9]+|[0-9]{2,}\.[0-9]+|[0-9]+\.[0-9]{2,}|[0-9]{2,})\b)"
        ))
        .expect("snapshot tokens")
    });
    let mut pattern = String::from("/");
    let mut end = 0;
    let escape = |s: &str, pattern: &mut String| {
        for c in s.chars() {
            if r"\^$.*+?()[]{}|/".contains(c) {
                pattern.push('\\')
            }
            pattern.push(c)
        }
    };
    for token in TOKENS.find_iter(text) {
        escape(&text[end..token.start()], &mut pattern);
        end = token.end();
        let word = token.as_str();
        let kind = if word.contains('-') {
            r"[0-9a-fA-F-]+"
        } else if word.ends_with(['b', 'k', 'm', 'B', 'K', 'M']) {
            r"[\d,.]+[bkmBKM]+"
        } else if word.ends_with(['h', 's', 'p']) {
            if word.contains(['.', ',']) {
                r"[\d,.]+[hmsp]+"
            } else {
                r"\d+[hmsp]+"
            }
        } else if word.contains('.') {
            r"\d+\.\d+"
        } else if word.contains(',') {
            r"\d+,\d+"
        } else {
            r"\d+"
        };
        pattern.push_str(kind);
    }
    if end == 0 {
        return None;
    }
    escape(&text[end..], &mut pattern);
    pattern.push('/');
    Some(pattern)
}

pub(super) fn suggestion(tree: &Value) -> String {
    render_tree(tree, true)
}

fn render_tree(tree: &Value, suggest: bool) -> String {
    let mut lines = Vec::new();
    let suggested = |s: &str| if suggest { dynamic(s) } else { None };
    let content = |s: &str| suggested(s).unwrap_or_else(|| scalar(s));
    let mut stack = vec![(tree, 0)];
    while let Some((node, depth)) = stack.pop() {
        if let Some(items) = node.as_array() {
            stack.extend(items.iter().rev().map(|v| (v, depth)));
            continue;
        }
        let mut key = node["role"].as_str().unwrap_or("text").to_string();
        if let Some(name) = node["name"].as_str() {
            key.push(' ');
            key.push_str(&suggested(name).unwrap_or_else(|| json!(name).to_string()));
        }
        for flag in [
            "checked",
            "disabled",
            "expanded",
            "active",
            "invalid",
            "level",
            "pressed",
            "required",
            "selected",
            "ariaHidden",
            "ref",
            "cursor",
        ] {
            match &node[flag] {
                Value::Null | Value::Bool(false) => {}
                Value::Bool(true) if flag == "ariaHidden" => key.push_str(" [aria-hidden]"),
                Value::Bool(true) => key.push_str(&format!(" [{flag}]")),
                val => key.push_str(&format!(
                    " [{flag}={}]",
                    val.as_str().map_or_else(|| val.to_string(), String::from)
                )),
            }
        }
        if let Some(rect) = node.get("box") {
            let values = ["x", "y", "width", "height"]
                .map(|k| ((rect[k].as_f64().unwrap_or_default() + 0.5).floor() as i64).to_string());
            key.push_str(&format!(" [box={}]", values.join(",")))
        }
        if key.contains(": ") || key.contains(" #") {
            key = format!("'{}'", key.replace('\'', "''"));
        }
        let pad = "  ".repeat(depth);
        let mut line = format!("{pad}- {key}");
        let props = ["url", "baseURI", "placeholder"];
        let text = node.as_str().or_else(|| node["text"].as_str());
        if node.get("children").is_some() || props.iter().any(|k| node.get(k).is_some()) {
            line.push(':');
            lines.push(line);
            for prop in props {
                if let Some(s) = node[prop].as_str() {
                    lines.push(format!("{pad}  - /{prop}: {}", scalar(s)));
                }
            }
            if let Some(s) = text {
                lines.push(format!("{pad}  - text: {}", content(s)))
            }
            if let Some(children) = node.get("children") {
                stack.push((children, depth + 1))
            }
        } else {
            if let Some(s) = text {
                line.push_str(&format!(": {}", content(s)))
            }
            lines.push(line);
        }
    }
    lines.join("\n")
}
