//! Preserve request identity through navigation results, redirect chains
//! and event subscriptions. The journal holds IDs and metadata only.
//! Body reads use the exact Response object delivered by the server.
use super::{DEFAULT, PlaywrightBrowser, commands::fields, state::State};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{collections::HashSet, time::Duration};
use tokio::time::{Instant, sleep_until};

// Retain live request identities independently of the bounded request
// history. Clearing the log must not complete a pending network wait.
#[derive(Default)]
pub(super) struct Activity {
    pending: HashSet<u64>,
    changed: Option<Instant>,
}

impl Activity {
    pub(super) fn finish(&mut self, id: u64) {
        if self.pending.remove(&id) {
            self.changed = Some(Instant::now());
        }
    }

    pub(super) fn navigate(&mut self, document: u64) {
        self.pending.retain(|&id| id >= document);
        self.changed = Some(Instant::now());
    }
}

#[derive(Default)]
pub(super) struct Transfer {
    pub loader: Option<String>,
    tab: String,
    request: String,
    response: Option<String>,
    next: Option<u64>,
    finished: bool,
    cleared: bool,
    failure: Option<String>,
    end: Option<f64>,
}

impl State {
    // Store connection-local identities at receipt, never peer GUIDs
    // that the server could reuse before a listener drains the journal.
    pub(super) fn notice(&self, method: &str, p: &Value) -> Value {
        let mut row = if method == "console" {
            let mut row = fields(p, "type text location timestamp");
            row["level"] = p["type"].clone();
            if let Some(args) = p["args"]
                .as_array()
                .filter(|args| !args.is_empty() && args.len() <= 128)
            {
                let ids = args
                    .iter()
                    .filter_map(|reference| {
                        let key = reference["guid"].as_str()?;
                        self.object(key, "JSHandle")
                            .or_else(|_| self.object(key, "ElementHandle"))
                            .ok()
                            .map(|o| json!(o.id))
                    })
                    .collect();
                row["_arguments"] = Value::Array(ids);
            }
            row
        } else {
            let e = p
                .pointer("/error/error")
                .or_else(|| p.get("error"))
                .unwrap_or(p);
            json!({"text":e.get("stack").or_else(||e.get("message")).cloned().unwrap_or_default(),"location":p["location"]})
        };
        for field in ["url", "lineNumber", "columnNumber"] {
            if let Some(value) = p["location"].get(field) {
                row[field] = value.clone()
            }
        }
        row
    }

    // Publish only when an actual interpreter requested console arguments.
    // A peer cannot lend a handle from another page to a console listener.
    pub(super) fn console_handles(&mut self, row: &mut Value, tab: &str, run: Option<uuid::Uuid>) {
        let Some(Value::Array(ids)) = row.as_object_mut().and_then(|obj| obj.remove("_arguments"))
        else {
            return;
        };
        let Some(owner) = run else { return };
        if self.console_args.len() + ids.len() > 4096 {
            return;
        }
        let worker = row["workerId"].as_str();
        let args = ids
            .iter()
            .filter_map(|id| {
                let id = id.as_str()?;
                let guid = self
                    .guid(id, "JSHandle")
                    .or_else(|_| self.guid(id, "ElementHandle"))
                    .ok()?;
                let parent = self.objects.get(&self.objects[guid].parent)?;
                let frame = match parent.kind.as_str() {
                    "Page" if parent.id == tab && worker.is_none() => None,
                    "Frame"
                        if worker.is_none()
                            && self
                                .object(&parent.parent, "Page")
                                .is_ok_and(|page| page.id == tab) =>
                    {
                        Some(parent.id.clone())
                    }
                    "Worker"
                        if worker == Some(parent.id.as_str())
                            && (parent.id == tab
                                || self
                                    .object(&parent.parent, "Page")
                                    .is_ok_and(|page| page.id == tab)) =>
                    {
                        None
                    }
                    _ => return None,
                };
                let alias = uuid::Uuid::new_v4().to_string();
                let mut handle = Self::descriptor(&self.objects[guid], &alias);
                self.console_args.insert(alias, (owner, id.to_owned()));
                if let Some(frame) = frame {
                    handle["frameId"] = json!(frame)
                }
                Some(handle)
            })
            .collect();
        row["handles"] = Value::Array(args);
    }
}

