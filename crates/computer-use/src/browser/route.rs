//! Request interception runs on the event pump. In particular a document
//! navigation must be able to finish while the host waits for Page.load.
//! No URL, header or HTTP response body is interpreted as host code.
use super::{Page, actions::text, events::Effect};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use url::Url;
use uuid::Uuid;

#[derive(Default)]
pub(super) struct Routes {
    rules: Vec<Rule>,
    credentials: Option<Credentials>,
    attempted: BTreeSet<String>,
    cors: BTreeMap<String, String>,
    paused: Vec<Paused>,
}

// The browser request ID stays inside the transport. A script receives
// only an opaque one-use ticket and the request's public fields.
struct Paused {
    run: Uuid,
    rule: Uuid,
    ticket: Uuid,
    request: Value,
    delivered: bool,
    bytes: usize,
}

struct Credentials {
    origin: Option<String>,
    username: String,
    password: String,
    proxy: bool,
}

struct Rule {
    handler: Option<Uuid>,
    archive: Option<Archive>,
    id: Uuid,
    source: Value,
    pattern: Regex,
    resource: Option<String>,
    method: Option<String>,
    hits: u64,
    limit: u64,
    response: Option<Value>,
    reason: Option<&'static str>,
    headers: Vec<Value>,
    removed: BTreeSet<String>,
    cors: Option<String>,
    upstream: Option<String>,
    post_data: Option<String>,
    override_method: Option<String>,
    bytes: usize,
}

// Replay compares the method, complete URL and request payload before
// selecting the closest recorded request headers. An archive may not
// refer to files on the host or send data to an unrecorded endpoint.
struct Archive {
    entries: BTreeMap<(String, String), Vec<Recorded>>,
    fallback: bool,
}
struct Recorded {
    body: Option<String>,
    headers: Vec<Value>,
    response: Option<Value>,
}

impl Archive {
    fn parse(value: &Value, fallback: bool) -> Result<Self> {
        let mut entries: BTreeMap<(String, String), Vec<Recorded>> = BTreeMap::new();
        let rows = value["log"]["entries"]
            .as_array()
            .context("expected a HAR log with entries")?;
        ensure!(rows.len() <= 10000, "archive has too many entries");
        for entry in rows {
            let req = &entry["request"];
            let res = &entry["response"];
            let u = origin(text(req, "url")?)?;
            let key = (text(req, "method")?.to_owned(), u.to_string());
            let status = res["status"]
                .as_u64()
                .context("HAR response missing status")?;
            let content = &res["content"];
            ensure!(
                content.get("_file").is_none() && content.get("_sha1").is_none(),
                "provide a HAR with embedded content"
            );
            let result = if status == 0 {
                None
            } else {
                ensure!((100..600).contains(&status), "invalid HAR response status");
                let mut fields = headers(&res["headers"])?;
                fields.retain(|h| {
                    !matches!(
                        h["name"].as_str().unwrap().to_ascii_lowercase().as_str(),
                        "content-encoding" | "content-length" | "transfer-encoding"
                    )
                });
                let body = content["text"].as_str().unwrap_or("");
                let encoded = if content["encoding"] == "base64" {
                    STANDARD.decode(body)?;
                    body.to_owned()
                } else {
                    STANDARD.encode(body)
                };
                Some(json!({"responseCode":status,"responseHeaders":fields,"body":encoded}))
            };
            entries.entry(key).or_default().push(Recorded {
                body: req["postData"]["text"].as_str().map(str::to_owned),
                headers: headers(&req["headers"])?,
                response: result,
            });
        }
        Ok(Self { entries, fallback })
    }
    fn find(&self, p: &Value) -> Option<&Recorded> {
        let request = &p["request"];
        let key = (
            request["method"].as_str()?.to_owned(),
            request["url"].as_str()?.to_owned(),
        );
        self.entries
            .get(&key)?
            .iter()
            .filter(|r| r.body.as_deref() == request["postData"].as_str())
            .max_by_key(|r| {
                r.headers
                    .iter()
                    .filter(|header| {
                        request["headers"].get(header["name"].as_str().unwrap())
                            == Some(&header["value"])
                    })
                    .count()
            })
    }
}

