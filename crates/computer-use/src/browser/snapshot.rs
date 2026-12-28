//! Native accessibility nodes retain the browser's computed role, name
//! and states. Diff results include ordering as well as additions and
//! removals, so a consumer can rebuild the exact subsequent snapshot.
use super::{Locator, Page};
use anyhow::{Context, Result, ensure};
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SnapshotOptions {
    pub root: Option<Locator>,
    pub depth: Option<u32>,
    pub boxes: bool,
    pub interactive: bool,
    pub query: Option<String>,
    pub regex: bool,
    pub context: Option<usize>,
    /// Maximum number of search hits, before adding nearby rows and their ancestors.
    pub max_results: Option<usize>,
    /// Independent cap on the size of the final result.
    pub limit: Option<usize>,
    pub since: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub depth: u32,
    pub role: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub name: String,
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none", default)]
    pub reference: Option<String>,
    #[serde(skip_serializing_if = "Value::is_null", default)]
    pub value: Value,
    #[serde(skip_serializing_if = "Value::is_null", default)]
    pub states: Value,
    #[serde(rename = "box", skip_serializing_if = "Option::is_none", default)]
    pub bounds: Option<[f64; 4]>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub id: String,
    pub nodes: Vec<Node>,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub base: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub removed: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub order: Vec<String>,
}

pub(super) struct Cache {
    pub(super) epoch: String,
    pub(super) aria: HashMap<String, super::aria::Reference>,
    seen: HashSet<u64>,
    previous: Option<(String, String, Vec<Node>)>,
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            epoch: format!("e{}_", &Uuid::new_v4().simple().to_string()[..8]),
            aria: HashMap::new(),
            seen: HashSet::new(),
            previous: None,
        }
    }
}
impl Cache {
    pub fn reference(&self, name: &str) -> Result<u64> {
        name.strip_prefix(&self.epoch)
            .and_then(|n| n.parse::<u64>().ok())
            .filter(|key| self.seen.contains(key))
            .context("stale reference or wrong tab. Take a new snapshot")
    }
    pub(super) fn save(
        &mut self,
        mut next: Snapshot,
        scope: String,
        requested: Option<&str>,
    ) -> Snapshot {
        let mut ids = HashSet::new();
        let mut usable = !next.truncated;
        for node in &next.nodes {
            if let Some(id) = node
                .reference
                .as_deref()
                .and_then(|r| r.strip_prefix(&self.epoch))
                .and_then(|s| s.parse::<u64>().ok())
            {
                if !ids.insert(id) {
                    usable = false
                }
            } else {
                usable = false
            }
        }
        if self.seen.len() + ids.len() > 32768 {
            self.seen.clear();
        }
        self.seen.extend(ids);
        let prev = self.previous.take();
        if !usable {
            return next;
        }
        self.previous = Some((scope.clone(), next.id.clone(), next.nodes.clone()));
        if let Some((key, base, old)) = prev
            && key == scope
            && Some(base.as_str()) == requested
        {
            let mut old: HashMap<_, _> = old
                .iter()
                .map(|node| (node.reference.as_ref().unwrap(), node))
                .collect();
            let mut delta = Snapshot {
                id: next.id.clone(),
                base: Some(base),
                removed: vec![],
                order: vec![],
                nodes: vec![],
                truncated: false,
            };
            for node in &next.nodes {
                let id = node.reference.as_ref().unwrap();
                delta.order.push(id.clone());
                if old.remove(id) != Some(node) {
                    delta.nodes.push(node.clone());
                }
            }
            delta.removed.extend(old.keys().map(|id| (*id).clone()));
            delta.removed.sort();
            if serde_json::to_vec(&delta).unwrap().len() < serde_json::to_vec(&next).unwrap().len()
            {
                next = delta;
            }
        }
        next
    }
}

pub(super) fn short(value: &Value) -> String {
    let s = value.as_str().unwrap_or_default();
    s[..s.floor_char_boundary(s.len().min(4096))].to_owned()
}