pub(super) fn headers(v: &Value) -> Value {
    let mut fields = json!({});
    for row in v.as_array().into_iter().flatten() {
        if let (Some(key), Some(value)) = (row["name"].as_str(), row["value"].as_str()) {
            if let Some(Value::String(existing)) = fields.get_mut(key) {
                existing.push('\n');
                existing.push_str(value);
            } else {
                fields[key] = json!(value)
            }
        }
    }
    fields
}

impl State {
    fn record(&mut self, page: &str, request: &str, response: Option<&str>) -> Result<u64> {
        let req = self.object(request, "Request")?;
        let tab = self
            .object(page, "Page")
            .or_else(|_| self.object(page, "Worker"))?;
        let index = req.order;
        let previous = self
            .target(&req.init, "redirectedFrom", "Request")
            .ok()
            .map(|r| r.order);
        let tab = tab.id.clone();
        if let Some(prev) = previous.and_then(|idx| self.transfers.get_mut(&idx)) {
            prev.next = Some(index)
        }
        let item = self.transfers.entry(index).or_insert_with(|| Transfer {
            tab: tab.clone(),
            request: request.into(),
            ..Default::default()
        });
        ensure!(tab == item.tab, "request belongs to another tab");
        if let Some(response) = response {
            item.response = Some(response.to_owned())
        }
        while self.transfers.len() > 512 {
            self.transfers.pop_first();
        }
        Ok(index)
    }

    pub(super) fn navigation(&mut self, page: &str, result: &Value) -> Result<Value> {
        let Some(response) = result["response"]["guid"].as_str() else {
            return Ok(Value::Null);
        };
        let request = self.object(response, "Response")?.init["request"]["guid"]
            .as_str()
            .context("missing response request")?
            .to_owned();
        let index = self.record(page, &request, Some(response))?;
        self.metadata(index)
    }