pub(super) fn url_pattern(value: &Value) -> Result<Regex> {
    if let Some(glob) = value.as_str() {
        return super::pattern(glob);
    }
    let expr = text(value, "regex")?;
    let flags = value["flags"].as_str().unwrap_or("");
    Ok(regex::RegexBuilder::new(expr)
        .size_limit(1 << 20)
        .case_insensitive(flags.contains('i'))
        .build()?)
}

fn abort(code: &Value) -> Result<&'static str> {
    for value in [
        "Failed",
        "Aborted",
        "TimedOut",
        "AccessDenied",
        "ConnectionClosed",
        "ConnectionReset",
        "ConnectionRefused",
        "ConnectionAborted",
        "ConnectionFailed",
        "NameNotResolved",
        "InternetDisconnected",
        "AddressUnreachable",
        "BlockedByClient",
        "BlockedByResponse",
    ] {
        if code == true || code.as_str().is_some_and(|v| v.eq_ignore_ascii_case(value)) {
            return Ok(value);
        }
    }
    bail!("unknown route abort code")
}

fn header(name: &str, value: &str) -> Result<Value> {
    ensure!(
        !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)),
        "invalid HTTP header name"
    );
    ensure!(
        !value.chars().any(|c| c.is_control() && c != '\t'),
        "invalid HTTP header value"
    );
    Ok(json!({"name":name,"value":value}))
}

pub(super) fn headers(source: &Value) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    if let Some(fields) = source.as_object() {
        for (name, value) in fields {
            out.push(header(
                name,
                value
                    .as_str()
                    .context("HTTP header value must be a string")?,
            )?);
        }
    } else if let Some(fields) = source.as_array() {
        for pair in fields {
            if let Some(s) = pair.as_str() {
                let (name, value) = s.split_once(':').context("expected Name: value header")?;
                out.push(header(name.trim(), value.trim())?);
            } else {
                out.push(header(text(pair, "name")?, text(pair, "value")?)?);
            }
        }
    } else {
        ensure!(source.is_null(), "expected HTTP header object or list")
    }
    ensure!(out.len() <= 256, "too many headers");
    Ok(out)
}

fn replace(headers: &mut Vec<Value>, value: Value) {
    let name = value["name"].as_str().unwrap();
    headers.retain(|h| {
        !h["name"]
            .as_str()
            .is_some_and(|n| n.eq_ignore_ascii_case(name))
    });
    headers.push(value);
}

fn origin(s: &str) -> Result<Url> {
    let url = Url::parse(s)?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none(),
        "expected an HTTP URL without credentials"
    );
    Ok(url)
}