// Layout node indexes map to DOM indexes, not directly to AX indexes.
// Bounds are relative to the viewport, including after a vertical scroll.
fn layout(data: &Value) -> HashMap<u64, [f64; 4]> {
    let mut boxes = HashMap::new();
    for doc in data["documents"].as_array().into_iter().flatten() {
        let layout = &doc["layout"];
        for (i, index) in layout["nodeIndex"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            if let Some(id) = index
                .as_u64()
                .and_then(|n| doc["nodes"]["backendNodeId"][n as usize].as_u64())
                && let Ok(mut bounds) =
                    serde_json::from_value::<[f64; 4]>(layout["bounds"][i].clone())
            {
                bounds[0] -= doc["scrollOffsetX"].as_f64().unwrap_or_default();
                bounds[1] -= doc["scrollOffsetY"].as_f64().unwrap_or_default();
                boxes.insert(id, bounds);
            }
        }
    }
    boxes
}

// Native accessibility and remote ARIA trees differ in structure. Once
// flattened, both use the same search radius, result limits and diff rules.
pub(super) fn interactive(role: &str, states: &Value) -> bool {
    states["focusable"] == true
        || matches!(
            role,
            "button"
                | "link"
                | "checkbox"
                | "textbox"
                | "radio"
                | "option"
                | "switch"
                | "slider"
                | "menuitem"
                | "combobox"
                | "tab"
                | "treeitem"
        )
}

impl SnapshotOptions {
    pub(super) fn pattern(&self) -> Result<Option<regex::Regex>> {
        let re = if let Some(query) = &self.query {
            ensure!(!query.is_empty(), "provide non-empty search text or regex");
            ensure!(
                self.max_results != Some(0),
                "maxResults must be a positive integer"
            );
            let (expression, case) = if !self.regex {
                (regex::escape(query), true)
            } else if let Some((body, flags)) =
                query.strip_prefix('/').and_then(|v| v.rsplit_once('/'))
            {
                ensure!(
                    flags.is_empty() || flags == "i",
                    "supported regular expression flag is i"
                );
                (body.to_string(), flags == "i")
            } else {
                (query.clone(), false)
            };
            Some(
                RegexBuilder::new(&expression)
                    .case_insensitive(case)
                    .size_limit(1 << 20)
                    .build()?,
            )
        } else {
            None
        };
        Ok(re)
    }
    pub(super) fn finish(
        &self,
        mut rows: Vec<Node>,
        mut truncated: bool,
        re: Option<regex::Regex>,
    ) -> Snapshot {
        if let Some(re) = re {
            let radius = self.context.unwrap_or(3).min(128);
            let mut keep = vec![false; rows.len()];
            let mut remaining = self.max_results.unwrap_or(usize::MAX);
            for (i, row) in rows.iter().enumerate() {
                if re.is_match(&row.name)
                    || re.is_match(&row.role)
                    || row.value.as_str().is_some_and(|v| re.is_match(v))
                {
                    if remaining == 0 {
                        truncated = true;
                        break;
                    }
                    remaining -= 1;
                    keep[i.saturating_sub(radius)..(i + radius + 1).min(rows.len())].fill(true);
                }
            }
            // A flattened tree is in preorder. Walk backwards to include
            // the ancestors of every snippet without rescanning the tree
            // from its root for each match.
            let mut depth = 0;
            for (row, visible) in rows.iter().zip(&mut keep).rev() {
                if *visible || row.depth < depth {
                    *visible = true;
                    depth = row.depth;
                }
            }
            rows = rows
                .into_iter()
                .zip(keep)
                .filter_map(|(r, keep)| keep.then_some(r))
                .collect();
        }
        let limit = self.limit.unwrap_or(2048).min(16384);
        if rows.len() > limit {
            rows.truncate(limit);
            truncated = true;
        }
        Snapshot {
            id: Uuid::new_v4().to_string(),
            nodes: rows,
            truncated,
            base: None,
            removed: vec![],
            order: vec![],
        }
    }
}

