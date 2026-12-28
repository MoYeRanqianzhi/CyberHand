//! Rebuild one frozen document. A trace contains data from arbitrary
//! origins. Only passive markup and recorded resources enter this copy.
//! References are relative to earlier snapshots of the *same* frame.
use super::super::viewer::{Asset, HTML, Site, Window};
use super::{Model, Source, content, field, matches_action, phases};
use crate::browser::command;
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use cyberhand_computer_use::browser::Browser;
use hyper::body::Bytes;
use reqwest::Url;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

#[derive(clap::Args)]
pub(super) struct Args {
    action_id: String,
    #[arg(long, value_parser=["before","action","after"])]
    phase: Option<String>,
    /// Serve only this passive copy on a private loopback URL.
    #[arg(long, conflicts_with = "command")]
    serve: bool,
    #[command(flatten)]
    window: Window,
    /// Run one browser query against a fresh offline copy.
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    command: Vec<String>,
}

const POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; form-action 'none'; base-uri 'none'";
const LIMIT: usize = 32 << 20;

struct Page(Bytes);
impl Site for Page {
    fn get(&self, path: &str) -> Result<Option<Asset>> {
        Ok(path.is_empty().then(|| Asset::new(HTML, self.0.clone())))
    }
    fn policy(&self) -> &'static str {
        POLICY
    }
}

pub(super) fn recorded(
    source: &mut Source,
    model: &Model,
    action: &Value,
    phase: Option<&str>,
) -> Result<Option<Value>> {
    let Some(row) = phases(&model.aria, action, phase).first().copied() else {
        return Ok(None);
    };
    let bytes = content(source, row)?;
    let tree = if field(row, "file").ends_with(".json") {
        serde_json::from_slice(&bytes)?
    } else {
        Value::String(String::from_utf8(bytes)?)
    };
    Ok(Some(json!({"phase":row["phase"],"result":tree})))
}

impl Args {
    pub async fn execute(mut self, model: &Model, source: &mut Source) -> Result<Value> {
        let action = model.action(&self.action_id)?;
        let phase = self.phase.as_deref();
        let frame = phases(&model.frames, action, phase).first().copied();
        if self.command.is_empty()
            && !self.serve
            && self.window.executable.is_none()
            && let Some(data) = recorded(
                source,
                model,
                action,
                frame.and_then(|f| f["phase"].as_str()).or(phase),
            )?
        {
            return Ok(data);
        }
        let frame = frame.context("no DOM snapshot for the requested action and phase")?;
        let html = render(model, source, frame)?;
        if self.serve {
            self.window.no_open = true;
            return self.window.serve(&Page(html.into())).await;
        }
        let mut query = if self.command.is_empty() {
            json!({"action":"snapshot"})
        } else {
            ensure!(self.command[0] != "call", "use an explicit snapshot query");
            command::parse(&self.command)?
        };
        let name = field(&query, "action").to_owned();
        ensure!(
            matches!(
                name.as_str(),
                "snapshot"
                    | "find"
                    | "eval"
                    | "screenshot"
                    | "aria-snapshot"
                    | "aria-snapshot-json"
                    | "pdf"
                    | "title"
                    | "content"
                    | "frames"
                    | "generate-locator"
                    | "normalize-locator"
                    | "count"
                    | "all"
                    | "texts"
                    | "visible"
                    | "hidden"
                    | "attached"
                    | "detached"
                    | "enabled"
                    | "disabled"
                    | "editable"
                    | "checked"
                    | "focused"
                    | "text-content"
                    | "inner-text"
                    | "inner-html"
                    | "outer-html"
                    | "attribute"
                    | "css"
                    | "input-value"
                    | "accessible-name"
                    | "role"
                    | "read"
                    | "bounding-box"
            ),
            "expected a read-only browser query on the frozen snapshot"
        );
        let path = query["filename"].as_str().map(std::path::PathBuf::from);
        let base64 = query["base64"] == true;
        if name == "screenshot" && query["hires"] != true && query.get("scale").is_none() {
            query["scale"] = json!("css")
        }
        let mut browser = Box::pin(Browser::launch(self.window.launch(false)?)).await?;
        let result = async {
            // CSP also applies in served copies. Offline emulation further
            // confines an explicitly supplied expression to the replica.
            Box::pin(browser.execute(json!({"action":"network-state-set","state":"offline"})))
                .await?;
            let viewport = &frame["viewport"];
            if let (Some(width), Some(height)) =
                (viewport["width"].as_u64(), viewport["height"].as_u64())
            {
                ensure!(
                    (1..=16384).contains(&width)
                        && (1..=16384).contains(&height)
                        && width * height <= 40_000_000,
                    "invalid snapshot viewport"
                );
                Box::pin(browser.execute(json!({"action":"resize","width":width,"height":height})))
                    .await?;
            }
            if html.contains("<iframe ") {
                // Chromium can drop the connection when a sandboxed
                // srcdoc is written directly into startup about:blank.
                // Give the replica its own opaque document first. Keep
                // both CSP and the per-frame sandbox intact and avoid
                // exposing the full snapshot in the browser URL.
                browser
                    .page(None)?
                    .goto("data:text/html;charset=utf-8,")
                    .await?;
            }
            let mut request = json!({"action":"set-content"});
            request["html"] = Value::String(html);
            Box::pin(browser.execute(request)).await?;
            Box::pin(browser.execute(query)).await
        }
        .await;
        let _ = Box::pin(browser.close()).await;
        let mut out = result?;
        command::deliver(&mut out, path.as_deref(), &name, base64)?;
        out["phase"] = frame["phase"].clone();
        Ok(out)
    }
}

