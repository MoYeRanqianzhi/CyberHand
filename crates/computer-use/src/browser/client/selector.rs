//! Serialize structured locators into the channel's selector grammar.
//! Text, attribute values and nested paths each have different quoting
//! boundaries. A quoted ">>" must never introduce a new selector step.
use super::state::State;
use crate::browser::{Locator, actions::text, callbacks::run_id};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};
use tokio::sync::OnceCell;
use uuid::Uuid;

// A context can be used by many short-lived runs. Register two names
// for its entire lifetime, one in each world. Keep the install capability
// separate from both the public spelling and the wire name of the engine.
struct World {
    name: String,
    install: String,
    registered: OnceCell<()>,
    isolated: bool,
}

impl World {
    fn new(isolated: bool) -> Self {
        Self {
            name: format!("ch{}", Uuid::new_v4().simple()),
            install: Uuid::new_v4().simple().to_string(),
            registered: OnceCell::new(),
            isolated,
        }
    }
    fn registration(&self) -> Value {
        let script = include_str!("selector.js");
        let factory = format!("({script}\n)({})", json!(self.install));
        json!({"name":self.name,"source":factory,"contentScript":self.isolated})
    }
    fn control(&self, run: Uuid, entries: &Value) -> Value {
        let body = json!([self.install, run.to_string(), entries]);
        json!({"selector":format!("{}={body}",self.name)})
    }
}

pub(super) struct Engines {
    worlds: [Arc<World>; 2],
    installed: HashMap<(Uuid, String, bool), HashSet<String>>,
}
impl Default for Engines {
    fn default() -> Self {
        Self {
            worlds: [Arc::new(World::new(false)), Arc::new(World::new(true))],
            installed: Default::default(),
        }
    }
}

impl Engines {
    // Engine registrations contribute to the peer's compatibility
    // check. Keep their two random identities for this connection's
    // reusable slot, without inheriting any per-run frame installations.
    pub fn fresh(&self) -> Self {
        Self {
            worlds: self.worlds.clone(),
            installed: Default::default(),
        }
    }

    pub fn initial(&self) -> Value {
        Value::Array(
            self.worlds
                .iter()
                .map(|world| {
                    let _ = world.registered.set(());
                    world.registration()
                })
                .collect(),
        )
    }

    pub fn release(&mut self, run: Option<Uuid>, out: &mut Vec<(String, &'static str, Value)>) {
        self.installed.retain(|(owner, frame, isolated), _| {
            if run.is_some_and(|r| r != *owner) {
                return true;
            }
            out.push((
                frame.clone(),
                "queryCount",
                self.worlds[*isolated as usize].control(*owner, &Value::Null),
            ));
            false
        })
    }
    pub fn navigation(&mut self, frame: &str) {
        self.installed.retain(|(_, parent, _), _| parent != frame);
    }
}

impl State {
    fn selector_context(&self, page: &str, frame: &str) -> Result<String> {
        ensure!(
            self.object(frame, "Frame")?.parent == page,
            "foreign selector frame"
        );
        Ok(self.object(page, "Page")?.parent.clone())
    }
}

// Only traverse fields that can actually contain locators. Values of
// arbitrary evaluation arguments must never be interpreted as a factory.
fn custom_steps(path: &mut Value) -> Result<Vec<&mut Value>> {
    let mut result = vec![];
    let mut todo = vec![path];
    let mut count = 0;
    while let Some(node) = todo.pop() {
        count += 1;
        ensure!(count <= 512, "too many nested selector steps");
        if let Value::Array(path) = node {
            todo.extend(path);
            continue;
        }
        match node["by"].as_str() {
            Some("custom") => result.push(node),
            Some("within" | "and" | "or") => todo.push(&mut node["value"]),
            Some("filter") => {
                for (key, value) in node["value"]
                    .as_object_mut()
                    .context("expected filter options")?
                {
                    if matches!(key.as_str(), "has" | "hasNot") {
                        todo.push(value)
                    }
                }
            }
            _ => {}
        }
    }
    Ok(result)
}

// A Playwright recorder is shared by every page in one context. Keep
// the requesting run and page here, because the peer sees a single
// connection even when several interpreters are using it.
pub(super) struct Pick {
    page: String,
    run: Option<Uuid>,
    id: Uuid,
}

struct Picking<'a> {
    rpc: &'a super::Rpc,
    context: String,
    id: Uuid,
}