    pub(super) fn metadata(&self, index: u64) -> Result<Value> {
        let item = self.transfers.get(&index).context("request was evicted")?;
        let req = &self.object(&item.request, "Request")?.init;
        let mut row = json!({"index":index,"url":req["url"],"method":req["method"],"requestHeaders":headers(&req["headers"]),
            "resourceType":if req["isNavigationRequest"]==true{json!("Document")}else{req["resourceType"].clone()},
            "finished":item.finished,"duration":item.end,"failure":item.failure,"redirectedTo":item.next,"loaderId":item.loader});
        if let Ok(prev) = self.target(req, "redirectedFrom", "Request") {
            row["redirectedFrom"] = json!(prev.order)
        }
        if let Ok(worker) = self.target(req, "serviceWorker", "Worker") {
            row["workerId"] = json!(worker.id)
        }
        if let Ok(frame) = self.target(req, "frame", "Frame") {
            row["frameId"] = json!(frame.id)
        }
        if let Some(encoded) = req["postData"].as_str() {
            row["hasPostData"] = json!(true);
            row["requestBodyBase64"] = json!(encoded);
            if let Ok(text) = String::from_utf8(STANDARD.decode(encoded)?) {
                row["requestBody"] = json!(text)
            }
        }
        if let Some(id) = &item.response
            && let Ok(res) = self.object(id, "Response")
        {
            for k in ["status", "statusText", "timing", "fromServiceWorker"] {
                row[k] = res.init[k].clone()
            }
            row["time"] =
                json!(res.init["timing"]["startTime"].as_f64().unwrap_or_default() / 1000.);
            row["responseHeaders"] = headers(&res.init["headers"]);
            row["mime"] = json!(crate::browser::network::mime(&row["responseHeaders"]));
        }
        Ok(row)
    }
    pub(super) fn traffic(&mut self, method: &str, p: &Value) -> Result<()> {
        let response = p["response"]["guid"].as_str();
        let request = p["request"]["guid"].as_str().or_else(|| {
            self.target(p, "response", "Response").ok()?.init["request"]["guid"].as_str()
        });
        let Some(request) = request else {
            return Ok(());
        };
        let source = self.objects.get(request).and_then(|req| {
            if let Some(worker) = req.init["serviceWorker"]["guid"].as_str() {
                let worker = self.object(worker, "Worker").ok()?;
                if worker.parent != req.parent {
                    return None;
                }
                return req.init["serviceWorker"]["guid"].as_str();
            }
            p["page"]["guid"].as_str().or_else(|| {
                let frame = self.target(&req.init, "frame", "Frame").ok()?;
                Some(frame.parent.as_str())
            })
        });
        let Some(page) = source else { return Ok(()) };
        let Ok(tab) = self.tab(page).or_else(|_| self.worker(page)) else {
            return Ok(());
        };
        let (page, request) = (page.to_owned(), request.to_owned());
        if let Some(req) = self.objects.get(&request)
            && let Some(frame) = req.init["frame"]["guid"]
                .as_str()
                .and_then(|guid| self.objects.get(guid))
            && frame.parent == page
            && frame.kind == "Frame"
        {
            let skip = matches!(
                req.init["resourceType"].as_str(),
                Some("eventsource" | "websocket")
            ) || req.init["url"]
                .as_str()
                .is_some_and(|url| url.ends_with("/favicon.ico") || url.starts_with("data:"));
            if method == "request" && !skip {
                self.activity
                    .entry(frame.id.clone())
                    .or_default()
                    .pending
                    .insert(req.order);
            } else if matches!(method, "requestFinished" | "requestFailed")
                && let Some(activity) = self.activity.get_mut(&frame.id)
            {
                activity.finish(req.order);
            }
        }
        let index = self.record(&page, &request, response)?;
        let Some(item) = self.transfers.get_mut(&index) else {
            return Ok(());
        };
        if matches!(method, "requestFinished" | "requestFailed") {
            item.finished = true;
            item.failure = p["failureText"].as_str().map(String::from);
            item.end = p["responseEndTiming"].as_f64();
        }
        let data = self.metadata(index)?;
        self.journal.push(&tab, &method.to_ascii_lowercase(), data);
        Ok(())
    }
}

impl PlaywrightBrowser {
    // A peer's networkidle load state describes the initial document.
    // A fresh wait uses the subscribed request events for the selected
    // frame and descendants, including requests begun before this call.
    pub(super) async fn wait_quiet(&self, frame: &str, quiet: Duration) -> Result<()> {
        let start = Instant::now();
        loop {
            let deadline = self
                .rpc
                .wait(|s| {
                    let f = s.object(frame, "Frame")?;
                    let mut ids = HashSet::from([f.id.clone()]);
                    for child in s.frames(&f.parent) {
                        if child
                            .parent_id
                            .as_ref()
                            .is_some_and(|parent| ids.contains(parent))
                        {
                            ids.insert(child.id);
                        }
                    }
                    let mut last = start;
                    for a in ids.iter().filter_map(|id| s.activity.get(id)) {
                        if !a.pending.is_empty() {
                            return Ok(None);
                        }
                        if let Some(changed) = a.changed {
                            last = last.max(changed)
                        }
                    }
                    Ok(Some(last + quiet))
                })
                .await?;
            if deadline <= Instant::now() {
                return Ok(());
            }
            tokio::select! {
                _=sleep_until(deadline)=>{},
                closed=self.rpc.wait(|s| {s.object(frame,"Frame")?; Ok(None::<()>)})=>return closed
            }
        }
    }

    pub(super) async fn subscribe(&self, guid: &str) -> Result<()> {
        // Dialog subscriptions are installed only while a script can
        // answer them. Ordinary calls retain browser auto-dismissal.
        futures_util::future::try_join_all(
            [
                "console",
                "request",
                "response",
                "requestFailed",
                "requestFinished",
            ]
            .into_iter()
            .map(|event| {
                self.rpc.call(
                    guid,
                    "updateSubscription",
                    json!({"event":event,"enabled":true}),
                    DEFAULT,
                )
            }),
        )
        .await?;
        Ok(())
    }

