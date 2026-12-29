//! A frame may move from its parent's process to a separate renderer
//! without changing identity. Resolve the current session and every
//! ancestor before addressing it. Worker sessions are scoped in the same
//! way, but have a global execution world and no DOM.
use super::{
    Browser, Page,
    actions::text,
    events::{State, Tab, Target},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

// A frame's viewport is a plane. The three rows of its projective
// transform are (a,c,e), (b,d,f), (g,h,i). Keep the homogeneous
// denominator until after composition so nested rotations, mirrors
// and perspectives can cancel before rounding the final bounds.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct FrameTransform([f64; 9]);

impl Default for FrameTransform {
    fn default() -> Self {
        Self([1., 0., 0., 1., 0., 0., 0., 0., 1.])
    }
}

impl FrameTransform {
    pub fn point(self, x: f64, y: f64) -> Result<(f64, f64)> {
        let [a, b, c, d, e, f, g, h, i] = self.0;
        let w = g * x + h * y + i;
        let point = ((a * x + c * y + e) / w, (b * x + d * y + f) / w);
        ensure!(
            w > 0. && point.0.is_finite() && point.1.is_finite(),
            "frame point is outside the projected plane"
        );
        Ok(point)
    }

    fn inside(self, parent: Self) -> Self {
        let [a, b, c, d, e, f, g, h, i] = self.0;
        let [u, v, w, z, x, y, r, s, t] = parent.0;
        Self([
            u * a + w * b + x * g,
            v * a + z * b + y * g,
            u * c + w * d + x * h,
            v * c + z * d + y * h,
            u * e + w * f + x * i,
            v * e + z * f + y * i,
            r * a + s * b + t * g,
            r * c + s * d + t * h,
            r * e + s * f + t * i,
        ])
    }

    pub fn bounds(self, rect: &mut super::ScreenshotClip) -> Result<()> {
        let right = rect.x + rect.width;
        let bottom = rect.y + rect.height;
        let (mut x0, mut y0) = self.point(rect.x, rect.y)?;
        let (mut x1, mut y1) = (x0, y0);
        for (x, y) in [(right, rect.y), (right, bottom), (rect.x, bottom)] {
            let (x, y) = self.point(x, y)?;
            x0 = x0.min(x);
            x1 = x1.max(x);
            y0 = y0.min(y);
            y1 = y1.max(y);
        }
        rect.x = x0;
        rect.y = y0;
        rect.width = x1 - x0;
        rect.height = y1 - y0;
        Ok(())
    }

    pub fn map_box(self, rect: &mut Value) -> Result<()> {
        if rect.is_object() {
            let mut bounds = serde_json::from_value(rect.take())?;
            self.bounds(&mut bounds)?;
            *rect = json!(bounds)
        }
        Ok(())
    }
}

/// A live frame in one tab. A frame ID survives ordinary navigations,
/// while objects in the previous frame document do not.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Frame {
    pub id: String,
    pub parent_id: Option<String>,
    pub url: String,
    pub name: String,
    pub loader_id: Option<String>,
}

impl Frame {
    pub fn new(id: &str, parent: Option<&str>) -> Self {
        Self {
            id: id.to_owned(),
            parent_id: parent.map(String::from),
            url: String::new(),
            name: String::new(),
            loader_id: None,
        }
    }
    fn update(&mut self, data: &Value) {
        for (key, dest) in [("url", &mut self.url), ("name", &mut self.name)] {
            if let Some(v) = data[key].as_str() {
                *dest = v.into()
            }
        }
        if let Some(v) = data["urlFragment"].as_str() {
            self.url.push_str(v)
        }
        if let Some(loader) = data["loaderId"].as_str() {
            self.loader_id = Some(loader.into())
        }
        if let Some(parent) = data["parentId"].as_str() {
            self.parent_id = Some(parent.into())
        }
    }
}