impl Drop for Picking<'_> {
    fn drop(&mut self) {
        self.rpc.state(|s| {
            if s.pickers
                .get(&self.context)
                .is_some_and(|pick| pick.id == self.id)
            {
                s.pickers.remove(&self.context);
            }
        });
    }
}

impl super::PlaywrightBrowser {
    pub(super) async fn pick(
        &self,
        page: &str,
        p: &Value,
        limit: Duration,
        cancel: bool,
    ) -> Result<Value> {
        let run = p.get("_script").map(|_| run_id(p)).transpose()?;
        let id = Uuid::new_v4();
        let context = self.rpc.state(|s| -> Result<_> {
            let context = s.object(page, "Page")?.parent.clone();
            let active = s.pickers.get(&context);
            if cancel {
                return Ok(active
                    .filter(|pick| pick.run == run && pick.page == page)
                    .map(|_| context));
            }
            ensure!(
                active.is_none_or(|pick| pick.run == run),
                "another run is selecting an element"
            );
            s.pickers.insert(
                context.clone(),
                Pick {
                    run,
                    page: page.to_owned(),
                    id,
                },
            );
            Ok(Some(context))
        })?;
        let Some(context) = context else {
            return Ok(Value::Null);
        };
        if cancel {
            self.rpc
                .call(page, "cancelPickLocator", json!({}), limit)
                .await?;
            return Ok(Value::Null);
        }
        // Reserve ownership before the first await. Cancelling a pending
        // RPC sends its own abort, even if the interpreter never resumes.
        let guard = Picking {
            rpc: &self.rpc,
            context,
            id,
        };
        let result = self.rpc.call(page, "pickLocator", json!({}), limit).await?;
        drop(guard);
        self.portable(page, text(&result, "selector")?, p, limit)
            .await
    }

    // The peer caches a test ID setting per document. Changing it on
    // the context would leak across runs and miss already-loaded frames.
    // Keep the wire's generated frame boundaries, then re-evaluate the
    // normalizer with the requesting run's attributes in each document.
    pub(super) async fn portable(
        &self,
        page: &str,
        selector: &str,
        p: &Value,
        limit: Duration,
    ) -> Result<Value> {
        let mut locator = crate::browser::server::read_portable(selector)?;
        let attr = p["attribute"].as_str().unwrap_or("data-testid");
        let classify = p["_classifyInput"] == true;
        if attr == "data-testid" && !classify {
            return Ok(locator);
        }
        let main = self.rpc.state(|s| s.main(page).map(String::from))?;
        let mut prefix = String::new();
        let operation = if classify {
            "describe-locator"
        } else {
            "generate-locator"
        };
        let expression = format!(
            "(el,attribute)=>({})(null,'{operation}',{{attribute}},[el])",
            include_str!("../selectors.js")
        );
        let mut sensitive = true;
        let mut frames = locator["frames"].take();
        for steps in frames
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .chain([&mut locator["target"]])
        {
            prefix.push_str(&encode_steps(steps)?);
            let args = json!({"selector":prefix,"strict":true,"expression":expression,"isFunction":true,
                "arg":{"value":{"s":attr},"handles":[]}});
            let result = self.rpc.call(&main, "evalOnSelector", args, limit).await?;
            let mut data = super::plain(&super::serialized::decode(&result["value"], 0)?)?;
            if classify {
                // The last step is the target itself. Never treat an
                // absent classification as permission to echo input.
                sensitive = data["sensitive"] != false;
                data = data
                    .get_mut("steps")
                    .context("expected locator description")?
                    .take();
            }
            // A compromised page can alter main-world builtins. Accept
            // only the normalizer's finite set of portable step kinds,
            // with no document references or custom selector factories.
            let values = data
                .as_array()
                .context("expected generated locator steps")?;
            ensure!(
                !values.is_empty()
                    && values.iter().all(|s| matches!(
                        s["by"].as_str(),
                        Some(
                            "css"
                                | "text"
                                | "role"
                                | "label"
                                | "placeholder"
                                | "title"
                                | "altText"
                                | "testId"
                                | "nth"
                        )
                    )),
                "invalid generated locator"
            );
            let encoded = encode_steps(&data)?;
            ensure!(encoded.len() <= 64 << 10, "generated locator too large");
            *steps = data;
            prefix.push_str(" >> internal:control=enter-frame >> ");
        }
        locator["frames"] = frames;
        if classify {
            locator["sensitive"] = json!(sensitive);
        }
        Ok(locator)
    }