// The flat index includes literal text and elements in postorder. A
// reference occupies no slot, even if it represents a whole subtree.
fn index<'a>(root: &'a Value, remaining: &mut usize) -> Result<Vec<&'a Value>> {
    let mut nodes = Vec::new();
    let mut todo = vec![(root, false)];
    while let Some((node, visited)) = todo.pop() {
        if visited || node.is_string() {
            *remaining = remaining
                .checked_sub(1)
                .context("snapshot index too large")?;
            nodes.push(node);
        } else if node[0].is_string() {
            todo.push((node, true));
            let children = children(node);
            ensure!(children.len() + todo.len() <= 500_000, "snapshot too wide");
            todo.extend(children.iter().rev().map(|v| (v, false)));
        }
    }
    Ok(nodes)
}
fn children(node: &Value) -> &[Value] {
    let Some(items) = node.as_array() else {
        return &[];
    };
    items
        .get(if node[1].is_object() { 2 } else { 1 }..)
        .unwrap_or_default()
}

struct History<'a> {
    rows: Vec<&'a Value>,
    current: usize,
    indexes: HashMap<usize, Vec<&'a Value>>,
}
impl<'a> History<'a> {
    fn resolve(
        &mut self,
        at: usize,
        node: &'a Value,
        remaining: &mut usize,
    ) -> Result<(usize, &'a Value)> {
        if !node[0].is_array() {
            return Ok((at, node));
        }
        let parts = node[0].as_array().unwrap();
        ensure!(
            parts.len() == 2 && node.as_array().unwrap().len() == 1,
            "invalid snapshot reference"
        );
        let back = parts[0]
            .as_u64()
            .filter(|n| *n > 0)
            .context("invalid frame offset")?;
        let row = at
            .checked_sub(usize::try_from(back)?)
            .context("missing prior frame")?;
        let pos = usize::try_from(parts[1].as_u64().context("invalid snapshot slot")?)?;
        if let std::collections::hash_map::Entry::Vacant(slot) = self.indexes.entry(row) {
            slot.insert(index(&self.rows[row]["html"], remaining)?);
        }
        Ok((
            row,
            *self.indexes[&row]
                .get(pos)
                .context("missing snapshot node")?,
        ))
    }
}

pub(super) fn render(model: &Model, source: &mut Source, frame: &Value) -> Result<String> {
    let mut frames: HashMap<&str, History<'_>> = HashMap::new();
    for row in model.frames.iter().filter(|r| {
        matches_action(r, frame) && r["phase"] == frame["phase"] && r["pageId"] == frame["pageId"]
    }) {
        frames.insert(
            field(row, "frameId"),
            History {
                rows: Vec::new(),
                current: usize::MAX,
                indexes: HashMap::new(),
            },
        );
    }
    for row in model
        .frames
        .iter()
        .filter(|r| r["scope"] == frame["scope"] && r["pageId"] == frame["pageId"])
    {
        if let Some(history) = frames.get_mut(field(row, "frameId"))
            && history.current == usize::MAX
        {
            if matches_action(row, frame) && row["phase"] == frame["phase"] {
                history.current = history.rows.len()
            }
            history.rows.push(row);
        }
    }
    let time = frame["timestamp"].as_f64().unwrap_or(f64::MAX);
    let mut responses = HashMap::new();
    for row in &model.requests {
        if row["scope"] == frame["scope"]
            && row["request"]["method"] == "GET"
            && row["_monotonicTime"].as_f64().unwrap_or_default() <= time
            && row["response"]["status"]
                .as_u64()
                .is_some_and(|s| (200..=299).contains(&s))
        {
            responses.insert(field(&row["request"], "url"), &row["response"]["content"]);
        }
    }
    let mut builder = Builder {
        source,
        frames,
        responses,
        visited: HashSet::new(),
        remaining: 250_000,
        slots: 1_000_000,
        resources: 512,
        bytes: LIMIT,
    };
    builder.document(field(frame, "frameId"), 0)
}

