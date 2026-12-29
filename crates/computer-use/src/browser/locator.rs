//! A locator stores a query, not an element. Resolve it again after each
//! rendering change. A snapshot reference is deliberately different: it
//! can only resolve to the exact backend node seen in that document.
use super::{Page, value};
use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{sync::LazyLock, time::Duration};
use tokio::time::{Instant, sleep};

const QUERY: &str = include_str!("selectors.js");

// Keep tree collection and matching out of ordinary selector calls.
// The lexical scope shares the same DOM nodes throughout one lookup,
// even inside filters, dispatched events and nested locator chains.
fn with_aria(query: &str) -> String {
    format!(
        "function(){{\n{}\n{}\nreturn ({query})(...arguments)\n}}",
        include_str!("aria.js"),
        include_str!("aria_template.js")
    )
}
static ARIA_QUERY: LazyLock<String> = LazyLock::new(|| with_aria(QUERY));
static ARIA_DISPATCH: LazyLock<String> = LazyLock::new(|| with_aria(&DISPATCH));

// Decode the event dictionary in the same renderer task as the
// selector. Locator references precede the event's own handle table.
// Only static program text enters this function declaration.
static DISPATCH: LazyLock<String> = LazyLock::new(|| {
    format!(
        "function(steps,op,event,...refs){{const init=({})(event.arg,refs.slice(event.start));return ({QUERY})(steps,op,{{type:event.type,init}},...refs)}}",
        include_str!("argument.js")
    )
});

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SelectorSource {
    pub code: String,
    pub content_script: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Locator(Vec<Value>);

impl Locator {
    /// JavaScript declaration for formatting serialized frame paths
    /// and locator steps as quoted source. Both the picker and an
    /// embedded interpreter can display the same locator to the user.
    pub const JAVASCRIPT_FORMATTER: &str = include_str!("locator_text.js");

    pub fn css(css: &str) -> Self {
        Self(vec![json!({"by":"css","value":css})])
    }
    pub fn text(text: &str, exact: bool) -> Self {
        Self(vec![
            json!({"by":"text","value":text,"options":{"exact":exact}}),
        ])
    }
    pub fn role(role: &str, name: Option<&str>) -> Self {
        let mut options = json!({});
        if let Some(name) = name {
            options["name"] = json!(name);
        }
        Self(vec![json!({"by":"role","value":role,"options":options})])
    }
    pub fn test_id(name: &str) -> Self {
        Self(vec![json!({"by":"testId","value":name})])
    }
    /// Locate an element with a Playwright JSON ARIA template. For
    /// example, `{"kind":"role","role":"button","name":"Next"}`.
    pub fn aria_template(template: Value) -> Result<Self> {
        ensure!(
            matches!(template["kind"].as_str(), Some("role" | "text"))
                && template.to_string().len() <= 64 << 10,
            "invalid ARIA locator template"
        );
        Ok(Self(vec![json!({"by":"ariaTemplate","value":template})]))
    }
    /// Resolve this entire locator independently under each matching
    /// parent. For example, nth(1) selects the second cell of each row.
    pub fn within(self, mut parent: Self) -> Self {
        parent.0.push(json!({"by":"within","value":self.0}));
        parent
    }
    pub fn nth(mut self, index: i32) -> Self {
        self.0.push(json!({"by":"nth","value":index}));
        self
    }
    pub fn containing(mut self, text: &str) -> Self {
        self.0.push(json!({"by":"filter","value":{"hasText":text}}));
        self
    }

    /// Parse a selector chain with the same quote, regex and nesting
    /// rules used on the Playwright channel. The result is pure data.
    /// Use a frame locator to cross into another document.
    pub fn parse(input: &str) -> Result<Self> {
        if let Some(mut query) = super::server::parse_locator(input)? {
            ensure!(
                query["frames"].as_array().is_some_and(Vec::is_empty),
                "enter frames with frameLocator or contentFrame"
            );
            return Ok(Self(serde_json::from_value(query["target"].take())?));
        }
        super::server::read_steps(input.trim()).map(Self)
    }

    // Parse one unqualified selector or a short CLI locator expression.
    // Explicit engines and chain separators are handled by the grammar.
    pub(super) fn short(input: &str) -> Result<Self> {
        static GET: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"^(?:page\.)?getBy(Role|Text|Label|Placeholder|TestId|Title|AltText|Ref)\(\s*['"]([^'"]*)['"]\s*(?:,\s*\{\s*(?:name:\s*['"]([^'"]*)['"]\s*,?\s*)?(?:exact:\s*(true|false))?\s*\})?\s*\)$"#).unwrap()
        });
        static REF: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^(?:e[0-9a-f]{8}_[0-9]+|(?:f[0-9]+)?e[0-9]+)$").unwrap());
        let selector = input.trim();
        ensure!(!selector.is_empty(), "empty locator");
        if let Some(cap) = GET.captures(selector) {
            let mut by = cap[1].to_owned();
            by[..1].make_ascii_lowercase();
            let mut options = json!({"exact":cap.get(4).is_some_and(|s|s.as_str()=="true")});
            if let Some(name) = cap.get(3) {
                options["name"] = json!(name.as_str());
            }
            return Ok(Self(vec![
                json!({"by":by,"value":&cap[2],"options":options}),
            ]));
        }
        if let Some(name) = selector.strip_prefix("aria-ref=") {
            ensure!(REF.is_match(name), "invalid ARIA reference");
            return Ok(Self(vec![json!({"by":"ref","value":name})]));
        }
        if REF.is_match(selector) {
            return Ok(Self(vec![json!({"by":"ref","value":selector})]));
        }
        if selector.trim_start_matches('(').starts_with("//") || selector.starts_with("..") {
            return Ok(Self(vec![json!({"by":"xpath","value":selector})]));
        }
        Ok(Self::css(selector))
    }

    // A leading AI reference can point inside a child renderer. Only
    // that leading step is allowed to choose the frame of the action.
    pub(super) fn leading_reference(&self) -> Option<&str> {
        let step = self.0.first()?;
        if step["by"] == "ref" {
            step["value"].as_str()
        } else {
            None
        }
    }

    /// Accept a short selector, a role descriptor or a structured chain.
    pub fn from_value(value: &Value) -> Result<Self> {
        if let Some(text) = value.as_str() {
            return Self::parse(text);
        }
        if let Some(role) = value["role"].as_str() {
            return Ok(Self(vec![
                json!({"by":"role","value":role,"options":value}),
            ]));
        }
        let steps = value
            .as_array()
            .context("expected a selector, snapshot reference or locator steps")?;
        ensure!(
            !steps.is_empty() && steps.len() <= 128 && steps.iter().all(|s| s["by"].is_string()),
            "invalid locator steps"
        );
        Ok(Self(steps.clone()))
    }
}

/// A locator independent of a snapshot, backend node IDs and document
/// handles. Follow each frame owner in order before resolving the target.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NormalizedLocator {
    pub frames: Vec<Locator>,
    pub target: Locator,
}