impl Rule {
    fn parse(p: &Value) -> Result<Self> {
        let archive = if p["action"] == "route-from-har" {
            Some(Archive::parse(&p["har"], p["notFound"] == "fallback")?)
        } else {
            None
        };
        let source = if archive.is_some() && p.get("pattern").is_none() {
            json!("**/*")
        } else {
            p["pattern"].clone()
        };
        let pattern = url_pattern(&source)?;
        let reason = p.get("abort").map(abort).transpose()?;
        let upstream = p
            .get("upstream")
            .map(|v| {
                Ok::<_, anyhow::Error>(
                    origin(v.as_str().context("expected upstream URL")?)?.to_string(),
                )
            })
            .transpose()?;
        let cors = p["allowOrigin"].as_str().map(str::to_string);
        if let Some(s) = &cors {
            ensure!(
                s == "*" || s == "null" || origin(s)?.origin().ascii_serialization() == *s,
                "expected an HTTP origin or *"
            );
        }
        let mock = ["status", "body", "bodyBase64", "json", "contentType"]
            .iter()
            .any(|key| p.get(key).is_some());
        ensure!(
            usize::from(mock) + usize::from(reason.is_some()) + usize::from(upstream.is_some())
                <= 1,
            "choose mock, abort or upstream"
        );
        let mut fields = headers(&p["headers"])?;
        fields.extend(headers(&p["header"])?);
        let mut removed = BTreeSet::new();
        for value in [p.get("removeHeaders"), p.get("removeHeader")]
            .into_iter()
            .flatten()
        {
            let list = value
                .as_array()
                .map(|v| v.as_slice())
                .unwrap_or_else(|| std::slice::from_ref(value));
            for item in list {
                for name in item
                    .as_str()
                    .context("expected comma-separated header names")?
                    .split(',')
                {
                    removed.insert(name.trim().to_ascii_lowercase());
                }
            }
        }
        let response = if mock {
            let status = p
                .get("status")
                .map(|v| v.as_u64().context("expected integer status"))
                .transpose()?
                .unwrap_or(200);
            ensure!((100..600).contains(&status), "invalid HTTP response status");
            let body = if let Some(base64) = p["bodyBase64"].as_str() {
                STANDARD.decode(base64).context("invalid response body")?;
                base64.to_owned()
            } else if let Some(value) = p.get("json") {
                STANDARD.encode(value.to_string())
            } else {
                STANDARD.encode(p["body"].as_str().unwrap_or(""))
            };
            let mut response_headers = std::mem::take(&mut fields);
            response_headers.retain(|v| {
                !matches!(
                    v["name"].as_str().unwrap().to_ascii_lowercase().as_str(),
                    "content-length" | "transfer-encoding"
                )
            });
            // CDP treats an untyped payload as binary, even when the
            // producer supplied a UTF-8 string. Preserve explicit headers
            // and never guess the encoding of base64 or file contents.
            let typed = response_headers.iter().any(|h| {
                h["name"]
                    .as_str()
                    .is_some_and(|n| n.eq_ignore_ascii_case("content-type"))
            });
            let default_mime = if typed || p.get("bodyBase64").is_some() {
                None
            } else if p.get("json").is_some() {
                Some("application/json")
            } else {
                p.get("body").map(|_| "text/plain; charset=utf-8")
            };
            if let Some(mime) = p["contentType"].as_str().or(default_mime) {
                replace(&mut response_headers, header("Content-Type", mime)?);
            }
            if let Some(view) = &cors {
                replace(
                    &mut response_headers,
                    header("Access-Control-Allow-Origin", view)?,
                );
            }
            Some(json!({"responseCode":status,"body":body,"responseHeaders":response_headers}))
        } else {
            None
        };
        let limit = p
            .get("times")
            .map(|v| v.as_u64().context("expected integer times"))
            .transpose()?
            .unwrap_or(u64::MAX);
        ensure!(limit > 0, "times must be positive");
        let override_method = p["overrideMethod"].as_str().map(String::from);
        if let Some(m) = &override_method {
            ensure!(
                !m.is_empty() && m.bytes().all(|b| b.is_ascii_alphabetic()),
                "invalid HTTP method"
            );
        }
        Ok(Self {
            id: Uuid::new_v4(),
            handler: if p["handler"] == true {
                Some(super::callbacks::run_id(p)?)
            } else {
                None
            },
            archive,
            source,
            pattern,
            method: p["method"].as_str().map(String::from),
            resource: p["resourceType"].as_str().map(String::from),
            hits: 0,
            limit,
            response,
            reason,
            headers: fields,
            removed,
            cors,
            upstream,
            post_data: p["postData"].as_str().map(|v| STANDARD.encode(v)),
            override_method,
            bytes: p.to_string().len(),
        })
    }

    fn matches(&self, p: &Value) -> bool {
        self.hits < self.limit
            && self
                .archive
                .as_ref()
                .is_none_or(|a| !a.fallback || a.find(p).is_some())
            && self.pattern.is_match(
                p["originalUrl"]
                    .as_str()
                    .or_else(|| p["request"]["url"].as_str())
                    .unwrap_or_default(),
            )
            && self
                .resource
                .as_deref()
                .is_none_or(|v| v.eq_ignore_ascii_case(p["resourceType"].as_str().unwrap_or("")))
            && self.method.as_deref().is_none_or(|v| {
                v.eq_ignore_ascii_case(p["request"]["method"].as_str().unwrap_or(""))
            })
    }

    fn describe(&self) -> Value {
        let mode = if self.handler.is_some() {
            "handler"
        } else if self.archive.is_some() {
            "har"
        } else if self.reason.is_some() {
            "abort"
        } else if self.response.is_some() {
            "fulfill"
        } else if self.upstream.is_some() {
            "upstream"
        } else {
            "continue"
        };
        json!({"id":self.id.to_string(),"pattern":self.source,"resourceType":self.resource,"method":self.method,"hits":self.hits,"mode":mode,
            "remaining":(self.limit!=u64::MAX).then_some(self.limit-self.hits)})
    }