    async fn install_path(
        &self,
        page: &str,
        frame: &str,
        path: &mut Value,
        sources: &Value,
        run: Uuid,
        limit: Duration,
    ) -> Result<bool> {
        let steps = custom_steps(path)?;
        if steps.is_empty() {
            return Ok(false);
        }
        let mut isolated = true;
        let mut definitions = HashMap::new();
        for step in &steps {
            let name = text(step, "engine")?;
            let item = sources.get(name).context("unregistered selector engine")?;
            ensure!(
                !name.is_empty()
                    && name.len() <= 256
                    && name
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')),
                "invalid selector engine name"
            );
            let code = text(item, "code")?.trim().trim_end_matches(';');
            ensure!(
                !code.is_empty() && code.len() <= (1 << 20),
                "invalid selector factory"
            );
            isolated &= item["contentScript"] == true;
            definitions.insert(name.to_string(), code);
        }
        let key = (run, frame.to_owned(), isolated);
        let (ctx, world) = self.rpc.state(|s| -> Result<_> {
            let ctx = s.selector_context(page, frame)?;
            let group = s.engines.entry(ctx.clone()).or_default();
            let entries = group.installed.entry(key.clone()).or_default();
            definitions.retain(|name, _| !entries.contains(name));
            Ok((ctx, group.worlds[isolated as usize].clone()))
        })?;
        // A pre-existing shared context was not created by this client.
        world
            .registered
            .get_or_try_init(|| async {
                self.rpc
                    .call(
                        &ctx,
                        "registerSelectorEngine",
                        json!({"selectorEngine":world.registration()}),
                        limit,
                    )
                    .await?;
                Ok::<_, anyhow::Error>(())
            })
            .await?;
        if !definitions.is_empty() {
            let entries = json!(definitions.iter().collect::<Vec<_>>());
            ensure!(
                entries.to_string().len() <= (4 << 20),
                "selector factories too large"
            );
            // Never propagate a peer's echo of the private setup message
            // (which can contain script source) as a selector diagnostic.
            let params = world.control(run, &entries);
            let result = self
                .rpc
                .call(frame, "queryCount", params, limit)
                .await
                .map_err(|_| {
                    anyhow::anyhow!("could not initialize selector factory in the target world")
                })?;
            ensure!(result["value"] == 1, "selector document unavailable");
            self.rpc.state(|s| -> Result<()> {
                let active = s
                    .engines
                    .get_mut(&ctx)
                    .and_then(|g| g.installed.get_mut(&key))
                    .context("selector document changed")?;
                active.extend(definitions.into_keys());
                Ok(())
            })?;
        }
        for step in steps {
            let name = text(step, "engine")?;
            let body = json!(["query", format!("{run}/{name}"), text(step, "value")?]);
            step["engine"] = json!(world.name);
            step["value"] = body;
        }
        Ok(isolated)
    }

