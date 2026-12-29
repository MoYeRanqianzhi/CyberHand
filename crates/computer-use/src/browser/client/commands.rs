//! Translate CyberHand actions to the Playwright channel. Neither a
//! channel method nor a remote GUID is taken from a script argument.
//! A context without a page remains usable for cookies and permission
//! setup, and opening a page does not implicitly reset that context.
use super::{PlaywrightBrowser, selector, state::State};
use crate::browser::{
    actions::{duration, text},
    observe::Query,
    route,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::timeout;

pub(super) fn fields(p: &Value, keys: &str) -> Value {
    let mut out = json!({});
    for k in keys.split_ascii_whitespace() {
        if let Some(v) = p.get(k) {
            out[k] = v.clone()
        }
    }
    out
}

pub(super) fn credentials(v: &Value) -> Value {
    if v.is_array() {
        v.clone()
    } else if v.is_null() {
        json!([])
    } else {
        json!([v])
    }
}

pub(super) fn context_options(p: &Value) -> Result<Value> {
    let mut out = fields(
        p,
        "screen ignoreHTTPSErrors javaScriptEnabled bypassCSP userAgent locale timezoneId geolocation permissions offline deviceScaleFactor isMobile hasTouch baseURL proxy storageState strictSelectors locateOnlyVisible serviceWorkers testIdAttributeName",
    );
    if let Some(viewport) = p.get("viewport") {
        if viewport.is_null() {
            out["noDefaultViewport"] = json!(true)
        } else {
            out["viewport"] = viewport.clone()
        }
    }
    for k in ["colorScheme", "reducedMotion", "forcedColors", "contrast"] {
        if let Some(v) = p.get(k) {
            out[k] = if v.is_null() {
                json!("no-override")
            } else {
                v.clone()
            }
        }
    }
    if let Some(headers) = p.get("extraHTTPHeaders") {
        out["extraHTTPHeaders"] = json!(route::headers(headers)?)
    }
    if let Some(creds) = p.get("httpCredentials") {
        out["httpCredentials"] = credentials(creds)
    }
    if let Some(accept) = p["acceptDownloads"].as_bool() {
        out["acceptDownloads"] = json!(if accept { "accept" } else { "deny" })
    }
    if let Some(video) = p.get("recordVideo").filter(|v| !v.is_null()) {
        out["recordVideo"] = fields(video, "size fps showActions");
    }
    if let Some(state) = out.get("storageState") {
        ensure!(state.is_object(), "expected storage data")
    }
    Ok(out)
}

pub(super) fn context_command(action: &str, p: &Value) -> Result<Option<(&'static str, Value)>> {
    let empty = json!({});
    let op = match action {
        "expose-console-api" => ("exposeConsoleApi", empty),
        "cookie-list" => (
            "cookies",
            json!({"urls":p.get("urls").cloned().unwrap_or(json!([]))}),
        ),
        "cookie-add" => ("addCookies", json!({"cookies":p["cookies"]})),
        "cookie-clear" => {
            let mut filter = json!({});
            for k in ["name", "domain", "path"] {
                if let Some(expr) = p[k]["regex"].as_str() {
                    filter[format!("{k}RegexSource")] = json!(expr);
                    filter[format!("{k}RegexFlags")] =
                        json!(p[k]["flags"].as_str().unwrap_or_default())
                } else if let Some(value) = p.get(k) {
                    filter[k] = value.clone()
                }
            }
            ("clearCookies", filter)
        }
        "state-save" => ("storageState", fields(p, "indexedDB opfs credentials")),
        "state-load" => ("setStorageState", json!({"storageState":p["state"]})),
        "set-geolocation" => (
            "setGeolocation",
            json!({"geolocation":fields(p,"longitude latitude accuracy")}),
        ),
        "clear-geolocation" => ("setGeolocation", empty),
        "set-user-agent" => ("setUserAgent", fields(p, "userAgent")),
        "set-headers" if p["contextWide"] == true => (
            "setExtraHTTPHeaders",
            json!({"headers":route::headers(&p["headers"])?}),
        ),
        "set-http-credentials" => (
            "setHTTPCredentials",
            json!({"httpCredentials":credentials(&p["credentials"])}),
        ),
        "network-state-set" => ("setOffline", json!({"offline":p["state"]=="offline"})),
        "grant-permissions" => ("grantPermissions", fields(p, "permissions origin")),
        "clear-permissions" => ("clearPermissions", empty),
        "credentials-install" => ("credentialsInstall", empty),
        "credentials-create" => {
            let mut args = fields(
                &p["options"],
                "id userHandle privateKey publicKey signCount",
            );
            args["rpId"] = p["rpId"].clone();
            ("credentialsCreate", args)
        }
        "credentials-get" => ("credentialsGet", fields(p, "rpId id")),
        "credentials-delete" => ("credentialsDelete", fields(p, "id")),
        "clock-install"
        | "clock-set-fixed-time"
        | "clock-set-system-time"
        | "clock-pause-at"
        | "clock-run-for"
        | "clock-fast-forward"
        | "clock-resume" => {
            let mut args = json!({});
            for key in ["time", "ticks"] {
                if let Some(value) = p.get(key) {
                    let suffix = if value.is_string() {
                        "String"
                    } else {
                        "Number"
                    };
                    args[format!("{key}{suffix}")] = value.clone()
                }
            }
            (
                match action {
                    "clock-install" => "clockInstall",
                    "clock-set-fixed-time" => "clockSetFixedTime",
                    "clock-set-system-time" => "clockSetSystemTime",
                    "clock-pause-at" => "clockPauseAt",
                    "clock-run-for" => "clockRunFor",
                    "clock-fast-forward" => "clockFastForward",
                    _ => "clockResume",
                },
                args,
            )
        }
        _ => return Ok(None),
    };
    Ok(Some(op))
}

impl State {
    pub(super) fn realms(&self, id: &str) -> Result<Value> {
        let page = self.guid(id, "Page")?;
        let viewport = &self.objects[page].init["viewportSize"];
        Ok(
            json!({"tab":id,"frames":self.frames(page),"workers":self.workers(page),"sockets":self.sockets(page),"viewport":viewport}),
        )
    }
    pub(super) fn destination(&self, tab: &str, p: &Value) -> Result<(String, String)> {
        let page = self.guid(tab, "Page")?;
        let target = if let Some(id) = p["worker"].as_str() {
            self.guid(id, "Worker")?
        } else if let Some(id) = p["frameId"].as_str() {
            self.guid(id, "Frame")?
        } else {
            self.main(page)?
        };
        ensure!(
            self.objects[target].parent == page,
            "target belongs to another page"
        );
        Ok((page.to_owned(), target.to_owned()))
    }
}

impl PlaywrightBrowser {
    /// Check out this connection's reusable context. The name and
    /// public IDs never identify the parked partition. On servers with
    /// no per-connection reuse guarantee a new private context preserves
    /// isolation, including when two callers use the same name.
    pub async fn new_context_for_reuse(&mut self, name: &str, options: &Value) -> Result<String> {
        let (lease, restore) = self.reuse.checkout(name, options)?;
        let id = self.configured_context(Some(name), options, true).await?;
        if restore && !self.isolated_reuse() {
            let selected = self.selected.clone();
            if let Err(e) = Box::pin(self.new_page(Some(name))).await {
                let _ = self.close_context(name).await;
                return Err(e);
            }
            self.selected = selected;
        }
        self.reuse = lease;
        Ok(id)
    }

    // One host grant covers both forms of request creation. Never
    // accept file references or infer permission from a peer greeting.
    pub(super) fn client_certificates(&self, options: &Value, out: &mut Value) -> Result<()> {
        let Some(entries) = options.get("clientCertificates") else {
            return Ok(());
        };
        let rows = entries
            .as_array()
            .context("expected clientCertificates array")?;
        if rows.is_empty() {
            return Ok(());
        }
        ensure!(
            self.allow_client_certificates,
            "the host must grant allowClientCertificates for this Playwright endpoint"
        );
        ensure!(rows.len() <= 16, "too many client certificates");
        let mut size = 0usize;
        for row in rows {
            for (field, v) in row.as_object().context("expected a client certificate")? {
                ensure!(
                    matches!(
                        field.as_str(),
                        "cert" | "key" | "pfx" | "ca" | "origin" | "passphrase"
                    ),
                    "only inline client certificates can be sent to the endpoint"
                );
                size += v
                    .as_str()
                    .context("expected client certificate text or encoded bytes")?
                    .len();
            }
        }
        ensure!(size <= 1 << 20, "client certificates exceed 1 MiB encoded");
        out["clientCertificates"] = entries.clone();
        Ok(())
    }

    // Context creation is also implicit on the first tab opened
    // under a new name. Keep viewport, storage and local video output
    // identical regardless of which command opens the context.
    pub(super) async fn configured_context(
        &mut self,
        name: Option<&str>,
        options: &Value,
        reuse: bool,
    ) -> Result<String> {
        let mut params = context_options(options)?;
        self.client_certificates(options, &mut params)?;
        let id = self.create_context(name, params, reuse).await?;
        if let Err(error) = self
            .video_directory(&id, &options["recordVideo"]["dir"])
            .await
        {
            let _ = self.close_context(name.unwrap_or_default()).await;
            return Err(error);
        }
        Ok(id)
    }

    /// Return the connection-local name for the context containing a tab.
    pub fn context_name(&self, tab: &str) -> Option<&str> {
        let ctx = self.page(Some(tab)).ok()?.info().ok()?.context;
        self.contexts
            .iter()
            .find(|(_, id)| **id == ctx)
            .map(|(name, _)| name.as_str())
    }

    pub(super) fn scope(&self, tab: &str, p: &Value) -> Result<&str> {
        let name = p["context"]
            .as_str()
            .or_else(|| self.context_name(tab))
            .unwrap_or_default();
        let id = self
            .contexts
            .get(name)
            .context("unknown Playwright context")?;
        if !tab.is_empty() && p["contextWide"] != true {
            ensure!(
                self.page(Some(tab))?.info()?.context == *id,
                "page belongs to another context"
            );
        }
        Ok(id)
    }
    fn reply(&self, tab: &str, result: Value, realms: bool) -> Value {
        let mut row = json!({"browserId":self.id,"tab":tab});
        row["result"] = result;
        if self.rpc.state(|s| s.movies.has(tab)) {
            row["recordVideo"] = json!(true);
        }
        if let Ok(page) = self.page(Some(tab))
            && let Ok(info) = page.info()
        {
            row["url"] = json!(info.url);
            if realms {
                row["realms"] = self.rpc.state(|s| s.realms(tab)).unwrap_or_default()
            }
        }
        row
    }

    async fn events(&self, tab: &str, action: &str, p: &Value) -> Result<Value> {
        let context = if p["contextWide"] == true {
            Some(self.scope(tab, p)?.to_owned())
        } else {
            None
        };
        if action == "event-cursor" {
            if p["_webmcp"] == true {
                let run = crate::browser::callbacks::run_id(p)?;
                let page = self.rpc.state(|s| s.guid(tab, "Page").map(String::from))?;
                let needed = self.rpc.state(|s| !s.tool_listeners.contains_key(&page));
                if needed {
                    self.rpc
                        .call(
                            &page,
                            "updateSubscription",
                            json!({"event":"webmcpToolsUpdated","enabled":true}),
                            super::DEFAULT,
                        )
                        .await?;
                }
                self.rpc
                    .state(|s| s.tool_listeners.entry(page).or_default().insert(run));
            }
            let cursor = self.event_cursor();
            if p["_fileChooser"] == true {
                self.listen_for_files(tab, crate::browser::callbacks::run_id(p)?)
                    .await?;
            }
            return Ok(json!(cursor));
        }
        let one = action == "wait-for-event";
        let query = Query {
            after: p["after"].as_u64().unwrap_or_else(|| self.event_cursor()),
            event: if one {
                Some(text(p, "event")?)
            } else {
                p["event"].as_str()
            },
            terminal: !one && p["_terminal"] == true,
            limit: if one {
                1
            } else {
                p["limit"].as_u64().unwrap_or(100).clamp(1, 512) as usize
            },
            context,
        };
        let batch = |s: &mut State| {
            let current = s.guid(tab, "Page").and_then(|guid| s.tab(guid)).ok();
            let mut rows = s.journal.batch(tab, &query, current.as_ref(), |_| true)?;
            let run = (p["_console"] == true)
                .then(|| crate::browser::callbacks::run_id(p))
                .transpose()?;
            for row in rows.events.iter_mut().filter(|e| e.event == "console") {
                s.console_handles(&mut row.data, &row.tab, run);
            }
            Ok::<_, anyhow::Error>(rows)
        };
        let wait = if one {
            duration(p)
        } else {
            Duration::from_millis(p["waitMs"].as_u64().unwrap_or_default().min(300_000))
        };
        let ready = || {
            self.rpc.wait(|s| {
                let rows = batch(s)?;
                Ok((!rows.events.is_empty()).then_some(rows))
            })
        };
        let rows = if wait.is_zero() {
            self.rpc.state(batch)?
        } else {
            timeout(wait, ready())
                .await
                .unwrap_or_else(|_| self.rpc.state(batch))?
        };
        if one {
            Ok(json!(
                rows.events.first().context("browser event timed out")?
            ))
        } else {
            Ok(json!(rows))
        }
    }

    pub(super) async fn dispatch(&mut self, mut p: Value) -> Result<Value> {
        ensure!(self.connected(), "Playwright connection closed");
        ensure!(
            p.get("browserId").is_none_or(|id| id == &self.id),
            "wrong or expired browser instance"
        );
        let mut tab = p
            .get("tab")
            .map(|_| text(&p, "tab"))
            .transpose()?
            .unwrap_or(&self.selected)
            .to_owned();
        let limit = duration(&p);
        p.as_object_mut()
            .context("expected a command")?
            .remove("_isolatedSelector");
        if p["action"] == "wait-for"
            && let Some(text) = p["text"].as_str()
        {
            p["target"] = json!(crate::browser::Locator::text(text, false));
        }
        let action = text(&p, "action")?;
        let _input = crate::browser::actions::uses_input(action)
            .then(|| self.reserve_input(&tab, &p))
            .transpose()?;
        let result = match action {
            name if p["contextWide"] == true && p["worker"].is_string() => {
                let id = text(&p, "worker")?;
                let worker = self.service_worker(Some(text(&p, "context")?), id)?;
                // Use the worker itself as the handle owner, never a
                // currently selected page from another partition.
                if matches!(name, "request-metadata" | "response-body") {
                    Box::pin(self.network(id, name, &p, limit)).await?
                } else {
                    ensure!(
                        matches!(
                            name,
                            "eval"
                                | "handle-eval"
                                | "handle-property"
                                | "handle-properties"
                                | "handle-json"
                                | "handle-dispose"
                        ) && p.get("frame").is_none()
                            && p.get("frameId").is_none()
                            && p.get("target").is_none(),
                        "expected service worker evaluation or request details"
                    );
                    Box::pin(self.operation(&worker, &worker, name, &p, limit)).await?
                }
            }
            "info" | "tab-list" => {
                self.refresh_selection();
                if p.get("tab").is_none() {
                    tab.clone_from(&self.selected)
                }
                json!({"product":self.version,"engine":self.engine.family(),"userAgent":self.user_agent,
                    "selected":self.selected,"tabs":self.tabs(),"contexts":self.contexts(),"transport":"playwright",
                    "reusableContext":self.reuse.name})
            }
            name if name.starts_with("cdp-") => {
                Box::pin(self.cdp_command(&tab, name, &p, limit)).await?
            }
            "realms" => self.rpc.state(|s| s.realms(&tab))?,
            "show-recorder" | "inspector-pause" | "debugger-command" | "debugger-events" => {
                Box::pin(self.debugger(&tab, action, &p, limit)).await?
            }
            "webmcp-list" | "webmcp-call" => Box::pin(self.webmcp(&tab, action, &p, limit)).await?,
            "har-save" => Box::pin(self.save_har(&tab, &p, limit)).await?,
            "recording-start" | "recording-read" | "recording-stop" => {
                Box::pin(self.input_recording(&tab, action, &p, limit)).await?
            }
            "coverage-start" | "coverage-stop" => {
                Box::pin(self.coverage(&tab, action, &p, limit)).await?
            }
            name if name.starts_with("video-") => {
                Box::pin(self.cast_command(&tab, name, &p, limit)).await?
            }
            "page-video-save" | "page-video-path" | "page-video-delete" => {
                Box::pin(self.video_artifact(&tab, action, limit)).await?
            }
            "har-start"
            | "har-stop"
            | "tracing-start"
            | "tracing-stop"
            | "tracing-start-chunk"
            | "tracing-stop-chunk"
            | "tracing-group"
            | "tracing-group-end" => Box::pin(self.recording(&tab, action, &p, limit)).await?,
            "downloads" | "download" | "download-save" | "download-path" | "download-read"
            | "download-delete" | "download-cancel" => {
                Box::pin(self.download(&tab, action, &p, limit)).await?
            }
            "route-websocket" | "unroute-websocket" | "socket-action" | "socket-answer" => {
                self.socket_command(&tab, action, &p, limit).await?
            }
            "route" | "unroute" | "route-list" | "route-from-har" | "route-answer" => {
                self.routing(&tab, action, &p, limit).await?
            }
            "dialog" | "dialog-accept" | "dialog-dismiss" | "binding-answer" | "expose-binding"
            | "add-init-script" | "remove-init-script" => {
                self.callback_command(&tab, action, &p, limit).await?
            }
            "request-metadata" | "requests" | "request" | "response-body" | "request-body"
            | "request-headers" | "response-headers" | "response-base64" => {
                Box::pin(self.network(&tab, action, &p, limit)).await?
            }
            "event-cursor" | "events" | "wait-for-event" => self.events(&tab, action, &p).await?,
            "context-new" => {
                let name = text(&p, "name")?;
                if p["reuse"] == true {
                    let options = p.get("options").cloned().unwrap_or_else(|| json!({}));
                    json!(Box::pin(self.new_context_for_reuse(name, &options)).await?)
                } else {
                    json!(
                        self.configured_context(Some(name), &p["options"], false)
                            .await?
                    )
                }
            }
            "context-close" => {
                let name = text(&p, "name")?;
                if p["release"] == true {
                    self.disconnect_from_reused_context(
                        name,
                        p["reason"].as_str().unwrap_or("context released"),
                    )
                    .await?;
                } else {
                    self.close_context(name).await?;
                }
                tab.clone_from(&self.selected);
                Value::Null
            }
            "tab-new" => {
                tab = self
                    .open_page(
                        p["context"].as_str(),
                        &p["options"],
                        crate::browser::actions::background(&p)?,
                    )
                    .await?;
                if let Some(url) = p["url"].as_str()
                    && let Err(e) = self.page(Some(&tab))?.goto(url).await
                {
                    let _ = self.close_page(&tab).await;
                    return Err(e);
                }
                json!({"id":tab})
            }
            "tab-close" | "tab-select" | "bring-to-front" => {
                if let Some(index) = p["index"].as_u64() {
                    tab = self
                        .tabs()
                        .get(index as usize)
                        .context("no tab at that index")?
                        .id
                        .clone()
                }
                let id = tab.clone();
                if action == "tab-close" {
                    self.close_page(&tab).await?;
                    tab.clone_from(&self.selected)
                } else {
                    let page = self.rpc.state(|s| s.guid(&tab, "Page").map(String::from))?;
                    self.rpc
                        .call(&page, "bringToFront", json!({}), limit)
                        .await?;
                    self.selected.clone_from(&tab);
                }
                json!({"id":id})
            }
            _ => {
                if let Some((method, args)) = context_command(action, &p)? {
                    let ctx = self.scope(&tab, &p)?;
                    let guid = self
                        .rpc
                        .state(|s| s.guid(ctx, "BrowserContext").map(String::from))?;
                    // Playwright's console captures its context's test ID
                    // attribute at installation. Leave a peer-supplied
                    // custom default alone unless a script overrides it.
                    if action == "expose-console-api"
                        && let Some(attribute) =
                            p["attribute"].as_str().filter(|a| *a != "data-testid")
                    {
                        ensure!(
                            !attribute.is_empty() && attribute.len() <= 256,
                            "invalid test id attribute"
                        );
                        self.rpc
                            .call(
                                &guid,
                                "setTestIdAttributeName",
                                json!({"testIdAttributeName":attribute}),
                                limit,
                            )
                            .await?;
                    }
                    let mut result = self.rpc.call(&guid, method, args, limit).await?;
                    match action {
                        "cookie-list" => result["cookies"].take(),
                        "state-save" => result,
                        "credentials-create" => result["credential"].take(),
                        "credentials-get" => result["credentials"].take(),
                        _ => Value::Null,
                    }
                } else {
                    let (page, mut frame) = self.rpc.state(|s| s.destination(&tab, &p))?;
                    if p.get("_selectorEngines").is_some() {
                        frame =
                            Box::pin(self.prepare_selectors(&page, &frame, &mut p, limit)).await?;
                    }
                    let action = text(&p, "action")?;
                    if action == "url" {
                        json!(self.rpc.state(|s| s.frame(&frame))?.url)
                    } else if action == "wait-for-network-idle" {
                        let quiet = Duration::from_millis(p["idleTime"].as_u64().unwrap_or(500));
                        let waiting = self.wait_quiet(&frame, quiet);
                        if limit.is_zero() {
                            waiting.await?;
                        } else {
                            timeout(limit, waiting)
                                .await
                                .context("waiting for network idle timed out")??;
                        }
                        Value::Null
                    } else if matches!(action, "wait-for-load-state" | "wait-for-url") {
                        self.wait_load(&frame, &p, limit).await?;
                        Value::Null
                    } else if action == "fill-form"
                        || (p["submit"] == true
                            && matches!(
                                action,
                                "fill" | "type" | "insert-text" | "press" | "clear"
                            ))
                    {
                        Box::pin(self.form_input(&page, &frame, action, &p, limit)).await?
                    } else {
                        Box::pin(self.operation(&page, &frame, action, &p, limit)).await?
                    }
                }
            }
        };
        let realms = p["_realms"] == true;
        let mut response = self.reply(&tab, result, realms);
        if realms && let Some(since) = p["_pagesSince"].as_u64() {
            self.rpc.state(|s| {
                s.journal
                    .script_pages(since, &mut response, &self.contexts, || s.tabs(&self.root))
            });
        }
        Ok(response)
    }

    // Keep one input reservation and a shared deadline across the
    // sequence. A new dispatch could select a different tab between
    // filling a control and pressing Enter on the focused element.
    async fn form_input(
        &self,
        page: &str,
        frame: &str,
        action: &str,
        p: &Value,
        limit: Duration,
    ) -> Result<Value> {
        let start = tokio::time::Instant::now();
        let remaining = || {
            if limit.is_zero() {
                return Ok(Duration::ZERO);
            }
            limit
                .checked_sub(start.elapsed())
                .filter(|d| !d.is_zero())
                .context("form input timed out")
        };
        if action == "fill-form" {
            for (i, (action, mut field)) in crate::browser::actions::form_actions(p)?
                .into_iter()
                .enumerate()
            {
                for key in ["frame", "frames", "_script"] {
                    if let Some(value) = p.get(key) {
                        field[key] = value.clone()
                    }
                }
                Box::pin(self.operation(page, frame, action, &field, remaining()?))
                    .await
                    .with_context(|| format!("form field {i} failed"))?;
            }
            return Ok(Value::Null);
        }
        let result = Box::pin(self.operation(page, frame, action, p, limit)).await?;
        self.call(page, "keyboardPress", json!({"key":"Enter"}), remaining()?)
            .await?;
        Ok(result)
    }

    async fn wait_load(&self, frame: &str, p: &Value, limit: Duration) -> Result<()> {
        let expected = p.get("url").map(route::url_pattern).transpose()?;
        let phase = p["waitUntil"]
            .as_str()
            .or_else(|| p["state"].as_str())
            .unwrap_or("load");
        ensure!(
            matches!(
                phase,
                "load" | "commit" | "domcontentloaded" | "networkidle"
            ),
            "unknown lifecycle state"
        );
        let mut after = self.rpc.state(|s| s.journal.cursor());
        let waiting = self.rpc.wait(|s| {
            let f = s.object(frame, "Frame")?;
            if expected.is_some() {
                s.journal
                    .check_navigation(&mut after, &s.object(&f.parent, "Page")?.id, &f.id)?;
            }
            let url = text(&f.init, "url")?;
            let loaded = phase == "commit"
                || f.init["loadStates"]
                    .as_array()
                    .is_some_and(|all| all.iter().any(|v| v == phase));
            Ok((loaded && expected.as_ref().is_none_or(|re| re.is_match(url))).then_some(()))
        });
        if limit.is_zero() {
            waiting.await
        } else {
            timeout(limit, waiting)
                .await
                .context("waiting for browser navigation timed out")?
        }
    }
}

impl PlaywrightBrowser {
    pub(super) fn target(&self, frame: &str, p: &Value) -> Result<Option<String>> {
        let resolve = |key: &str| self.resolve(frame, p, key);
        let mut path = String::new();
        for frame in p
            .get("frame")
            .into_iter()
            .chain(p["frames"].as_array().into_iter().flatten())
        {
            path.push_str(&selector::path(frame, 0, &resolve)?);
            path.push_str(" >> internal:control=enter-frame >> ");
        }
        let Some(value) = p
            .get("target")
            .or_else(|| p.get("selector"))
            .or_else(|| p.get("ref"))
            .or_else(|| p.get("root"))
        else {
            if !path.is_empty() {
                bail!("expected a locator after entering a frame")
            }
            return Ok(None);
        };
        if value[0]["by"] == "handle" {
            return Ok(None);
        }
        path.push_str(&selector::path(value, 0, &resolve)?);
        Ok(Some(path))
    }
}