impl Target {
    // A process swap leaves a slot in the parent frame tree. Chromium
    // can retire the remote renderer on navigation without sending a
    // second frameDetached for that slot. A new document cannot contain
    // any descendant from its predecessor, even if it reuses the root.
    fn retire_children(&mut self, id: &str, removed: &mut Vec<String>) {
        if id == self.native {
            self.frames.retain(|f| {
                if f.id == id {
                    return true;
                }
                removed.push(f.id.clone());
                false
            });
        } else if self
            .frames
            .iter()
            .any(|f| f.parent_id.as_deref() == Some(id))
        {
            // Parents arrive before their children, both in attachment
            // events and when walking Page.getFrameTree.
            let mut retired = std::collections::HashSet::from([id.to_owned()]);
            self.frames.retain(|f| {
                if f.parent_id.as_ref().is_some_and(|p| retired.contains(p)) {
                    retired.insert(f.id.clone());
                    removed.push(f.id.clone());
                    false
                } else {
                    true
                }
            });
        }
    }

    pub fn frame_info(&mut self, id: &str) -> &mut Frame {
        if let Some(i) = self.frames.iter().position(|f| f.id == id) {
            return &mut self.frames[i];
        }
        self.frames.push(Frame::new(id, None));
        self.frames.last_mut().unwrap()
    }
    pub fn frame_event(&mut self, method: &str, p: &Value) -> Vec<String> {
        let mut removed = vec![];
        let id = p["frameId"].as_str().unwrap_or_default();
        match method {
            "Page.frameAttached" => {
                self.frame_info(id).parent_id = p["parentFrameId"].as_str().map(String::from)
            }
            "Page.frameNavigated" => {
                let f = &p["frame"];
                if let Some(id) = f["id"].as_str() {
                    self.retire_children(id, &mut removed);
                    self.frame_info(id).update(f);
                }
            }
            "Page.navigatedWithinDocument" => self.frame_info(id).update(p),
            "Page.frameDetached" if p["reason"] != "swap" => {
                self.retire_children(id, &mut removed);
                self.frames.retain(|f| f.id != id);
            }
            _ => {}
        }
        removed
    }
}

#[cfg(test)]
#[test]
fn frame_swap_survives_only_in_its_own_document() {
    let mut state = State::default();
    state.event(json!({"method":"Target.attachedToTarget","params":{
        "sessionId":"s","targetInfo":{"type":"page","targetId":"root"}
    }}));
    let target = &mut state.targets[0];
    for (child, parent) in [("local", "root"), ("remote", "local"), ("sibling", "root")] {
        target.frame_event(
            "Page.frameAttached",
            &json!({"frameId":child,"parentFrameId":parent}),
        );
    }
    target.frame_event(
        "Page.frameDetached",
        &json!({"frameId":"remote","reason":"swap"}),
    );
    target.frame_event(
        "Page.navigatedWithinDocument",
        &json!({"frameId":"root","url":"about:blank#same"}),
    );
    assert_eq!(target.frames.len(), 4);
    let removed = target.frame_event(
        "Page.frameNavigated",
        &json!({"frame":{"id":"local","parentId":"root"}}),
    );
    assert_eq!(removed, ["remote"]);
    assert_eq!(target.frames.len(), 3);
    assert!(!target.frames.iter().any(|f| f.id == "remote"));
    assert_eq!(
        target.frame_event("Page.frameNavigated", &json!({"frame":{"id":"root"}})),
        ["local", "sibling"]
    );
    assert_eq!(state.frames_for("s").len(), 1);
}

impl State {
    // A worker created by a nested out-of-process frame still sends its
    // events to the containing page. Never cross an attachment boundary.
    pub(super) fn page_owner(&self, session: &str) -> Option<String> {
        let mut target = self.find(session)?;
        while !target.parent.is_empty() {
            target = self.find(&target.parent)?;
        }
        Some(target.info.id.clone())
    }

    pub(super) fn under(&self, target: &Target, top: &str) -> bool {
        if target.session == top {
            return true;
        }
        let mut parent = target.parent.as_str();
        for _ in 0..self.targets.len() {
            if parent.is_empty() {
                return false;
            }
            if parent == top {
                return true;
            }
            let Some(t) = self.find(parent) else {
                return false;
            };
            parent = &t.parent;
        }
        false
    }