    fn decision(&self, p: &Value) -> (&'static str, Value) {
        if let Some(archive) = &self.archive {
            return match archive.find(p).and_then(|r| r.response.as_ref()) {
                Some(response) => ("Fetch.fulfillRequest", response.clone()),
                None => ("Fetch.failRequest", json!({"errorReason":"Failed"})),
            };
        }
        if let Some(reason) = self.reason {
            return ("Fetch.failRequest", json!({"errorReason":reason}));
        }
        if let Some(response) = &self.response {
            return ("Fetch.fulfillRequest", response.clone());
        }
        let mut args = json!({});
        if !self.headers.is_empty() || !self.removed.is_empty() {
            let mut headers = Vec::new();
            if let Some(native) = p["request"]["headers"].as_object() {
                for (name, value) in native {
                    if !self.removed.contains(&name.to_ascii_lowercase()) {
                        headers.push(json!({"name":name,"value":value}));
                    }
                }
            }
            for pair in &self.headers {
                replace(&mut headers, pair.clone());
            }
            args["headers"] = json!(headers);
        }
        if let Some(url) = &self.upstream {
            args["url"] = json!(url);
        }
        if let Some(method) = &self.override_method {
            args["method"] = json!(method);
        }
        if let Some(post) = &self.post_data {
            args["postData"] = json!(post);
        }
        if self.cors.is_some() {
            args["interceptResponse"] = json!(true);
        }
        ("Fetch.continueRequest", args)
    }
}

impl Routes {
    // Fallback changes the next handler's view of the request, but URL
    // matching still uses the original URL. Carry forward the CDP edits
    // too, so a final continue with no options keeps earlier changes.
    fn inherit(p: &Value, args: &mut Value) {
        for key in ["headers", "url", "method", "postData"] {
            if args.get(key).is_none()
                && let Some(value) = p["overrides"].get(key)
            {
                args[key] = value.clone();
            }
        }
    }

    pub fn waiting(&self, run: Uuid) -> bool {
        self.paused.iter().any(|p| p.run == run && !p.delivered)
    }

    pub fn take(&mut self, run: Uuid, tab: &str) -> Option<Value> {
        let item = self
            .paused
            .iter_mut()
            .find(|p| p.run == run && !p.delivered)?;
        item.delivered = true;
        let req = &item.request["request"];
        Some(
            json!({"kind":"route","tab":tab,"handler":item.rule.to_string(),"ticket":item.ticket.to_string(),
            "request":{"index":item.ticket.to_string(),"method":req["method"],"url":req["url"],
            "requestHeaders":req["headers"],"requestBody":req["postData"],"resourceType":item.request["resourceType"]}}),
        )
    }

    pub fn release(&mut self, session: &str, run: Option<Uuid>) -> Vec<Effect> {
        let active = self.active();
        let mut effects = vec![];
        self.rules.retain(|r| {
            r.handler
                .is_none_or(|id| run.is_some_and(|want| want != id))
        });
        self.paused.retain(|item| {
            if run.is_some_and(|want| want != item.run) {
                return true;
            }
            effects.push((
                session.into(),
                "Fetch.failRequest",
                json!({"requestId":item.request["requestId"],"errorReason":"Aborted"}),
            ));
            false
        });
        if active && !self.active() {
            effects.push((session.into(), "Fetch.disable", json!({})));
            effects.push((
                session.into(),
                "Network.setCacheDisabled",
                json!({"cacheDisabled":false}),
            ));
        }
        effects
    }