impl NormalizedLocator {
    /// Re-enter each current child document, even after a frame reload.
    pub async fn frame<'a>(&self, root: &Page<'a>) -> Result<Page<'a>> {
        let mut frame = root.clone();
        for owner in &self.frames {
            frame = frame.frame(owner).await?;
        }
        Ok(frame)
    }
}

impl Page<'_> {
    /// Resolve a single element into an independently reusable locator.
    /// The test ID setting accepts the same comma-separated attribute
    /// names as selectors.setTestIdAttribute in a script.
    pub async fn normalize(&self, locator: &Locator, attribute: &str) -> Result<NormalizedLocator> {
        Ok(self.describe_locator(locator, attribute, false).await?.0)
    }

    // Capture the selector and field classification on the same node.
    // Re-querying after input could encounter a replacement document.
    pub(super) async fn describe_locator(
        &self,
        locator: &Locator,
        attribute: &str,
        input: bool,
    ) -> Result<(NormalizedLocator, bool)> {
        let mut page = self.clone();
        if page.frame.is_none()
            && let Some(reference) = locator
                .leading_reference()
                .and_then(|name| page.aria_reference(name))
            && page.frame_id().await? != reference.frame
        {
            page = page.frame_by_id(&reference.frame).await?;
        }
        let result = page
            .resolve(
                locator,
                if input {
                    "describe-locator"
                } else {
                    "generate-locator"
                },
                &json!({"attribute":attribute}),
            )
            .await;
        let steps = if let Some(name) = locator.leading_reference() {
            result.with_context(|| format!("No element matching aria-ref={name}"))?
        } else {
            result?
        };
        ensure!(steps.get("retry").is_none(), "No element matching locator");
        let sensitive = steps["sensitive"] != false;
        let steps = if input { &steps["steps"] } else { &steps };
        Ok((
            page.portable_locator(Locator::from_value(steps)?, attribute)
                .await?,
            sensitive,
        ))
    }

    /// Resolve each frame owner in its own parent document. The native
    /// ID is only used to adopt that element in the isolated world. It
    /// never appears in the returned selector chain.
    pub(super) async fn portable_locator(
        &self,
        target: Locator,
        attribute: &str,
    ) -> Result<NormalizedLocator> {
        let mut frames = vec![];
        if let Some(id) = &self.frame {
            let tree = self.frames();
            let mut child = id;
            loop {
                let frame = tree
                    .iter()
                    .find(|f| &f.id == child)
                    .context("selected frame detached")?;
                let Some(parent) = &frame.parent_id else {
                    break;
                };
                ensure!(frames.len() < 128, "invalid frame hierarchy");
                let page = self.frame_by_id(parent).await?;
                let backend = page.owner_backend(child).await?;
                let group = Group {
                    page: &page,
                    name: uuid::Uuid::new_v4().to_string(),
                };
                let world = page.world(false).await?;
                let node = page.resolve_backend(&backend, world, &group.name).await?;
                let object = node["objectId"]
                    .as_str()
                    .context("selected frame owner detached")?;
                let steps=value(page.call("Runtime.callFunctionOn",json!({
                    "executionContextId":world,"returnByValue":true,"functionDeclaration":QUERY,
                    "arguments":[{"value":[{"by":"ref","value":0}]},{"value":"generate-locator"},
                        {"value":{"attribute":attribute}},{"objectId":object}]
                })).await?)?;
                frames.push(Locator::from_value(&steps)?);
                child = parent;
            }
            frames.reverse()
        }
        Ok(NormalizedLocator { frames, target })
    }
}

