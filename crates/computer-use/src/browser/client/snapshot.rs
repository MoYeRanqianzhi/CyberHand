//! Playwright's short ARIA references can repeat across pages and document
//! loads. Issue local aliases and resolve them only in the originating
//! frame and selector path, including references in nested locators.
use super::{PlaywrightBrowser, PlaywrightPage, state::State};
use crate::browser::{
    SnapshotOptions,
    actions::text,
    aria,
    snapshot::{Cache, Node, interactive, short},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    time::Duration,
};

#[derive(Default)]
pub(super) struct View {
    cache: Cache,
    refs: HashMap<String, (u64, String)>,
}

fn hash(v: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

fn path(p: &Value) -> u64 {
    // Page operations from scripts carry an empty frame list. They
    // share the same target as a direct call with no frame path.
    hash((
        p.get("frame"),
        p["frames"].as_array().filter(|a| !a.is_empty()),
    ))
}

impl State {
    pub fn invalidate_views(&mut self, page: &str) {
        // A parent snapshot may include an arbitrary number of nested
        // cross-origin frames. A child reload can recycle its own e1.
        self.views
            .retain(|id, _| self.objects.get(id).is_some_and(|o| o.parent != page))
    }
}

fn bounds(node: &Value) -> Option<[f64; 4]> {
    let b = &node["box"];
    Some([
        b["x"].as_f64()?,
        b["y"].as_f64()?,
        b["width"].as_f64()?,
        b["height"].as_f64()?,
    ])
}

fn flatten(tree: &Value, options: &SnapshotOptions) -> Result<(Vec<Node>, bool)> {
    let mut rows = Vec::new();
    let mut stack = vec![(tree, 0u32)];
    let mut bytes = 0;
    while let Some((item, depth)) = stack.pop() {
        if options.depth.is_some_and(|max| depth > max) {
            continue;
        }
        if let Some(children) = item.as_array() {
            stack.extend(children.iter().rev().map(|v| (v, depth)));
            continue;
        }
        let role = item["role"].as_str().unwrap_or("text");
        let mut states = Value::Null;
        for key in [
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
            "cursor",
            "url",
            "placeholder",
        ] {
            if let Some(v) = item.get(key) {
                states[key] = v.clone()
            }
        }
        let include =
            !options.interactive || interactive(role, &states) || item["cursor"] == "pointer";
        if include {
            let name = if item.is_string() {
                short(item)
            } else if role == "text" {
                short(&item["text"])
            } else {
                short(&item["name"])
            };
            let row = Node {
                depth,
                role: role.into(),
                name,
                states,
                value: if role == "text" {
                    Value::Null
                } else {
                    item["text"].clone()
                },
                reference: item["ref"].as_str().map(String::from),
                bounds: if options.boxes { bounds(item) } else { None },
            };
            bytes += serde_json::to_vec(&row)?.len();
            if rows.len() >= 16384 || bytes > 4 << 20 {
                return Ok((rows, true));
            }
            rows.push(row)
        }
        if let Some(children) = item.get("children") {
            stack.push((children, depth + u32::from(include)));
        }
    }
    Ok((rows, false))
}

impl PlaywrightBrowser {
    pub(super) fn resolve(&self, frame: &str, p: &Value, key: &str) -> Result<String> {
        let scope = path(p);
        self.rpc.state(|s| {
            let view = s
                .views
                .get(frame)
                .context("stale reference or wrong tab. Take a new snapshot")?;
            if key.contains('_') {
                view.cache.reference(key)?;
            }
            view.refs
                .get(key)
                .filter(|(k, _)| *k == scope)
                .map(|(_, raw)| raw.clone())
                .context("stale reference or wrong frame. Take a new snapshot")
        })
    }

    pub(super) async fn read_tree(
        &self,
        frame: &str,
        p: &Value,
        action: &str,
        mut args: Value,
        limit: Duration,
    ) -> Result<Value> {
        let structured = matches!(action, "snapshot" | "find");
        if action == "find" {
            text(p, "query")?;
        }
        let ai = structured || p["mode"] == "ai";
        let yaml = action == "aria-snapshot";
        for key in ["mode", "depth", "boxes"] {
            if let Some(v) = p.get(key) {
                args[key] = v.clone()
            }
        }
        if !ai {
            let method = if yaml {
                "ariaSnapshot"
            } else {
                "ariaSnapshotJSON"
            };
            return Ok(self.call(frame, method, args, limit).await?["snapshot"].take());
        }
        let options: SnapshotOptions = if structured {
            serde_json::from_value(p.clone())?
        } else {
            SnapshotOptions::default()
        };
        let pattern = options.pattern()?;
        let path = path(p);
        let epoch = self.rpc.state(|s| {
            if s.views.len() >= 64 && !s.views.contains_key(frame) {
                // Bound retained diff trees even on sites that keep many
                // tabs alive. Eviction invalidates aliases, never retargets.
                if let Some(id) = s.views.keys().next().cloned() {
                    s.views.remove(&id);
                }
            }
            s.views.entry(frame.into()).or_default().cache.epoch.clone()
        });
        args["mode"] = json!("ai");
        let mut scope = serde_json::to_value(&options)?;
        scope["since"] = Value::Null;
        scope["selector"] = args["selector"].clone();
        let mut tree = self.call(frame, "ariaSnapshotJSON", args, limit).await?["snapshot"].take();
        ensure!(
            tree.is_array() && serde_json::to_vec(&tree)?.len() <= 4 << 20,
            "invalid or oversized ARIA snapshot"
        );
        let mut refs = HashMap::new();
        let mut stack = vec![&mut tree];
        while let Some(node) = stack.pop() {
            if let Value::Object(obj) = node {
                if let Some(raw) = obj.get("ref").and_then(Value::as_str) {
                    // The peer's value will become part of a channel selector.
                    // Accept only element IDs, never a selector expression.
                    let (prefix, number) = raw.split_once('e').context("invalid ARIA reference")?;
                    ensure!(
                        raw.len() <= 48
                            && (prefix.is_empty()
                                || prefix.strip_prefix('f').is_some_and(
                                    |n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
                                ))
                            && !number.is_empty()
                            && number.bytes().all(|b| b.is_ascii_digit()),
                        "invalid ARIA reference"
                    );
                    let id = hash((&epoch, path, raw));
                    let key = if structured {
                        format!("{epoch}{id}")
                    } else {
                        format!("e{id}")
                    };
                    ensure!(refs.len() < 16384, "too many remote references");
                    refs.insert(key.clone(), (path, raw.to_owned()));
                    obj.insert("ref".into(), json!(key));
                }
                if let Some(children) = obj.get_mut("children") {
                    stack.push(children)
                }
            } else if let Value::Array(children) = node {
                stack.extend(children)
            }
        }
        let snapshot = if structured {
            let (rows, truncated) = flatten(&tree, &options)?;
            Some(options.finish(rows, truncated, pattern))
        } else {
            None
        };
        let result = self.rpc.state(|s| -> Result<_> {
            let view = s
                .views
                .get_mut(frame)
                .filter(|v| v.cache.epoch == epoch)
                .context("document changed during snapshot")?;
            if view.refs.len() + refs.len() > 32768 {
                view.refs.clear()
            }
            view.refs.extend(refs);
            Ok(snapshot.map(|next| {
                view.cache
                    .save(next, scope.to_string(), options.since.as_deref())
            }))
        })?;
        if let Some(snapshot) = result {
            Ok(serde_json::to_value(snapshot)?)
        } else if yaml {
            Ok(json!(aria::render(&tree)))
        } else {
            Ok(tree)
        }
    }
}

impl PlaywrightPage<'_> {
    /// Identity of the top document as last committed on this connection.
    pub fn document_id(&self) -> Result<String> {
        self.browser.rpc.state(|s| Self::document(s, &self.id))
    }

    fn document(s: &State, id: &str) -> Result<String> {
        let page = s.guid(id, "Page")?;
        s.frame(s.main(page)?)?
            .loader_id
            .context("no document for this page")
    }

    /// Observe this page's current document while a command is in flight.
    /// The observer cannot issue commands or keep the connection alive.
    pub fn observe_document(&self) -> impl Fn() -> Result<String> + use<> {
        let rpc = self.browser.rpc.child();
        let id = self.id.clone();
        move || {
            ensure!(rpc.connected(), "Playwright connection closed");
            rpc.state(|s| Self::document(s, &id))
        }
    }

    /// Capture a CSS-pixel preview or frozen annotation. A diagnostic
    /// tree does not replace the current diff base or grant references.
    pub async fn review_frame(&self, annotate: bool) -> Result<crate::browser::ReviewFrame> {
        let document = self.document_id()?;
        let page = self
            .browser
            .rpc
            .state(|s| s.guid(&self.id, "Page").map(String::from))?;
        let frame = self.frame()?;
        let limit = Duration::from_secs(8);
        let options = if annotate {
            json!({"scale":"css","type":"png","mask":[]})
        } else {
            json!({"scale":"css","type":"jpeg","quality":68,"mask":[]})
        };
        let (mut image, snapshot) = tokio::try_join!(
            self.browser.rpc.call(&page, "screenshot", options, limit),
            async {
                if !annotate {
                    return Ok(None);
                }
                let result = self
                    .browser
                    .rpc
                    .call(&frame, "ariaSnapshotJSON", json!({"boxes":true}), limit)
                    .await?;
                let tree = &result["snapshot"];
                ensure!(tree.is_array(), "missing remote accessibility tree");
                let options = SnapshotOptions {
                    boxes: true,
                    ..Default::default()
                };
                let (mut rows, truncated) = flatten(tree, &options)?;
                for row in &mut rows {
                    row.reference = None;
                }
                Ok(Some(options.finish(rows, truncated, None)))
            }
        )?;
        ensure!(
            self.document_id()? == document,
            "document changed during review capture"
        );
        let Value::String(base64) = image["binary"].take() else {
            anyhow::bail!("missing review image")
        };
        Ok(crate::browser::ReviewFrame {
            document,
            base64,
            snapshot,
            mime: if annotate { "image/png" } else { "image/jpeg" }.into(),
        })
    }
}