struct Builder<'a, 'b> {
    source: &'b mut Source,
    frames: HashMap<&'a str, History<'a>>,
    responses: HashMap<&'a str, &'a Value>,
    visited: HashSet<String>,
    remaining: usize,
    slots: usize,
    resources: usize,
    bytes: usize,
}
enum Task<'a> {
    Node(usize, &'a Value, usize),
    End(String),
}

fn safe_name(s: &str) -> bool {
    s.len() <= 128
        && s.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}
fn escape(out: &mut String, text: &str) -> Result<()> {
    ensure!(
        text.len() <= LIMIT.saturating_sub(out.len()),
        "snapshot output too large"
    );
    for c in text.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
        ensure!(out.len() <= LIMIT, "snapshot output too large");
    }
    Ok(())
}
fn attribute(out: &mut String, key: &str, value: &str) -> Result<()> {
    out.push(' ');
    out.push_str(key);
    out.push_str("=\"");
    escape(out, value)?;
    out.push('"');
    Ok(())
}

impl<'a> Builder<'a, '_> {
    fn resource(&mut self, body: &Value) -> Option<Vec<u8>> {
        self.resources = self.resources.checked_sub(1)?;
        let limit = self.bytes.min(8 << 20);
        if limit == 0 {
            return None;
        }
        let data = if let Some(name) = super::model::resource(body) {
            self.source.resource_limited(name, limit as u64).ok()?
        } else {
            if field(body, "text").len().max(field(body, "base64").len()) > limit {
                return None;
            }
            content(self.source, body).ok()?
        };
        self.bytes = self.bytes.checked_sub(data.len())?;
        Some(data)
    }
    fn data_url(&mut self, base: Option<&Url>, uri: &str) -> Option<String> {
        let uri = uri.trim();
        let body = if uri.starts_with("data:") {
            None
        } else {
            let mut url = base?.join(uri).ok()?;
            url.set_fragment(None);
            Some(*self.responses.get(url.as_str())?)
        };
        let mime = match body {
            Some(value) => field(value, "mimeType").split(';').next()?.trim(),
            None => uri.strip_prefix("data:")?.split_once(";base64,")?.0,
        };
        if !matches!(
            mime,
            "image/png"
                | "image/jpeg"
                | "image/gif"
                | "image/webp"
                | "image/avif"
                | "image/bmp"
                | "image/svg+xml"
                | "image/x-icon"
                | "font/woff2"
                | "font/woff"
                | "font/ttf"
                | "font/otf"
        ) {
            return None;
        }
        if let Some(body) = body {
            let data = self.resource(body)?;
            Some(format!("data:{mime};base64,{}", STANDARD.encode(data)))
        } else {
            self.bytes = self.bytes.checked_sub(uri.len())?;
            Some(uri.to_string())
        }
    }

    // Only a stylesheet's ordinary url() references need rewriting.
    // The page policy blocks imports and any remaining external URL.
    fn css(&mut self, css: &str, base: Option<&Url>) -> Result<String> {
        use std::sync::LazyLock;
        static URL: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(r#"(?i)url\(\s*['"]?([^'"()\s]+)['"]?\s*\)"#).unwrap()
        });
        ensure!(css.len() <= LIMIT, "style exceeds snapshot limit");
        let mut out = String::new();
        let mut start = 0;
        for c in URL.captures_iter(css).take(4096) {
            if c[1].starts_with('#') {
                continue;
            }
            let m = c.get(0).unwrap();
            out.push_str(&css[start..m.start()]);
            out.push_str("url(\"");
            if let Some(url) = self.data_url(base, &c[1]) {
                out.push_str(&url)
            }
            out.push_str("\")");
            start = m.end();
            ensure!(out.len() <= LIMIT, "style exceeds snapshot limit");
        }
        out.push_str(&css[start..]);
        // A literal end tag would terminate an HTML raw-text element,
        // even inside a CSS string. Escape every '<' in this context.
        ensure!(
            out.len() + out.matches('<').count() * 3 <= LIMIT,
            "style exceeds snapshot limit"
        );
        Ok(out.replace('<', r"\3c "))
    }

    fn stylesheet(&mut self, id: &str, url: &Url) -> Option<String> {
        let history = &self.frames[id];
        let find = |i: usize| {
            history.rows.get(i)?["resourceOverrides"]
                .as_array()?
                .iter()
                .find(|v| v["url"] == url.as_str())
        };
        let mut item = find(history.current);
        if let Some(back) = item.and_then(|v| v["ref"].as_u64()) {
            item = find(history.current.checked_sub(usize::try_from(back).ok()?)?);
        }
        let body = if let Some(value) = item {
            value
        } else {
            let body = *self.responses.get(url.as_str())?;
            if field(body, "mimeType").split(';').next() != Some("text/css") {
                return None;
            }
            body
        };
        String::from_utf8(self.resource(body)?).ok()
    }

    fn document(&mut self, id: &str, depth: usize) -> Result<String> {
        ensure!(
            depth <= 8 && self.visited.len() < 128 && self.visited.insert(id.to_owned()),
            "invalid nested frame"
        );
        let history = &self.frames[id];
        let at = history.current;
        let row = history.rows[at];
        let mut base = Url::parse(field(row, "frameUrl")).ok();
        let mut stack = vec![Task::Node(at, &row["html"], 0)];
        let mut out = format!(
            r#"<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="{POLICY}"><meta name="referrer" content="no-referrer">"#
        );
        while let Some(task) = stack.pop() {
            ensure!(out.len() <= LIMIT, "snapshot output too large");
            let (at, node, level) = match task {
                Task::End(tag) => {
                    out.push_str("</");
                    out.push_str(&tag);
                    out.push('>');
                    continue;
                }
                Task::Node(i, v, d) => (i, v, d),
            };
            self.remaining = self
                .remaining
                .checked_sub(1)
                .context("too many expanded nodes")?;
            ensure!(level <= 256, "snapshot too deep");
            let hist = self.frames.get_mut(id).unwrap();
            let (at, node) = hist.resolve(at, node, &mut self.slots)?;
            if let Some(text) = node.as_str() {
                escape(&mut out, text)?;
                continue;
            }
            let Some(raw) = node[0].as_str().filter(|s| safe_name(s)) else {
                continue;
            };
            let mut tag = raw.to_ascii_lowercase();
            let attrs = if node[1].is_object() {
                &node[1]
            } else {
                &Value::Null
            };
            let children = children(node);
            match tag.as_str() {
                "script" | "noscript" | "meta" | "object" | "embed" | "applet" | "portal"
                | "fencedframe" | "noembed" | "noframes" | "xmp" | "plaintext" | "xml" | "math"
                | "foreignobject" | "animate" | "animatetransform" | "animatemotion" | "set"
                | "discard" | "handler" | "source" | "track" | "bgsound" => continue,
                "base" => {
                    if let Some(url) = base
                        .as_ref()
                        .and_then(|b| b.join(field(attrs, "href")).ok())
                    {
                        base = Some(url)
                    }
                    continue;
                }
                "link" => {
                    if field(attrs, "rel").eq_ignore_ascii_case("stylesheet")
                        && let Some(url) = base
                            .as_ref()
                            .and_then(|b| b.join(field(attrs, "href")).ok())
                        && let Some(css) = self.stylesheet(id, &url)
                    {
                        out.push_str("<style>");
                        out.push_str(&self.css(&css, Some(&url))?);
                        out.push_str("</style>");
                    }
                    continue;
                }
                "frame" => tag = "iframe".into(),
                "template" if attrs["__playwright_style_sheet_"].is_string() => {
                    tag = "style".into()
                }
                _ => (),
            }
            out.push('<');
            out.push_str(&tag);
            if tag == "template" && attrs.get("__playwright_shadow_root_").is_some() {
                attribute(&mut out, "shadowrootmode", "open")?
            }
            if tag == "style" {
                if let Some(media) = attrs["media"].as_str() {
                    attribute(&mut out, "media", media)?
                }
                out.push('>');
                if let Some(css) = attrs["__playwright_style_sheet_"].as_str() {
                    out.push_str(&self.css(css, base.as_ref())?);
                } else {
                    for child in children {
                        self.remaining = self
                            .remaining
                            .checked_sub(1)
                            .context("too many style nodes")?;
                        let (_, text) =
                            self.frames
                                .get_mut(id)
                                .unwrap()
                                .resolve(at, child, &mut self.slots)?;
                        out.push_str(&self.css(text.as_str().unwrap_or_default(), base.as_ref())?);
                        ensure!(out.len() <= LIMIT, "snapshot output too large");
                    }
                }
                out.push_str("</style>");
                continue;
            }
            // Only inert attribute names pass through. Navigation, event
            // handlers, active SVG and embedded markup have no authority.
            for (key, value) in attrs.as_object().into_iter().flatten() {
                let Some(value) = value.as_str().filter(|_| safe_name(key)) else {
                    continue;
                };
                let key = key.to_ascii_lowercase();
                if key.starts_with("on")
                    || key.starts_with("shadowroot")
                    || key.starts_with("xmlns")
                    || matches!(
                        key.as_str(),
                        "src"
                            | "srcdoc"
                            | "srcset"
                            | "poster"
                            | "action"
                            | "formaction"
                            | "target"
                            | "formtarget"
                            | "data"
                            | "code"
                            | "codebase"
                            | "nonce"
                            | "integrity"
                            | "ping"
                            | "manifest"
                            | "background"
                            | "sandbox"
                            | "allow"
                            | "autofocus"
                            | "autoplay"
                            | "is"
                            | "http-equiv"
                            | "attributionsrc"
                            | "usemap"
                            | "lowsrc"
                            | "dynsrc"
                            | "archive"
                            | "profile"
                            | "itemid"
                            | "csp"
                            | "download"
                    )
                {
                    continue;
                }
                match key.as_str() {
                    "href" if matches!(tag.as_str(), "a" | "area") => {
                        attribute(&mut out, "href", "#")?
                    }
                    "href" if !value.starts_with('#') => continue,
                    "style" => attribute(&mut out, "style", &self.css(value, base.as_ref())?)?,
                    "value" if tag == "textarea" || attrs.get("__playwright_value_").is_some() => {
                        continue;
                    }
                    "checked" if attrs.get("__playwright_checked_").is_some() => continue,
                    "selected" if attrs.get("__playwright_selected_").is_some() => continue,
                    _ => attribute(&mut out, &key, value)?,
                }
            }
            for (marker, key) in [
                ("__playwright_checked_", "checked"),
                ("__playwright_selected_", "selected"),
            ] {
                if attrs[marker] == "true" || attrs[marker] == true {
                    attribute(&mut out, key, "")?
                }
            }
            if attrs.get("__playwright_target__").is_some() {
                attribute(&mut out, "data-ch-trace-target", "")?
            }
            if attrs.get("__playwright_dialog_open_").is_some() {
                attribute(&mut out, "open", "")?
            }
            if tag != "textarea"
                && let Some(value) = attrs["__playwright_value_"].as_str()
            {
                attribute(&mut out, "value", value)?
            }
            if matches!(tag.as_str(), "img" | "input" | "image") {
                let url = attrs["__playwright_current_src__"]
                    .as_str()
                    .unwrap_or_else(|| field(attrs, "src"));
                if let Some(uri) = self.data_url(base.as_ref(), url) {
                    attribute(&mut out, if tag == "image" { "href" } else { "src" }, &uri)?
                }
            }
            if tag == "iframe" {
                attribute(&mut out, "sandbox", "")?;
                let src = field(attrs, "src");
                let child = src
                    .strip_prefix("/snapshot/")
                    .map(str::to_owned)
                    .or_else(|| {
                        let url = base.as_ref()?.join(src).ok()?;
                        let mut matches = self.frames.iter().filter(|(name, history)| {
                            **name != id
                                && history.rows[history.current]["frameUrl"] == url.as_str()
                        });
                        let (name, _) = matches.next()?;
                        matches.next().is_none().then(|| name.to_string())
                    });
                if let Some(key) = child
                    && self.frames.contains_key(key.as_str())
                    && !self.visited.contains(&key)
                {
                    let html = self.document(&key, depth + 1)?;
                    attribute(&mut out, "srcdoc", &html)?;
                }
                out.push_str("></iframe>");
                continue;
            }
            out.push('>');
            if matches!(
                tag.as_str(),
                "area" | "br" | "col" | "hr" | "img" | "input" | "param" | "wbr"
            ) {
                continue;
            }
            if tag == "textarea"
                && let Some(value) = attrs["__playwright_value_"]
                    .as_str()
                    .or_else(|| attrs["value"].as_str())
            {
                escape(&mut out, value)?;
                out.push_str("</textarea>");
                continue;
            }
            ensure!(stack.len() + children.len() <= 500_000, "snapshot too wide");
            stack.push(Task::End(tag));
            stack.extend(children.iter().rev().map(|c| Task::Node(at, c, level + 1)));
        }
        ensure!(out.len() <= LIMIT, "snapshot output too large");
        Ok(out)
    }
}