impl Page<'_> {
    pub async fn snapshot(&self, options: SnapshotOptions) -> Result<Snapshot> {
        self.read_snapshot(options, true).await
    }

    // Diagnostic snapshots must not replace a caller's previous diff
    // baseline or grant new references to actions outside that snapshot.
    pub(super) async fn read_snapshot(
        &self,
        options: SnapshotOptions,
        publish: bool,
    ) -> Result<Snapshot> {
        let root = if let Some(root) = &options.root {
            Some(
                self.node(root).await?["backendNodeId"]
                    .as_u64()
                    .context("element has no DOM identity")?,
            )
        } else {
            None
        };
        let re = options.pattern()?;
        let epoch = self.attached(|t| t.cache.epoch.clone())?;
        let frame = self.frame_id().await?;
        let inspector = self.browser.inspector();
        let tree = if inspector {
            self.call(
                "Inspector.snapshot",
                json!({"frameId":frame,"boxes":options.boxes}),
            )
            .await?
        } else {
            self.call("Accessibility.getFullAXTree", json!({"frameId":frame}))
                .await?
        };
        let nodes = tree["nodes"]
            .as_array()
            .context("missing accessibility tree")?;
        let index: HashMap<_, _> = nodes
            .iter()
            .filter_map(|n| Some((n["nodeId"].as_str()?, n)))
            .collect();
        let start = match root {
            None => nodes.first(),
            Some(id) => nodes.iter().find(|n| n["backendDOMNodeId"] == id),
        }
        .context("no accessibility subtree for this node")?;
        let boxes = if options.boxes && !inspector {
            layout(
                &self
                    .call("DOMSnapshot.captureSnapshot", json!({"computedStyles":[]}))
                    .await?,
            )
        } else {
            HashMap::new()
        };
        let mut stack = vec![(start, 0)];
        let mut rows = Vec::new();
        let mut bytes = 0usize;
        let mut truncated = tree["truncated"] == true;
        while let Some((node, depth)) = stack.pop() {
            if options.depth.is_some_and(|max| depth > max) {
                continue;
            }
            let role = short(&node["role"]["value"]);
            let name = short(&node["name"]["value"]);
            let mut states = Value::Null;
            for property in node["properties"].as_array().into_iter().flatten() {
                if let Some(k) = property["name"].as_str()
                    && matches!(
                        k,
                        "checked"
                            | "pressed"
                            | "disabled"
                            | "selected"
                            | "expanded"
                            | "focused"
                            | "required"
                            | "readonly"
                            | "level"
                            | "invalid"
                            | "busy"
                            | "focusable"
                            | "modal"
                            | "multiselectable"
                            | "orientation"
                            | "hasPopup"
                            | "editable"
                            | "valuemin"
                            | "valuemax"
                            | "valuetext"
                    )
                    && (property["value"]["value"] != false
                        || matches!(k, "checked" | "expanded" | "pressed" | "selected"))
                {
                    states[k] = property["value"]["value"].clone();
                }
            }
            let interactive = interactive(&role, &states);
            let include = node["ignored"] != true
                && !matches!(role.as_str(), "InlineTextBox" | "none" | "presentation")
                && !(role == "generic" && name.is_empty() && !interactive)
                && (!options.interactive || interactive);
            if include {
                let backend = node["backendDOMNodeId"].as_u64();
                let row = Node {
                    role,
                    name,
                    depth,
                    states,
                    reference: backend.map(|id| format!("{epoch}{id}")),
                    bounds: if inspector {
                        node.get("box")
                            .and_then(|bounds| serde_json::from_value(bounds.clone()).ok())
                    } else {
                        backend.and_then(|id| boxes.get(&id).copied())
                    },
                    value: node["value"]["value"].clone(),
                };
                bytes += serde_json::to_vec(&row)?.len();
                if rows.len() >= 16384 || bytes > 4 << 20 {
                    truncated = true;
                    break;
                }
                rows.push(row);
            }
            if let Some(children) = node["childIds"].as_array() {
                for child in children.iter().rev() {
                    if let Some(child) = child.as_str().and_then(|id| index.get(id)) {
                        stack.push((child, depth + u32::from(include)));
                    }
                }
            }
        }
        let next = options.finish(rows, truncated, re);
        if !publish {
            return Ok(next);
        }
        let mut scope = serde_json::to_value(&options)?;
        scope["since"] = Value::Null;
        scope["frame"] = json!(frame);
        self.browser.wire.state(|state| {
            let t = state
                .targets
                .iter_mut()
                .find(|t| t.info.id == self.id && t.cache.epoch == epoch)
                .context("document changed during snapshot")?;
            Ok(t.cache
                .save(next, scope.to_string(), options.since.as_deref()))
        })
    }
}