/// Object groups bound the lifetime of even a partially resolved locator.
/// Releasing the group on cancellation frees detached subtrees as well.
pub(super) struct Group<'a, 'b> {
    pub page: &'a Page<'b>,
    pub name: String,
}

impl Drop for Group<'_, '_> {
    fn drop(&mut self) {
        self.page.browser.wire.release(
            &self.page.session,
            "Runtime.releaseObjectGroup",
            json!({"objectGroup":self.name}),
        );
    }
}

impl<'b> Page<'b> {
    pub(super) async fn frame_id(&self) -> Result<String> {
        if let Some(frame) = &self.frame {
            return Ok(frame.clone());
        }
        let tree = self.call("Page.getFrameTree", json!({})).await?;
        Ok(tree["frameTree"]["frame"]["id"]
            .as_str()
            .context("page has no main frame")?
            .to_owned())
    }

    pub(super) async fn world(&self, main: bool) -> Result<i64> {
        let frame = self.frame_id().await?;
        if main {
            return self
                .attached(|t| t.worlds.get(&frame).copied())?
                .context("frame has no active document");
        }
        let world = self
            .call(
                "Page.createIsolatedWorld",
                json!({"frameId":frame,"worldName":"CyberHand"}),
            )
            .await?;
        world["executionContextId"]
            .as_i64()
            .context("could not open an isolated frame world")
    }