    // Resolve each owner in its own document. The frame being entered
    // need not be same-origin, or use the same world as its owner.
    async fn install_target(
        &self,
        page: &str,
        frame: &str,
        p: &mut Value,
        sources: &Value,
        run: Uuid,
        limit: Duration,
    ) -> Result<String> {
        let mut current = frame.to_owned();
        // dragAndDrop has one receiving frame and two selectors. Keep
        // both paths relative to that receiver even though each custom
        // factory is installed in its own final document.
        let keep_path = p["action"] == "drag";
        let obj = p.as_object_mut().context("expected locator")?;
        let mut frames = obj
            .remove("frames")
            .and_then(|v| {
                if let Value::Array(a) = v {
                    Some(a)
                } else {
                    None
                }
            })
            .unwrap_or_default();
        if let Some(frame) = obj.remove("frame") {
            frames.insert(0, frame)
        }
        ensure!(frames.len() <= 64, "too many nested frames");
        for target in &mut frames {
            self.install_path(page, &current, target, sources, run, limit)
                .await?;
            let params = json!({"target":target,"_script":run.to_string()});
            let child =
                Box::pin(self.operation(page, &current, "content-frame", &params, limit)).await?;
            let id = child
                .as_str()
                .context("selector did not resolve to a frame")?;
            current = self.rpc.state(|s| -> Result<String> {
                let child = s.guid(id, "Frame")?;
                s.selector_context(page, child)?;
                Ok(child.to_owned())
            })?;
            if !keep_path {
                p["frameId"] = child;
            }
        }
        if keep_path {
            p["frames"] = Value::Array(frames);
        }
        for name in ["target", "to"] {
            if let Some(path) = p.get_mut(name) {
                let isolated = self
                    .install_path(page, &current, path, sources, run, limit)
                    .await?;
                if name == "target" && isolated {
                    p["_isolatedSelector"] = json!(true)
                }
            }
        }
        Ok(if keep_path { frame.to_owned() } else { current })
    }
    pub(super) async fn prepare_selectors(
        &self,
        page: &str,
        frame: &str,
        p: &mut Value,
        limit: Duration,
    ) -> Result<String> {
        let run = run_id(p)?;
        let sources = p
            .as_object_mut()
            .context("expected command")?
            .remove("_selectorEngines")
            .context("missing selector engines")?;
        ensure!(sources.is_object(), "expected selector engines");
        for mask in p
            .get_mut("mask")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            let id = self
                .rpc
                .state(|s| s.destination(&s.object(page, "Page")?.id, mask))?
                .1;
            self.install_target(page, &id, mask, &sources, run, limit)
                .await?;
        }
        if p["action"] == "drag" && p.get("toFrames").is_some() {
            let to = p
                .as_object_mut()
                .unwrap()
                .remove("to")
                .context("missing drag destination")?;
            let mut dest = json!({"action":"drag","target":to,"frames":p["toFrames"].take()});
            if let Some(owner) = p.get("frame") {
                dest["frame"] = owner.clone();
            }
            self.install_target(page, frame, &mut dest, &sources, run, limit)
                .await?;
            self.install_target(page, frame, p, &sources, run, limit)
                .await?;
            p["to"] = dest["target"].take();
            p["toFrames"] = dest["frames"].take();
            return Ok(frame.to_owned());
        }
        self.install_target(page, frame, p, &sources, run, limit)
            .await
    }
}

fn encode_steps(steps: &Value) -> Result<String> {
    path(steps, 0, &|_| bail!("nonportable element reference"))
}