    // Follow a frame across renderer swaps. The parent can still
    // have a slot for a remote child, but its previous document no
    // longer owns the load milestones in that slot.
    pub(super) fn frame_load(
        &self,
        top: &str,
        frame: Option<&str>,
    ) -> Option<(Option<&str>, super::events::Load)> {
        let root = self.find(top)?;
        let Some(id) = frame.filter(|id| *id != root.native) else {
            return Some((root.loader.as_deref(), root.load));
        };
        let owner = self.targets.iter().filter(|t| self.under(t, top));
        if let Some(child) = owner
            .clone()
            .find(|t| t.info.kind == "iframe" && t.native == id)
        {
            return Some((child.loader.as_deref(), child.load));
        }
        owner
            .filter(|t| matches!(t.info.kind.as_str(), "page" | "iframe"))
            .find_map(|t| {
                let frame = t.frames.iter().find(|f| f.id == id)?;
                Some((
                    frame.loader_id.as_deref(),
                    t.load_state(id).unwrap_or(super::events::Load {
                        opened: t.load.opened,
                        ..Default::default()
                    }),
                ))
            })
    }

    pub(super) fn frames_for(&self, top: &str) -> Vec<Frame> {
        let Some(root) = self.find(top) else {
            return Vec::new();
        };
        let mut main = Frame::new(&root.native, None);
        main.url.clone_from(&root.info.url);
        main.loader_id.clone_from(&root.loader);
        let mut frames = vec![main];
        for t in self
            .targets
            .iter()
            .filter(|t| self.under(t, top) && matches!(t.info.kind.as_str(), "page" | "iframe"))
        {
            for f in &t.frames {
                if let Some(old) = frames.iter_mut().find(|v| v.id == f.id) {
                    if !f.url.is_empty() {
                        old.url.clone_from(&f.url)
                    }
                    if !f.name.is_empty() {
                        old.name.clone_from(&f.name)
                    }
                    if f.parent_id.is_some() {
                        old.parent_id.clone_from(&f.parent_id)
                    }
                    if f.loader_id.is_some() {
                        old.loader_id.clone_from(&f.loader_id)
                    }
                } else {
                    frames.push(f.clone())
                }
            }
        }
        frames
    }

    fn workers_for(&self, top: &str) -> Vec<Tab> {
        let Some(t) = self.find(top) else {
            return Vec::new();
        };
        self.targets
            .iter()
            .filter(|c| match c.info.kind.as_str() {
                "worker" => self.under(c, top),
                "service_worker" | "shared_worker" => c.info.context == t.info.context,
                _ => false,
            })
            .map(|c| c.info.clone())
            .collect()
    }
}

impl Browser {
    /// Live service workers in a single browser partition, including
    /// when no pages are open. Only a browser-wide connection owns a
    /// context's service workers. A tab extension never grants them.
    pub fn service_workers(&self, name: Option<&str>) -> Result<Vec<Tab>> {
        ensure!(
            self.extension.is_none(),
            "service workers require a browser-wide connection"
        );
        let context = self.context_id(name)?;
        Ok(self.wire.state(|s| {
            s.targets
                .iter()
                .filter(|t| {
                    t.info.kind == "service_worker"
                        && t.info.context == context
                        && self.visible_context(s, &context)
                })
                .map(|t| t.info.clone())
                .collect()
        }))
    }

    /// Evaluate in a service worker even after its registering tab
    /// closes. The native ID must still belong to the exact context.
    pub async fn evaluate_service_worker(
        &self,
        name: Option<&str>,
        id: &str,
        expression: &str,
    ) -> Result<Value> {
        self.service_worker(name, id)
            .await?
            .evaluate(expression)
            .await
    }