    // Validate the entire decision before consuming the ticket. A malformed
    // fulfillment can still be corrected or aborted by its owning handler.
    fn answer(&mut self, session: &str, p: &Value) -> Result<(Value, Option<Effect>)> {
        let run = super::callbacks::run_id(p)?;
        let ticket = Uuid::parse_str(text(p, "ticket")?)?;
        let at = self
            .paused
            .iter()
            .position(|it| it.delivered && it.run == run && it.ticket == ticket)
            .context("request was already handled or belongs to another run")?;
        let decision = text(p, "decision")?;
        let mut options = p["options"].clone();
        ensure!(options.is_object(), "invalid route options");
        options["pattern"] = json!("**/*");
        match decision {
            "abort" => options["abort"] = options.get("errorCode").cloned().unwrap_or(json!(true)),
            "fulfill" => {
                if options.get("status").is_none() {
                    options["status"] = json!(200);
                }
            }
            "continue" | "fallback" => {
                if let Some(url) = options.get("url") {
                    let old = origin(text(&self.paused[at].request["request"], "url")?)?;
                    let new = origin(url.as_str().context("invalid request URL")?)?;
                    ensure!(
                        old.scheme() == new.scheme(),
                        "request URL must keep its protocol"
                    );
                    options["upstream"] = json!(new.as_str());
                }
                if let Some(method) = options.get("method") {
                    options["overrideMethod"] = method.clone();
                }
            }
            _ => bail!("unknown route response"),
        }
        let rule = Rule::parse(&options)?;
        let item = self.paused.remove(at);
        let id = item.request["requestId"].clone();
        let network = item.request["networkId"].clone();
        let (method, mut args) = rule.decision(&item.request);
        if method == "Fetch.continueRequest" {
            Self::inherit(&item.request, &mut args)
        }
        if decision == "fallback" {
            let before = self
                .rules
                .iter()
                .position(|r| r.id == item.rule)
                .unwrap_or(0);
            if self.rules[..before]
                .iter()
                .any(|r| r.matches(&item.request))
            {
                let mut next = item.request;
                if next.get("originalUrl").is_none() {
                    next["originalUrl"] = next["request"]["url"].clone()
                }
                for key in ["url", "method", "postData"] {
                    if let Some(v) = options.get(key) {
                        next["request"][key] = v.clone()
                    }
                }
                if let Some(pairs) = args["headers"].as_array() {
                    next["request"]["headers"] = json!({});
                    for pair in pairs {
                        next["request"]["headers"][pair["name"].as_str().unwrap()] =
                            pair["value"].clone()
                    }
                }
                next["overrides"] = args;
                return Ok((network, self.dispatch(session, &next, before)));
            }
        }
        args["requestId"] = id;
        Ok((network, Some((session.into(), method, args))))
    }

    pub fn active(&self) -> bool {
        self.credentials.is_some() || !self.rules.is_empty()
    }
    pub fn enable(&self) -> Value {
        json!({"patterns":[{"urlPattern":"*","requestStage":"Request"}],"handleAuthRequests":self.credentials.is_some()})
    }

    pub fn handle(&mut self, session: &str, method: &str, p: &Value) -> Option<Effect> {
        let id = p["requestId"].as_str().unwrap_or_default();
        let (command, mut args) = if method == "Fetch.authRequired" {
            let challenge = &p["authChallenge"];
            if self.attempted.len() >= 1024 {
                self.attempted.clear();
            }
            let reply = if let Some(c) = &self.credentials
                && c.proxy == (challenge["source"] == "Proxy")
                && c.origin.as_ref().is_none_or(|v| challenge["origin"] == *v)
                && self.attempted.insert(id.into())
            {
                json!({"response":"ProvideCredentials","username":c.username,"password":c.password})
            } else {
                json!({"response":"CancelAuth"})
            };
            (
                "Fetch.continueWithAuth",
                json!({"authChallengeResponse":reply}),
            )
        } else if p.get("responseStatusCode").is_some() || p.get("responseErrorReason").is_some() {
            if let Some(cors) = self.cors.remove(id)
                && p["responseStatusCode"].is_number()
            {
                let mut headers = p["responseHeaders"].as_array().cloned().unwrap_or_default();
                replace(
                    &mut headers,
                    json!({"name":"Access-Control-Allow-Origin","value":cors}),
                );
                (
                    "Fetch.continueResponse",
                    json!({"responseCode":p["responseStatusCode"],"responseHeaders":headers}),
                )
            } else {
                ("Fetch.continueRequest", json!({}))
            }
        } else {
            return self.dispatch(session, p, self.rules.len());
        };
        args["requestId"] = json!(id);
        Some((session.to_owned(), command, args))
    }