    pub(super) async fn network(
        &self,
        tab: &str,
        action: &str,
        p: &Value,
        limit: Duration,
    ) -> Result<Value> {
        if action == "requests" {
            let filter = p["filter"]
                .as_str()
                .map(|re| regex::RegexBuilder::new(re).size_limit(1 << 20).build())
                .transpose()?;
            return self.rpc.state(|s| {
                let page = s.guid(tab, "Page")?;
                let first = if p["all"] == true {
                    0
                } else {
                    s.objects[page].navigation
                };
                let mut items = s
                    .transfers
                    .iter()
                    .rev()
                    .filter(|(id, v)| {
                        v.tab == tab
                            && !v.cleared
                            && **id >= first
                            && **id > p["since"].as_u64().unwrap_or(0)
                            && (p["static"] == true
                                || v.failure.is_some()
                                || v.response
                                    .as_ref()
                                    .and_then(|g| s.objects.get(g))
                                    .and_then(|r| r.init["status"].as_u64())
                                    .is_some_and(|n| n >= 400)
                                || !matches!(
                                    s.objects
                                        .get(&v.request)
                                        .and_then(|r| r.init["resourceType"].as_str()),
                                    Some(
                                        "image"
                                            | "font"
                                            | "script"
                                            | "stylesheet"
                                            | "media"
                                            | "manifest"
                                    )
                                ))
                            && filter.as_ref().is_none_or(|re| {
                                s.objects
                                    .get(&v.request)
                                    .and_then(|r| r.init["url"].as_str())
                                    .is_some_and(|url| re.is_match(url))
                            })
                    })
                    .take(p["limit"].as_u64().unwrap_or(512).min(512) as usize)
                    .map(|(id, _)| s.metadata(*id))
                    .collect::<Result<Vec<_>>>()?;
                items.reverse();
                if p["clear"] == true {
                    for item in s.transfers.values_mut().filter(|v| v.tab == tab) {
                        item.cleared = true;
                    }
                }
                Ok(Value::Array(items))
            });
        }
        let index = if p["document"] == true {
            let Some(id) = self.rpc.state(|s| -> Result<_> {
                let (_, frame) = s.destination(tab, p)?;
                let frame = s.frame(&frame)?;
                let loader = p["loaderId"].as_str().or(frame.loader_id.as_deref());
                Ok(s.transfers
                    .iter()
                    .rev()
                    .find(|(_, item)| {
                        item.tab == tab
                            && !item.cleared
                            && item.loader.is_some()
                            && item.loader.as_deref() == loader
                    })
                    .map(|(id, _)| *id))
            })?
            else {
                return Ok(Value::Null);
            };
            id
        } else {
            p["index"].as_u64().context("missing request index")?
        };
        let part = p["part"].as_str().unwrap_or(action);
        let until = if part == "response-headers" {
            "response"
        } else {
            p["until"].as_str().unwrap_or_default()
        };
        let wait = self.rpc.wait(|s| {
            let item = s.transfers.get(&index).context("expired request")?;
            ensure!(!item.cleared, "request was cleared");
            ensure!(item.tab == tab, "request belongs to another tab");
            if !item.finished
                && (until == "finished" || (until == "response" && item.response.is_none()))
            {
                return Ok(None);
            }
            Ok(Some((
                s.metadata(index)?,
                item.request.clone(),
                item.response.clone(),
            )))
        });
        let (mut row, request, response) = if limit.is_zero() {
            wait.await?
        } else {
            tokio::time::timeout(limit, wait)
                .await
                .context("waiting for request timed out")??
        };
        // The caller supplies only a local transfer index. Choose the
        // exact peer object and method here, after checking the tab and
        // lifetime, even for a later read on a retained script object.
        if action == "request-metadata" {
            let Some(detail) = p["detail"].as_str() else {
                return Ok(row);
            };
            let guid = match detail {
                "rawRequestHeaders" => &request,
                "rawResponseHeaders" | "securityDetails" | "serverAddr" | "httpVersion"
                | "sizes" => response
                    .as_ref()
                    .context("missing response for this request")?,
                _ => anyhow::bail!("unsupported request metadata"),
            };
            return self.rpc.call(guid, detail, json!({}), limit).await;
        }
        // A single-request inspection and a one-shot HAR both use the
        // completed hop's actual headers. A still-paused route can only
        // provide its provisional fields. Never wait for it during export.
        if matches!(part, "request" | "har-metadata") && row["finished"] == true {
            let raw = self
                .rpc
                .call(&request, "rawRequestHeaders", json!({}), limit)
                .await?;
            row["requestHeaders"] = headers(&raw["headers"]);
            if let Some(guid) = response.as_deref() {
                let raw = self
                    .rpc
                    .call(guid, "rawResponseHeaders", json!({}), limit)
                    .await?;
                row["responseHeaders"] = headers(&raw["headers"]);
                if part == "har-metadata" {
                    // Issue independent diagnostics together for this
                    // response, bounding in-flight work to one HAR entry.
                    let read = |method| self.rpc.call(guid, method, json!({}), limit);
                    let (mut sizes, mut version, mut address, mut tls) = Box::pin(async {
                        tokio::try_join!(
                            read("sizes"),
                            read("httpVersion"),
                            read("serverAddr"),
                            read("securityDetails")
                        )
                    })
                    .await?;
                    row["sizes"] = sizes["sizes"].take();
                    row["protocol"] = version["value"].take();
                    if let Some(addr) = address.get_mut("value").filter(|v| v.is_object()) {
                        row["address"] = addr["ipAddress"].take();
                        row["port"] = addr["port"].take();
                    }
                    row["securityDetails"] =
                        tls.get_mut("value").map(Value::take).unwrap_or_default();
                }
            }
        }
        if part == "har-metadata" {
            return Ok(row);
        }
        if matches!(part, "request-headers" | "response-headers") {
            let (guid, method) = if part == "request-headers" {
                (&request, "rawRequestHeaders")
            } else {
                (
                    response.as_ref().context("missing response")?,
                    "rawResponseHeaders",
                )
            };
            return Ok(headers(
                &self.rpc.call(guid, method, json!({}), limit).await?["headers"],
            ));
        }
        if part == "request-body" {
            return Ok(if row["requestBody"].is_string() {
                row["requestBody"].take()
            } else if row["requestBodyBase64"].is_string() {
                json!({"base64":row["requestBodyBase64"]})
            } else {
                Value::Null
            });
        }
        ensure!(
            matches!(part, "request" | "response-body" | "response-base64"),
            "unknown request part"
        );
        if part == "request"
            && (row["finished"] != true || response.is_none() || !row["redirectedTo"].is_null())
        {
            return Ok(row);
        }
        ensure!(
            row["redirectedTo"].is_null(),
            "a redirect has no readable response body"
        );
        let body = async {
            let mut result = self
                .rpc
                .call(
                    &response.context("missing response")?,
                    "body",
                    json!({}),
                    limit,
                )
                .await?;
            let encoded = result["binary"].take();
            let bytes = encoded.as_str().context("missing response body")?;
            ensure!(
                bytes.len() <= 64 << 20,
                "large response. Use a browser download"
            );
            if part == "response-base64" {
                return Ok(encoded);
            }
            let mime = row["mime"].as_str().unwrap_or_default();
            if part == "request"
                && (mime.starts_with("text/")
                    || mime.ends_with("json")
                    || mime.ends_with("xml")
                    || mime.ends_with("javascript"))
                && let Ok(body) = String::from_utf8(STANDARD.decode(bytes)?)
            {
                return Ok(json!(body));
            }
            Ok::<_, anyhow::Error>(json!({"base64":encoded,"mime":mime}))
        }
        .await;
        if part != "request" {
            return body;
        }
        match body {
            Ok(value) => row["responseBody"] = value,
            Err(error) => row["bodyError"] = json!(error.to_string()),
        }
        Ok(row)
    }
}