    pub(super) async fn service_worker(&self, name: Option<&str>, id: &str) -> Result<Page<'_>> {
        ensure!(
            self.extension.is_none(),
            "service workers require a browser-wide connection"
        );
        let context = self.context_id(name)?;
        let session = self
            .wire
            .state(|s| {
                s.targets
                    .iter()
                    .find(|t| {
                        t.info.id == id
                            && t.info.kind == "service_worker"
                            && t.info.context == context
                            && self.visible_context(s, &context)
                    })
                    .map(|t| t.session.clone())
            })
            .context("service worker closed or belongs to another context")?;
        self.worker_ready(&session).await?;
        Ok(Page {
            browser: self,
            run: None,
            engines: None,
            top: session.clone(),
            session,
            id: id.to_owned(),
            frame: Some(String::new()),
            transform: FrameTransform::default(),
        })
    }

    async fn worker_ready(&self, session: &str) -> Result<()> {
        tokio::time::timeout(
            Duration::from_secs(5),
            self.wire.wait(|s| match s.find(session) {
                None => Some(Err(anyhow::anyhow!("worker closed"))),
                Some(t) if !t.worlds.is_empty() => Some(Ok(())),
                _ => None,
            }),
        )
        .await
        .context("worker did not initialize")???;
        Ok(())
    }

    pub(super) fn realm_data(&self, tab: &str) -> Value {
        self.wire.state(|s| {
            let Some(t) = s
                .targets
                .iter()
                .find(|t| t.info.id == tab && t.info.kind == "page" && !t.storage_document && self.visible_context(s,&t.info.context))
            else {
                return Value::Null;
            };
            let sockets=s.targets.iter().filter(|c|!c.sockets.is_empty() &&
                (s.under(c,&t.session) || (c.info.kind=="service_worker" && c.info.context==t.info.context)))
                .flat_map(|c|c.sockets.iter()).collect::<Vec<_>>();
            let viewport = &t.settings.viewport;
            let size = viewport.get("width").map(|w| json!({"width":w,"height":viewport["height"]}));
            json!({"tab":tab,"frames":s.frames_for(&t.session),"workers":s.workers_for(&t.session),"sockets":sockets,"viewport":size})
        })
    }
}

impl<'a> Page<'a> {
    /// Frame metadata for the current attachment, including cross-origin
    /// subframes. Populated by lifecycle events and the initial frame tree.
    pub fn frames(&self) -> Vec<Frame> {
        self.browser.wire.state(|s| s.frames_for(&self.top))
    }

    pub fn workers(&self) -> Vec<Tab> {
        self.browser.wire.state(|s| s.workers_for(&self.top))
    }

    /// Evaluate an expression in a running worker belonging to this
    /// page or its browser context. The worker cannot access page DOM.
    pub async fn evaluate_worker(&self, id: &str, expression: &str) -> Result<Value> {
        self.worker(id).await?.evaluate(expression).await
    }

    pub(super) async fn refresh_tree(&self) -> Result<()> {
        let data = self.call("Page.getFrameTree", json!({})).await?;
        let mut todo = vec![&data["frameTree"]];
        self.browser.wire.state(|s| {
            if let Some(target) = s.targets.iter_mut().find(|t| t.session == self.session) {
                while let Some(row) = todo.pop() {
                    let frame = &row["frame"];
                    if let Some(key) = frame["id"].as_str() {
                        target.frame_info(key).update(frame);
                    }
                    if let Some(children) = row["childFrames"].as_array() {
                        todo.extend(children.iter().rev())
                    }
                }
            }
        });
        Ok(())
    }

    pub(super) async fn worker(&self, id: &str) -> Result<Self> {
        let tab = self
            .workers()
            .into_iter()
            .find(|w| w.id == id)
            .context("worker closed or not owned by this page")?;
        let session = self
            .browser
            .wire
            .state(|s| {
                s.targets
                    .iter()
                    .find(|t| t.info.id == tab.id)
                    .map(|t| t.session.clone())
            })
            .context("worker closed")?;
        self.browser.worker_ready(&session).await?;
        Ok(Self {
            session,
            id: tab.id,
            frame: Some(String::new()),
            ..self.clone()
        })
    }

    pub(super) async fn owner_backend(&self, child: &str) -> Result<Value> {
        let me = self.frame_id().await?;
        ensure!(
            self.frames()
                .iter()
                .any(|f| f.id == child && f.parent_id.as_deref() == Some(&me)),
            "not a child of this frame"
        );
        let data = self
            .call("DOM.getFrameOwner", json!({"frameId":child}))
            .await?;
        Ok(data["backendNodeId"].clone())
    }