    fn dispatch(&mut self, session: &str, p: &Value, before: usize) -> Option<Effect> {
        let id = p["requestId"].as_str().unwrap_or_default();
        let (command, mut args) =
            if let Some(rule) = self.rules[..before].iter_mut().rev().find(|r| r.matches(p)) {
                rule.hits += 1;
                if let Some(run) = rule.handler {
                    let bytes = p.to_string().len();
                    if self.paused.len() >= 64
                        || self.paused.iter().map(|q| q.bytes).sum::<usize>() + bytes > 4 << 20
                    {
                        return Some((
                            session.into(),
                            "Fetch.failRequest",
                            json!({"requestId":id,"errorReason":"Failed"}),
                        ));
                    }
                    self.paused.push(Paused {
                        run,
                        rule: rule.id,
                        ticket: Uuid::new_v4(),
                        request: p.clone(),
                        delivered: false,
                        bytes,
                    });
                    return None;
                }
                if let Some(cors) = &rule.cors
                    && rule.response.is_none()
                    && self.cors.len() < 4096
                {
                    self.cors.insert(id.to_owned(), cors.clone());
                }
                rule.decision(p)
            } else {
                ("Fetch.continueRequest", json!({}))
            };
        if command == "Fetch.continueRequest" {
            Self::inherit(p, &mut args)
        }
        args["requestId"] = json!(id);
        Some((session.to_owned(), command, args))
    }
}

impl Page<'_> {
    pub(super) async fn route(&self, action: &str, p: &Value) -> Result<Value> {
        let wire = &self.browser.wire;
        if action == "route-answer" {
            let effect = wire.state(|s| -> Result<_> {
                let t = s
                    .targets
                    .iter_mut()
                    .find(|t| t.session == self.session)
                    .context("page closed")?;
                let (network, effect) = t.routes.answer(&self.session, p)?;
                if let Some((_, "Fetch.fulfillRequest", args)) = &effect {
                    s.traffic.synthetic(&self.session, &network, &args["body"]);
                }
                Ok(effect)
            })?;
            if let Some((_, method, args)) = effect {
                self.call(method, args).await?;
            }
            return Ok(Value::Null);
        }
        if action == "route-list" {
            return self.attached(|t| {
                json!(
                    t.routes
                        .rules
                        .iter()
                        .map(Rule::describe)
                        .collect::<Vec<_>>()
                )
            });
        }
        let mut rule = matches!(action, "route" | "route-from-har")
            .then(|| Rule::parse(p))
            .transpose()?;
        let added = rule.as_ref().map(|r| r.id);
        let mut credentials = if action == "set-http-credentials" {
            let options = &p["credentials"];
            if options.is_null() {
                None
            } else {
                Some(Credentials {
                    origin: options["origin"]
                        .as_str()
                        .map(|v| Ok::<_, anyhow::Error>(origin(v)?.origin().ascii_serialization()))
                        .transpose()?,
                    username: text(options, "username")?.to_owned(),
                    password: text(options, "password")?.to_owned(),
                    proxy: options["proxy"] == true,
                })
            }
        } else {
            None
        };
        let (method, params, result, previous) = wire.state(|s| -> Result<_> {
            let routes = &mut s
                .targets
                .iter_mut()
                .find(|t| t.session == self.session)
                .context("page closed")?
                .routes;
            let mut previous = None;
            let result = match action {
                "route" | "route-from-har" => {
                    let r = rule.take().unwrap();
                    ensure!(
                        routes.rules.len() < 256
                            && routes.rules.iter().map(|r| r.bytes).sum::<usize>() + r.bytes
                                <= 32 << 20,
                        "route budget exceeded"
                    );
                    let value = r.describe();
                    routes.rules.push(r);
                    value
                }
                "unroute" => {
                    let old = routes.rules.len();
                    routes.rules.retain(|r| {
                        p.get("pattern").is_some_and(|v| *v != r.source)
                            || p.get("id").is_some_and(|id| *id != r.id.to_string())
                    });
                    json!({"removed":old-routes.rules.len()})
                }
                _ => {
                    previous = routes.credentials.take();
                    routes.credentials = credentials.take();
                    routes.attempted.clear();
                    Value::Null
                }
            };
            let (method, params) = if routes.active() {
                ("Fetch.enable", routes.enable())
            } else {
                ("Fetch.disable", json!({}))
            };
            Ok((method, params, result, previous))
        })?;
        if let Err(e) = self.call(method, params).await {
            wire.state(|s| {
                if let Some(t) = s.targets.iter_mut().find(|t| t.session == self.session) {
                    if let Some(id) = added {
                        t.routes.rules.retain(|r| r.id != id);
                    }
                    if action == "set-http-credentials" {
                        t.routes.credentials = previous;
                    }
                }
            });
            return Err(e);
        }
        self.call(
            "Network.setCacheDisabled",
            json!({"cacheDisabled":method=="Fetch.enable"}),
        )
        .await?;
        Ok(result)
    }
}