// The wire represents a reusable locator as one selector, including
// all frame boundaries. Never export a document-local reference.
pub(in crate::browser) fn portable_selector(locator: &Value) -> Result<String> {
    let mut items = locator["frames"]
        .as_array()
        .context("expected frame steps")?
        .iter()
        .map(encode_steps)
        .collect::<Result<Vec<_>>>()?;
    items.push(encode_steps(&locator["target"])?);
    let selector = items.join(" >> internal:control=enter-frame >> ");
    ensure!(selector.len() <= 64 << 10, "generated selector too large");
    Ok(selector)
}

fn matcher(value: &Value, exact: bool) -> Result<String> {
    if let Some(regex) = value["regex"].as_str() {
        let flags = value["flags"].as_str().unwrap_or_default();
        ensure!(
            flags.bytes().all(|b| b"dgimsuvy".contains(&b)),
            "invalid selector regexp flags"
        );
        return Ok(format!("/{regex}/{flags}"));
    }
    ensure!(value.is_string(), "expected selector text");
    Ok(format!("{value}{}", if exact { "s" } else { "i" }))
}

// Role strings have their own unescaping rules. Quote only the quote
// and backslash so whitespace stays whitespace on the receiving end.
fn role_filter(key: &str, value: &Value, opts: &Value) -> Result<String> {
    if value.is_object() {
        return Ok(format!("[{key}={}]", matcher(value, false)?));
    }
    let mode = &opts["match"][key];
    let (op, sensitive) = if mode.is_null() {
        ("=", opts["exact"] == true)
    } else {
        let op = mode["op"].as_str().context("missing role comparison")?;
        ensure!(
            matches!(op, "=" | "*=" | "^=" | "$=" | "~=" | "|="),
            "invalid role comparison"
        );
        (
            op,
            mode["caseSensitive"]
                .as_bool()
                .context("missing role match mode")?,
        )
    };
    let text = value
        .as_str()
        .context("expected role selector text")?
        .replace('\\', r"\\")
        .replace('"', r#"\""#);
    let suffix = if sensitive { "s" } else { "i" };
    Ok(format!(r#"[{key}{op}"{text}"{suffix}]"#))
}

pub(super) fn path(
    steps: &Value,
    depth: usize,
    resolve: &impl Fn(&str) -> Result<String>,
) -> Result<String> {
    ensure!(depth <= 16, "nested locator too deep");
    let steps = if steps.is_array() {
        std::borrow::Cow::Borrowed(steps)
    } else {
        std::borrow::Cow::Owned(json!(Locator::from_value(steps)?))
    };
    let steps = steps.as_array().context("expected locator steps")?;
    ensure!(steps.len() <= 128, "too many locator steps");
    let mut parts = Vec::new();
    for step in steps {
        let by = text(step, "by")?;
        let value = &step["value"];
        let opts = &step["options"];
        let exact = opts["exact"] == true;
        let part = match by {
            "css" if opts["light"] == true => format!("css:light={}", text(step, "value")?),
            "css" | "xpath" => format!("{by}={}", text(step, "value")?),
            "ref" => format!("aria-ref={}", resolve(text(step, "value")?)?),
            "ariaTemplate" => {
                ensure!(value.is_object(), "expected ARIA template object");
                format!("aria-template={value}")
            }
            "custom" => {
                ensure!(
                    value[0] == "query"
                        && value[1].is_string()
                        && value[2].is_string()
                        && value.as_array().is_some_and(|a| a.len() == 3),
                    "unregistered selector engine"
                );
                format!("{}={value}", text(step, "engine")?)
            }
            "nth" => format!("nth={}", value.as_i64().context("expected locator index")?),
            "text" if opts["immediate"] == true || opts["light"] == true => {
                let engine = if opts["light"] == true {
                    "text:light"
                } else {
                    "text"
                };
                let arg = if value.is_object() {
                    matcher(value, false)?
                } else if exact {
                    let body = text(step, "value")?
                        .replace('\\', "\\\\")
                        .replace('"', "\\\"");
                    format!("\"{body}\"")
                } else {
                    text(step, "value")?.to_owned()
                };
                format!("{engine}={arg}")
            }
            "testId" if opts["light"] == true => {
                let attr = text(opts, "attribute")?;
                ensure!(
                    matches!(attr, "id" | "data-test" | "data-test-id" | "data-testid"),
                    "invalid light selector"
                );
                format!("{attr}:light={}", text(step, "value")?)
            }
            "label" | "text" => format!("internal:{by}={}", matcher(value, exact)?),
            "title" | "altText" | "placeholder" | "testId" => {
                let key = match by {
                    "testId" => opts["attribute"].as_str().unwrap_or("data-testid"),
                    "altText" => "alt",
                    other => other,
                };
                ensure!(
                    !key.is_empty()
                        && !key.contains(['[', ']', '"', '\'', '=', ' ', '\\', '>', '<']),
                    "invalid selector attribute"
                );
                let key = if key.contains(',') {
                    json!(key).to_string()
                } else {
                    key.to_owned()
                };
                let kind = if by == "testId" { "testid" } else { "attr" };
                format!(
                    "internal:{kind}=[{key}={}]",
                    matcher(value, by == "testId" || exact)?
                )
            }
            "role" => {
                let role = text(step, "value")?;
                ensure!(
                    role.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
                    "invalid role"
                );
                let engine = if opts["match"].is_object() {
                    "role"
                } else {
                    "internal:role"
                };
                let mut result = format!("{engine}={role}");
                for key in [
                    "name",
                    "description",
                    "level",
                    "checked",
                    "disabled",
                    "selected",
                    "expanded",
                    "includeHidden",
                    "pressed",
                ] {
                    if let Some(v) = opts.get(key) {
                        let field = if key == "includeHidden" {
                            "include-hidden"
                        } else {
                            key
                        };
                        let raw = match key {
                            "name" | "description" => {
                                result.push_str(&role_filter(key, v, opts)?);
                                continue;
                            }
                            "level" => v.as_number().context("invalid heading level")?.to_string(),
                            "checked" | "pressed" if v == "mixed" => "mixed".into(),
                            _ => v.as_bool().context("invalid role option")?.to_string(),
                        };
                        result.push_str(&format!("[{field}={raw}]"));
                    }
                }
                // These two CyberHand filters have no native role
                // attribute on the Playwright channel. Intersect the
                // same candidates with a CSS predicate instead of
                // silently broadening the match on remote browsers.
                for key in ["busy", "current"] {
                    if let Some(option) = opts.get(key) {
                        let attr = format!("[aria-{key}=true i]");
                        let selector =
                            if option.as_bool().context("expected a boolean role filter")? {
                                format!("css={attr}")
                            } else {
                                format!("css=:not({attr})")
                            };
                        result.push_str(&format!(" >> internal:and={}", json!(selector)));
                    }
                }
                result
            }
            "and" | "or" | "within" => {
                let op = if by == "within" { "chain" } else { by };
                format!("internal:{op}={}", json!(path(value, depth + 1, resolve)?))
            }
            "filter" => {
                for (key, op) in [
                    ("has", "has"),
                    ("hasNot", "has-not"),
                    ("hasText", "has-text"),
                    ("hasNotText", "has-not-text"),
                ] {
                    if let Some(v) = value.get(key) {
                        let arg = if key.ends_with("Text") {
                            matcher(v, false)?
                        } else {
                            json!(path(v, depth + 1, resolve)?).to_string()
                        };
                        parts.push(format!("internal:{op}={arg}"));
                    }
                }
                if let Some(v) = value["visible"].as_bool() {
                    parts.push(format!("visible={v}"))
                }
                continue;
            }
            _ => bail!("unsupported Playwright locator step {by}"),
        };
        parts.push(part);
    }
    let result = parts.join(" >> ");
    ensure!(
        !result.is_empty() && result.len() <= 64 << 10,
        "empty or excessive Playwright selector"
    );
    Ok(result)
}