    /// Resolve a frame through its actual owner element. For out-of-process
    /// children the protocol target changes, while pointer input must still
    /// use the original page's coordinate space.
    pub async fn frame(&self, locator: &Locator) -> Result<Page<'b>> {
        self.frame_with_timeout(locator, &Value::Null).await
    }

    pub(super) async fn frame_with_timeout(
        &self,
        locator: &Locator,
        timeout: &Value,
    ) -> Result<Page<'b>> {
        let description = self
            .query(locator, "node", json!({"timeout":timeout}))
            .await?;
        self.frame_from_node(&description).await
    }

    pub(super) async fn frame_from_node(&self, description: &Value) -> Result<Page<'b>> {
        Ok(self.frame_owner_visibility(description).await?.0)
    }

    pub(super) async fn frame_owner_visibility(
        &self,
        description: &Value,
    ) -> Result<(Page<'b>, bool)> {
        let id = description["frameId"]
            .as_str()
            .context("locator does not belong to an iframe")?;
        if !self.frames().iter().any(|f| f.id == id) {
            self.refresh_tree().await?;
        }
        self.frame_with_visibility(id).await
    }

    pub(super) async fn resolve(
        &self,
        locator: &Locator,
        operation: &str,
        options: &Value,
    ) -> Result<Value> {
        let mut steps = locator.0.clone();
        // JS properties and handles belong to the page world. Ordinary
        // assertions use the same isolated query as locator operations.
        let channel = operation == "channel-expect";
        let dispatch = operation == "dispatch" && options.get("arg").is_some();
        let mut main = (channel && options["expression"] == "to.have.property")
            || (dispatch && options["handles"].as_array().is_some_and(|h| !h.is_empty()));
        let mut references = vec![];
        let group = Group {
            page: self,
            name: uuid::Uuid::new_v4().to_string(),
        };
        let mut args = vec![
            Value::Null,
            json!({"value":operation}),
            json!({"value":options}),
        ];
        // A composite locator can contain snapshot references or handles
        // in either arm. Bind them in the same world as the outer query.
        // Follow only nested locator fields, never arbitrary option data.
        let mut aria = false;
        let mut pending: Vec<_> = steps.iter_mut().collect();
        let mut count = 0;
        while let Some(step) = pending.pop() {
            count += 1;
            ensure!(count <= 128, "at most 128 nested locator steps");
            match step["by"].as_str() {
                Some("ariaTemplate") => aria = true,
                Some("within" | "or" | "and") => {
                    pending.extend(
                        step["value"]
                            .as_array_mut()
                            .context("expected locator steps")?,
                    );
                    continue;
                }
                Some("filter") => {
                    for (name, inner) in step["value"]
                        .as_object_mut()
                        .context("expected filter options")?
                    {
                        if matches!(name.as_str(), "has" | "hasNot") {
                            pending
                                .extend(inner.as_array_mut().context("expected filter locator")?);
                        }
                    }
                    continue;
                }
                _ => {}
            }
            if step["by"] == "custom" {
                let name = step["engine"]
                    .as_str()
                    .context("expected selector engine")?;
                let source = self
                    .engines
                    .as_ref()
                    .and_then(|engines| engines.get(name))
                    .context("unregistered selector engine")?;
                main |= !source.content_script;
                references.push(step);
            } else if step["by"] == "ref" || step["by"] == "handle" {
                references.push(step);
            }
        }
        // Append option handles after the locator references. Resolve
        // each through the same run, document and isolated world, so
        // distinct options with the same value keep their identity.
        let mut option_nodes = Vec::new();
        if operation == "select"
            && let Some(handles) = options["optionHandles"].as_array()
        {
            option_nodes.extend(handles.iter().map(|id| json!({"by":"handle","value":id})));
            args[2]["value"]["optionHandles"] = json!(option_nodes.len());
            references.extend(option_nodes.iter_mut());
        }
        // The complete composite must run atomically in a single world.
        // Only an explicit page-world factory moves it out of isolation.
        let world = self.world(main).await?;
        for step in references {
            if step["by"] == "custom" {
                let name = step["engine"].as_str().unwrap();
                let engine = self
                    .selector_engine(world, name, &self.engines.as_ref().unwrap()[name])
                    .await?;
                step["engine"] = json!(args.len() - 3);
                args.push(engine);
            } else {
                let name = step["value"]
                    .as_str()
                    .context("expected snapshot reference")?;
                let backend = if step["by"] == "ref"
                    && let Some(reference) = self.aria_reference(name)
                {
                    let id = self.aria_object(&reference, &group.name).await?;
                    if !main {
                        step["value"] = json!(args.len() - 3);
                        args.push(json!({"objectId":id}));
                        continue;
                    }
                    let info = self
                        .call("DOM.describeNode", json!({"objectId":id,"depth":0}))
                        .await?;
                    info["node"]["backendNodeId"]
                        .as_u64()
                        .context("stale ARIA node")?
                } else if step["by"] == "handle" {
                    let h = self.remote(name).await?;
                    step["by"] = json!("ref");
                    step["held"] = json!(true);
                    self.element_backend(&h)
                        .await?
                        .context("expected an element handle")?
                } else {
                    self.attached(|t| t.cache.reference(name))??
                };
                let resolved=self.call("DOM.resolveNode",json!({"backendNodeId":backend,"executionContextId":world,"objectGroup":group.name})).await.context("stale element reference")?;
                let object = resolved["object"]["objectId"]
                    .as_str()
                    .context("invalid snapshot reference")?;
                step["value"] = json!(args.len() - 3);
                args.push(json!({"objectId":object}));
            }
        }
        args[0] = json!({"value":steps});
        if dispatch {
            args[2] =
                json!({"value":{"arg":options["arg"],"type":options["type"],"start":args.len()-3}});
        }
        if channel || dispatch {
            for handle in options["handles"].as_array().into_iter().flatten() {
                ensure!(main, "expected handles require a page-world property");
                args.push(
                    self.remote(handle.as_str().context("expected handle ID")?)
                        .await?
                        .argument,
                )
            }
        }
        let declaration = if channel {
            super::server::expect::QUERY
        } else if aria && dispatch {
            ARIA_DISPATCH.as_str()
        } else if aria {
            ARIA_QUERY.as_str()
        } else if dispatch {
            DISPATCH.as_str()
        } else {
            QUERY
        };
        let remote = matches!(operation, "node" | "nodes" | "file-input" | "scroll");
        // WebKit denies focus in a cross-origin frame without a gesture
        // in that frame. Grant it to the focus operation only. Merely
        // looking up an element must not activate its document.
        let gesture = matches!(operation, "focus" | "focus-input" | "fill" | "select-text");
        let response=self.call("Runtime.callFunctionOn",json!({
            "executionContextId":world, "functionDeclaration":declaration,
            "arguments":args, "awaitPromise":true, "returnByValue":!remote, "objectGroup":group.name,
            "userGesture":gesture
        })).await?;
        if remote && response.get("exceptionDetails").is_none() {
            if operation == "nodes" {
                let id = &response["result"]["objectId"];
                let result = self
                    .call(
                        "Runtime.getProperties",
                        json!({"objectId":id,"ownProperties":true}),
                    )
                    .await?;
                let mut nodes = Vec::new();
                for pair in result["result"]
                    .as_array()
                    .context("expected element list")?
                {
                    if pair["value"]["subtype"] != "node" {
                        continue;
                    }
                    ensure!(
                        nodes.len() < 2048,
                        "narrow the locator to at most 2048 elements"
                    );
                    let mut node = self
                        .call(
                            "DOM.describeNode",
                            json!({"objectId":pair["value"]["objectId"],"depth":0}),
                        )
                        .await?;
                    nodes.push(node["node"]["backendNodeId"].take());
                }
                return Ok(Value::Array(nodes));
            }
            if operation == "scroll" {
                if response["result"]["subtype"] != "node" {
                    return Ok(json!({"retry":"Waiting for an attached, stable element"}));
                }
                // The engine accounts for all clipping ancestors and
                // display:contents. Only missing layout or a replaced
                // element calls for another sample.
                let mut params = json!({"objectId":response["result"]["objectId"]});
                if let Some(position) = options.get("position").filter(|v| v.is_object()) {
                    params["rect"] =
                        json!({"x":position["x"],"y":position["y"],"width":1,"height":1});
                }
                return match self.call("DOM.scrollIntoViewIfNeeded", params).await {
                    Ok(_) => Ok(json!(true)),
                    Err(e)
                        if e.root_cause()
                            .to_string()
                            .contains("Node does not have a layout object") =>
                    {
                        Ok(json!({"retry":"Element has no layout box"}))
                    }
                    Err(e)
                        if e.root_cause()
                            .to_string()
                            .contains("Node is detached from document") =>
                    {
                        Ok(json!({"retry":"Element detached before scrolling"}))
                    }
                    Err(e) => Err(e),
                };
            }
            if response["result"]["subtype"] != "node" {
                return Ok(json!({"retry":"No matching element"}));
            }
            let id = &response["result"]["objectId"];
            let mut node = self
                .call(
                    "DOM.describeNode",
                    json!({"objectId":id,"depth":0,"pierce":true}),
                )
                .await?;
            return Ok(node["node"].take());
        }
        let mut result = value(response)?;
        if let Some(id) = &self.frame
            && matches!(
                operation,
                "click" | "dblclick" | "check" | "uncheck" | "hover" | "tap" | "drag" | "drop"
            )
            && result.get("box").is_some()
        {
            // Frame traversal is only needed for pointer targets inside
            // an iframe. Keep its protocol state out of every locator
            // future, including nested input and observation calls.
            Box::pin(self.frame_point(id, &mut result, options)).await?;
        }
        Ok(result)
    }

    pub(super) async fn query(
        &self,
        locator: &Locator,
        operation: &str,
        mut options: Value,
    ) -> Result<Value> {
        let limit = super::actions::duration(&options);
        let deadline = (!limit.is_zero()).then(|| Instant::now() + limit);
        let mut point = None;
        let mut alignment = 0usize;
        loop {
            let result = match self.resolve(locator, operation, &options).await {
                Ok(r) => r,
                Err(e)
                    if matches!(
                        e.root_cause().to_string().as_str(),
                        "Cannot find context with specified id"
                            | "Execution context was destroyed."
                            | "frame has no active document"
                    ) =>
                {
                    json!({"retry":"Document changed during lookup"})
                }
                Err(e) => return Err(e),
            };
            let reason = if let Some(reason) = result["retry"].as_str() {
                point = None;
                if result["realign"] == true {
                    // A position can be outside the visible part of a
                    // large element. Ask the renderer for just that
                    // rectangle. For sticky headers, try other edges.
                    let scroll = options["scroll"] != "none";
                    if scroll && result["reveal"] == true && alignment == 0 {
                        self.resolve(locator, "scroll", &options).await?;
                        alignment = 1;
                        continue;
                    }
                    ensure!(options["force"] != true, "{reason}");
                    if scroll {
                        let edges = ["end", "center", "start", "nearest"];
                        options["_align"] = json!(edges[alignment % edges.len()]);
                        alignment = alignment.wrapping_add(1);
                    }
                }
                reason
            } else if result.get("box").is_some()
                && result.get("x").is_some()
                && options["force"] != true
                && point.as_ref() != Some(&result)
            {
                point = Some(result);
                "Element is moving"
            } else {
                return Ok(result);
            };
            if deadline.is_some_and(|end| Instant::now() >= end) {
                bail!("locator timed out: {reason}")
            }
            sleep(Duration::from_millis(if point.is_some() { 20 } else { 50 })).await;
            // A stability sample is part of the same attempt. Do not
            // move the pointer between samples or during a held drag.
            if point.is_none() && options["_dragging"] != true {
                self.browser.check_locators().await;
            }
        }
    }

    pub(super) async fn node(&self, locator: &Locator) -> Result<Value> {
        self.query(locator, "node", json!({})).await
    }

    /// Wait for stable layout and reveal the element in its scroll
    /// containers, leaving a fully visible element in place.
    pub async fn scroll_into_view_if_needed(&self, locator: &Locator) -> Result<()> {
        let _input = self.sequence()?;
        self.query(locator, "scroll", json!({})).await?;
        Ok(())
    }

    pub async fn count(&self, locator: &Locator) -> Result<usize> {
        Ok(self
            .query(locator, "count", json!({}))
            .await?
            .as_u64()
            .context("missing count")? as usize)
    }
    pub async fn text_content(&self, locator: &Locator) -> Result<Option<String>> {
        Ok(self
            .query(locator, "text-content", json!({}))
            .await?
            .as_str()
            .map(str::to_owned))
    }
    pub async fn is_visible(&self, locator: &Locator) -> Result<bool> {
        Ok(self.query(locator, "visible", json!({})).await? == true)
    }

    /// Evaluate a function explicitly supplied by the user in the page's
    /// own world. The element and argument are passed through protocol
    /// references, never spliced into the function source.
    pub async fn evaluate_on(
        &self,
        locator: Option<&Locator>,
        function: &str,
        arg: Value,
    ) -> Result<Value> {
        let world = self.world(true).await?;
        let group = Group {
            page: self,
            name: uuid::Uuid::new_v4().to_string(),
        };
        let mut args = vec![];
        if let Some(locator) = locator {
            let node = self.node(locator).await?;
            let resolved=self.call("DOM.resolveNode",json!({"backendNodeId":node["backendNodeId"],"executionContextId":world,"objectGroup":group.name})).await?;
            args.push(json!({"objectId":resolved["object"]["objectId"]}));
        }
        args.push(json!({"value":arg}));
        value(self.call("Runtime.callFunctionOn",json!({
            "executionContextId":world,"functionDeclaration":function,"arguments":args,
            "awaitPromise":true,"returnByValue":true,"userGesture":true,"objectGroup":group.name
        })).await?)
    }
}