    /// Resolve a frame ID through its complete path in this tab. Each
    /// owner maps its content viewport into its parent document.
    pub async fn frame_by_id(&self, id: &str) -> Result<Page<'a>> {
        Ok(self.frame_with_visibility(id).await?.0)
    }

    // An element can have a layout box inside a hidden frame. Observe
    // each owner in its own parent world while mapping the viewport.
    pub(super) async fn frame_with_visibility(&self, id: &str) -> Result<(Page<'a>, bool)> {
        self.frame_path(id, None, None).await
    }

    // Every owner must receive the same physical point. This also
    // checks trial actions, taps and drop targets without sending a
    // probing mouse move that could disturb an existing drag.
    pub(super) async fn frame_point(
        &self,
        id: &str,
        point: &mut Value,
        options: &Value,
    ) -> Result<()> {
        let x = super::actions::number(point, "x")?;
        let y = super::actions::number(point, "y")?;
        let align =
            (options["scroll"] != "none").then(|| options["_align"].as_str().unwrap_or("nearest"));
        let (current, hit) = self.frame_path(id, Some((x, y)), align).await?;
        ensure!(
            self.session == current.session,
            "frame changed renderer during input"
        );
        if !hit && options["force"] != true {
            *point = json!({"retry":"Target frame is hidden or obscured","realign":true});
        } else {
            point["framePoint"] = json!(current.transform.point(x, y)?);
            current.transform.map_box(&mut point["box"])?;
        }
        Ok(())
    }

    async fn frame_path(
        &self,
        id: &str,
        hit: Option<(f64, f64)>,
        align: Option<&str>,
    ) -> Result<(Page<'a>, bool)> {
        let mut visible = true;
        let frames = self.frames();
        let top = &frames.first().context("no main frame")?.id;
        let mut path = Vec::new();
        let mut next = id;
        while next != top {
            ensure!(path.len() < 128, "invalid frame hierarchy");
            let f = frames
                .iter()
                .find(|f| f.id == next)
                .context("frame detached or belongs to another page")?;
            path.push(&f.id);
            next = f.parent_id.as_deref().context("missing parent frame")?;
        }
        let root = self
            .browser
            .wire
            .state(|s| s.find(&self.top).map(|t| t.info.id.clone()))
            .context("owner page closed")?;
        let mut page = self.browser.page(Some(&root))?;
        page.run = self.run;
        page.engines = self.engines.clone();
        // Find renderer sessions from the outside in. Measure the
        // owners from the inside out because scrolling a descendant
        // can move any of its ancestors, including across processes.
        let mut owners = Vec::with_capacity(path.len());
        for key in path.into_iter().rev() {
            owners.push((page.clone(), key));
            if let Some((sid, target)) = self.browser.wire.state(|s| {
                s.targets
                    .iter()
                    .find(|t| t.info.kind == "iframe" && t.native == *key && s.under(t, &self.top))
                    .map(|t| (t.session.clone(), t.info.id.clone()))
            }) {
                page.session = sid;
                page.id = target;
            }
            page.frame = Some(key.clone());
        }
        for (parent, key) in owners.into_iter().rev() {
            let backend = parent.owner_backend(key).await?;
            let group = super::locator::Group {
                page: &parent,
                name: uuid::Uuid::new_v4().to_string(),
            };
            let owner = parent
                .call(
                    "DOM.resolveNode",
                    json!({"backendNodeId":backend,
                    "executionContextId":parent.world(false).await?,"objectGroup":group.name}),
                )
                .await?;
            let id = text(&owner["object"], "objectId")?;
            let mut args = if let Some((x, y)) = hit {
                let (x, y) = page.transform.point(x, y)?;
                json!([{"value":x},{"value":y},{"value":align}])
            } else {
                json!([])
            };
            let mut measurement = loop {
                let request = json!({
                    "objectId":id,"returnByValue":true,
                    "arguments":args,"functionDeclaration":include_str!("frame-map.js")
                });
                let result = super::value(parent.call("Runtime.callFunctionOn", request).await?)?;
                let Some(rect) = result
                    .get("reveal")
                    .filter(|r| r.is_object() && args[2]["value"].is_string())
                else {
                    break result;
                };
                // A full-size owner can span several screens. Reveal
                // this particular point once, then remeasure without
                // scrolling the whole owner back to its previous edge.
                parent
                    .call(
                        "DOM.scrollIntoViewIfNeeded",
                        json!({"objectId":id,"rect":rect}),
                    )
                    .await?;
                args[2]["value"] = Value::Null;
            };
            drop(group);
            visible &= measurement["visible"] == true;
            let transform = serde_json::from_value(measurement["map"].take())
                .context("invalid iframe transform")?;
            page.transform = page.transform.inside(transform);
        }
        Ok((page, visible))
    }
}
