//! Request interception runs on the event pump. In particular a document
//! navigation must be able to finish while the host waits for Page.load.
//! No URL, header or HTTP response body is interpreted as host code.
use super::{actions::text, events::Effect};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use url::Url;
use uuid::Uuid;

#[derive(Default)]
pub(super) struct Routes {
    rules: Vec<Arc<Rule>>,
    // Owned by the launch, independent of removable user rules.
    pub origin_policy: Option<super::OriginPolicy>,
    pub certificates: super::request::page::Requests,
    inherited_credentials: Option<Credentials>,
    credentials: Option<Credentials>,
    // Proxy and origin can challenge the same request independently.
    // Updating the site's credentials keeps its network path intact.
    pub proxy: Option<(super::Engine, Arc<super::Proxy>)>,
    attempted: BTreeSet<(String, bool)>,
    cors: BTreeMap<String, String>,
    paused: Vec<Paused>,
    // Filled only while walking a single intercepted request. The
    // browser event owner drains these even if a JS route pauses it.
    observed: Vec<(Uuid, String, Value)>,
}

// The browser request ID stays inside the transport. A script receives
// only an opaque one-use ticket and the request's public fields.
struct Paused {
    run: Uuid,
    rule: Uuid,
    wide: bool,
    channel: bool,
    ticket: Uuid,
    request: Value,
    delivered: bool,
    claimed: bool,
    bytes: usize,
}

// Origins are canonicalized once at the host boundary. A malformed
// restriction must never become a credential usable by every origin.
#[derive(Clone)]
struct Credentials {
    engine: super::Engine,
    entries: Arc<[Login]>,
}

pub(super) struct Login {
    pub origin: Option<String>,
    pub username: String,
    pub password: String,
    pub proxy: bool,
    pub always: bool,
}

impl Login {
    pub fn parse(options: &Value) -> Result<Vec<Self>> {
        if options.is_null() {
            return Ok(Vec::new());
        }
        let items = options
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_else(|| std::slice::from_ref(options));
        ensure!(items.len() <= 256, "too many HTTP credentials");
        items
            .iter()
            .map(|c| {
                let scope = c
                    .get("origin")
                    .map(|v| {
                        let url = origin(v.as_str().context("expected HTTP credential origin")?)?;
                        ensure!(
                            url.path() == "/" && url.query().is_none() && url.fragment().is_none(),
                            "an HTTP credential origin cannot include a path, query or fragment"
                        );
                        Ok::<_, anyhow::Error>(url.origin().ascii_serialization())
                    })
                    .transpose()?;
                ensure!(
                    c.get("proxy").is_none_or(Value::is_boolean),
                    "invalid proxy selection"
                );
                ensure!(
                    c.get("send")
                        .is_none_or(|v| v == "always" || v == "unauthorized"),
                    "invalid HTTP credentials send option"
                );
                Ok(Self {
                    origin: scope,
                    username: text(c, "username")?.to_owned(),
                    password: text(c, "password")?.to_owned(),
                    proxy: c["proxy"] == true,
                    always: c["send"] == "always",
                })
            })
            .collect()
    }
    fn value(&self) -> Value {
        let mut entry = json!({"username":self.username,"password":self.password});
        if let Some(origin) = &self.origin {
            entry["origin"] = json!(origin);
        }
        entry
    }
}

struct Rule {
    wide: bool,
    channel: bool,
    handler: Option<Uuid>,
    predicate: bool,
    recording: Option<(Uuid, Uuid)>,
    archive: Option<Archive>,
    id: Uuid,
    source: Value,
    pattern: Regex,
    resource: Option<String>,
    method: Option<String>,
    hits: AtomicU64,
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
pub(super) struct Archive {
    entries: BTreeMap<(String, String), Vec<Recorded>>,
    fallback: bool,
}
enum Replay<'a> {
    Response(&'a Recorded),
    Redirect(&'a str),
}
struct Recorded {
    body: Option<Vec<u8>>,
    headers: Vec<Value>,
    response: Option<Value>,
    redirect: Option<String>,
}

// Multipart boundaries are generated for each submission. Compare all
// other bytes, including binary fields, with the literal delimiter
// removed only at MIME boundary lines.
fn boundary(value: &str) -> Option<&[u8]> {
    let mut parts = value.split(';');
    if !parts
        .next()?
        .trim()
        .eq_ignore_ascii_case("multipart/form-data")
    {
        return None;
    }
    let raw = parts.find_map(|part| {
        let (key, value) = part.trim().split_once('=')?;
        key.eq_ignore_ascii_case("boundary")
            .then(|| value.trim().trim_matches('"'))
    })?;
    (!raw.is_empty() && raw.len() <= 70).then_some(raw.as_bytes())
}

fn multipart<'a>(body: &'a [u8], delimiter: &'a [u8]) -> impl Iterator<Item = &'a [u8]> {
    body.split_inclusive(|v| *v == b'\n').map(move |line| {
        line.strip_prefix(b"--")
            .and_then(|s| s.strip_prefix(delimiter))
            .filter(|tail| matches!(*tail, b"\r\n" | b"\n" | b"--" | b"--\r\n" | b"--\n"))
            .unwrap_or(line)
    })
}

impl Recorded {
    fn field(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|v| v["name"].as_str().unwrap().eq_ignore_ascii_case(name))?["value"]
            .as_str()
    }

    fn matches(&self, body: Option<&[u8]>, delimiter: Option<&[u8]>) -> bool {
        let saved = self.body.as_deref();
        if saved == body {
            return true;
        }
        if let (Some(left), Some(right), Some(a), Some(b)) = (
            saved,
            body,
            self.field("content-type").and_then(boundary),
            delimiter,
        ) {
            return multipart(left, a).eq(multipart(right, b));
        }
        false
    }
}

impl Archive {
    pub(super) fn parse(value: &Value, fallback: bool) -> Result<Self> {
        let mut entries: BTreeMap<(String, String), Vec<Recorded>> = BTreeMap::new();
        let rows = match value["log"]["entries"].as_array() {
            Some(rows) => rows.as_slice(),
            None if fallback && value["log"].is_object() => &[],
            None => bail!("expected a HAR log with entries"),
        };
        ensure!(rows.len() <= 10000, "archive has too many entries");
        for entry in rows {
            let req = &entry["request"];
            let res = &entry["response"];
            let mut u = origin(text(req, "url")?)?;
            u.set_fragment(None);
            let key = (text(req, "method")?.to_owned(), u.to_string());
            let status = res["status"]
                .as_u64()
                .context("HAR response missing status")?;
            let content = &res["content"];
            ensure!(
                content.get("_file").is_none() && content.get("_sha1").is_none(),
                "provide a HAR with embedded content"
            );
            let mut redirect = None;
            let result = if status == 0 {
                None
            } else {
                ensure!((100..600).contains(&status), "invalid HAR response status");
                let mut fields = headers(&res["headers"])?;
                if matches!(status, 301 | 302 | 303 | 307 | 308)
                    && let Some(location) = fields
                        .iter()
                        .find(|v| v["name"].as_str().unwrap().eq_ignore_ascii_case("location"))
                        .and_then(|v| v["value"].as_str())
                {
                    let mut target = u.join(location)?;
                    target.set_fragment(None);
                    redirect = Some(origin(target.as_str())?.to_string());
                }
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
                Some(fulfilled(status, fields, encoded))
            };
            let post = &req["postData"];
            ensure!(
                post.get("_file").is_none() && post.get("_sha1").is_none(),
                "unresolved HAR request attachment"
            );
            let body = post["text"]
                .as_str()
                .map(|text| {
                    if post["encoding"] == "base64" {
                        STANDARD.decode(text)
                    } else {
                        Ok(text.as_bytes().to_vec())
                    }
                })
                .transpose()?;
            entries.entry(key).or_default().push(Recorded {
                body,
                redirect,
                headers: headers(&req["headers"])?,
                response: result,
            });
        }
        Ok(Self { entries, fallback })
    }
    // A local language binding supplies the body as base64. Normalize
    // into the same form used for an intercepted native request so header
    // selection, multipart matching and redirect handling cannot diverge.
    pub(super) fn lookup(&self, p: &Value) -> Result<Value> {
        let mut url = origin(text(p, "url")?)?;
        url.set_fragment(None);
        let mut fields = json!({});
        for entry in headers(&p["headers"])? {
            fields[text(&entry, "name")?] = entry["value"].clone();
        }
        let query = json!({"request":{"url":url.as_str(),"method":text(p,"method")?,
            "headers":fields,"postDataBase64":p["postData"]},"restartNavigation":true,
            "resourceType":if p["isNavigationRequest"]==true {"Document"}else{"Other"}});
        Ok(match self.find(&query) {
            Some(Replay::Redirect(url)) => json!({"action":"redirect","redirectURL":url}),
            Some(Replay::Response(entry)) => match &entry.response {
                Some(row) => {
                    json!({"action":"fulfill","status":row["responseCode"],"headers":row["responseHeaders"],"body":row["body"]})
                }
                None => json!({"action":"fulfill","status":0,"headers":[],"body":""}),
            },
            None => json!({"action":"noentry"}),
        })
    }

    fn find(&self, p: &Value) -> Option<Replay<'_>> {
        let request = &p["request"];
        let mut key = (
            request["method"].as_str()?.to_owned(),
            request["url"].as_str()?.to_owned(),
        );
        let raw = super::network::post_bytes(request)
            .map(|v| STANDARD.decode(v))
            .transpose()
            .ok()?;
        let mut body = raw
            .as_deref()
            .or_else(|| request["postData"].as_str().map(str::as_bytes));
        let headers = request["headers"].as_object();
        let content_type = headers
            .and_then(|h| {
                h.iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            })
            .and_then(|(_, v)| v.as_str())
            .and_then(boundary);
        // CDP intercepts each document redirect. Other transports can
        // skip interception after a synthetic 3xx. Resolve their chains
        // here before restarting at the final document. Subresources
        // always use the final response directly.
        let mut navigation = None;
        for _ in 0..=20 {
            let best = self
                .entries
                .get(&key)?
                .iter()
                .filter(|r| r.matches(body, content_type))
                .min_by_key(|r| {
                    std::cmp::Reverse(
                        headers
                            .into_iter()
                            .flatten()
                            .filter(|(name, v)| r.field(name) == v.as_str())
                            .count(),
                    )
                })?;
            let Some(target) = &best.redirect else {
                return Some(match navigation {
                    Some(url) => Replay::Redirect(url),
                    None => Replay::Response(best),
                });
            };
            if p["resourceType"] == "Document" {
                if p["restartNavigation"] != true {
                    return Some(Replay::Response(best));
                }
                navigation = Some(target.as_str());
            }
            let status = best.response.as_ref()?["responseCode"].as_u64()?;
            if (matches!(status, 301 | 302) && key.0 == "POST")
                || (status == 303 && key.0 != "HEAD")
            {
                key.0 = "GET".into();
                body = None;
            }
            key.1.clone_from(target);
        }
        None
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

// Chromium rejects a status it cannot name unless a reason is supplied.
// Use the same reason for a direct mock, an API response and HAR replay.
fn fulfilled(status: u64, fields: Vec<Value>, body: String) -> Value {
    let phrase = hyper::StatusCode::from_u16(status as u16)
        .ok()
        .and_then(|s| s.canonical_reason())
        .unwrap_or("Unknown");
    json!({"responseCode":status,"responsePhrase":phrase,"responseHeaders":fields,"body":body})
}

// A URL override only changes the upstream server. A navigation
// redirect must change the committed URL, history and document base.
// The channel and inspector transports both restart the target frame.
// Chromium CDP can follow the synthetic 303 and intercept its next GET.
fn redirect_navigation(req: &Value, url: &str) -> (&'static str, Value) {
    if req["restartNavigation"] == true {
        let mut params = json!({"url":url,"frameId":req["frameId"],"loaderId":req["loaderId"]});
        if let Some((_, referer)) = req["request"]["headers"].as_object().and_then(|headers| {
            headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case("referer"))
        }) {
            params["referrer"] = referer.clone();
        }
        return ("redirectNavigationRequest", params);
    }
    let headers = vec![
        json!({"name":"Location","value":url}),
        json!({"name":"Cache-Control","value":"no-store"}),
    ];
    (
        "Fetch.fulfillRequest",
        fulfilled(303, headers, String::new()),
    )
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

// A Playwright continue supplies a complete replacement for editable
// fields. Keep browser-managed fields, including the cookie jar and
// security metadata, on the original request.
fn protected(header: &Value) -> bool {
    let name = header["name"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match name.as_str() {
        "accept-charset"
        | "accept-encoding"
        | "access-control-request-headers"
        | "access-control-request-method"
        | "connection"
        | "content-length"
        | "cookie"
        | "date"
        | "dnt"
        | "expect"
        | "host"
        | "keep-alive"
        | "origin"
        | "referer"
        | "set-cookie"
        | "te"
        | "trailer"
        | "transfer-encoding"
        | "upgrade"
        | "via" => true,
        "x-http-method" | "x-http-method-override" | "x-method-override" => {
            header["value"].as_str().is_some_and(|v| {
                v.split(',').any(|part| {
                    matches!(
                        part.trim().to_ascii_uppercase().as_str(),
                        "CONNECT" | "TRACE" | "TRACK"
                    )
                })
            })
        }
        _ => name.starts_with("sec-") || name.starts_with("proxy-"),
    }
}

pub(super) fn origin(s: &str) -> Result<Url> {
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
        let post_data = match (p.get("postData"), p.get("postDataBase64")) {
            (Some(_), Some(_)) => bail!("choose a single request body"),
            (Some(data), None) => Some(
                STANDARD.encode(
                    data.as_str()
                        .context("expected text or bytes for postData")?,
                ),
            ),
            (None, Some(data)) => {
                let raw = data.as_str().context("expected encoded request body")?;
                STANDARD.decode(raw).context("invalid request body")?;
                Some(raw.to_owned())
            }
            (None, None) => None,
        };
        let archive = if p["action"] == "route-from-har" {
            ensure!(
                p.get("notFound")
                    .is_none_or(|v| v == "fallback" || v == "abort"),
                "expected notFound abort or fallback"
            );
            Some(Archive::parse(&p["har"], p["notFound"] == "fallback")?)
        } else {
            None
        };
        let source = if archive.is_some() && p.get("pattern").is_none() {
            p.get("url").cloned().unwrap_or_else(|| json!("**/*"))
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
            Some(fulfilled(status, response_headers, body))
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
            recording: if p["action"] == "record-har-route" {
                Some((
                    Uuid::parse_str(text(p, "identifier")?)?,
                    super::callbacks::run_id(p)?,
                ))
            } else {
                None
            },
            predicate: p["handler"] == true && p["urlPredicate"] == true,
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
            hits: AtomicU64::new(0),
            wide: p["contextWide"] == true,
            channel: p["action"] == "channel-routes",
            limit,
            response,
            reason,
            headers: fields,
            removed,
            cors,
            upstream,
            post_data,
            override_method,
            bytes: p.to_string().len(),
        })
    }

    fn matches(&self, p: &Value) -> bool {
        self.hits.load(Ordering::Relaxed) < self.limit
            && self
                .archive
                .as_ref()
                .is_none_or(|a| !a.fallback || a.find(p).is_some())
            && self.pattern.is_match(
                p["originalUrl"]
                    .as_str()
                    .filter(|_| self.archive.is_none() && self.recording.is_none())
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
        let hits = self.hits.load(Ordering::Relaxed);
        let mode = if self.recording.is_some() {
            "har-update"
        } else if self.handler.is_some() {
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
        json!({"id":self.id.to_string(),"pattern":self.source,"resourceType":self.resource,"method":self.method,"hits":hits,"contextWide":self.wide,"mode":mode,
            "remaining":(self.limit!=u64::MAX).then_some(self.limit-hits)})
    }

    fn decision(&self, p: &Value) -> (&'static str, Value) {
        if let Some(archive) = &self.archive {
            return match archive.find(p) {
                Some(Replay::Redirect(url)) => redirect_navigation(p, url),
                Some(Replay::Response(Recorded {
                    response: Some(response),
                    ..
                })) => ("Fetch.fulfillRequest", response.clone()),
                _ => ("Fetch.failRequest", json!({"errorReason":"Failed"})),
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
    fn inherit_edits(p: &Value, args: &mut Value) {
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

    pub fn owns(&self, ticket: Uuid, run: Uuid) -> bool {
        self.paused
            .iter()
            .any(|p| p.ticket == ticket && p.run == run)
    }

    // A script predicate uses a broad native filter. Only the owning
    // script can reserve a hit once its predicate has accepted the URL.
    // Requests that arrived together can all be paused before any of
    // their predicates complete, including across pages in one context.
    pub fn claim(&mut self, ticket: Uuid, run: Uuid) -> Result<Value> {
        let item = self
            .paused
            .iter_mut()
            .find(|item| item.ticket == ticket && item.run == run && item.delivered)
            .context("request expired or belongs to another script")?;
        ensure!(!item.claimed, "request was already matched");
        item.claimed = true;
        let Some(rule) = self.rules.iter().find(|r| r.id == item.rule) else {
            return Ok(json!(false));
        };
        ensure!(rule.predicate, "expected a URL predicate");
        let claimed = rule
            .hits
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |hits| {
                (hits < rule.limit).then(|| hits + 1)
            });
        Ok(json!(claimed.is_ok()))
    }

    // A channel may dispose a Route before a handler replies, for
    // example when its frame detached. Never revive the old ticket.
    pub fn retire(&mut self, id: &str) {
        self.paused.retain(|p| p.request["requestId"] != id);
    }

    pub fn take_channel(
        &mut self,
        run: Uuid,
        tab: &str,
        session: &str,
        traffic: &mut super::network::Traffic,
    ) -> Option<Value> {
        let item = self
            .paused
            .iter_mut()
            .find(|p| p.run == run && !p.delivered)?;
        item.delivered = true;
        let mut request = traffic.intercepted(session, &item.request);
        // A previous controlling peer may have changed this request.
        // The journal index still names the same transfer.
        let req = &item.request["request"];
        if item.request.get("overrides").is_some() {
            request["url"] = req["url"].clone();
            request["method"] = req["method"].clone();
            request["requestHeaders"] = req["headers"].clone();
            request["requestBody"] = req["postData"].clone();
            request["requestBodyBase64"] = json!(super::network::post_bytes(req));
        }
        Some(json!({"tab":tab,"ticket":item.ticket.to_string(),"wide":item.wide,"request":request}))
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
            "requestHeaders":req["headers"],"requestBody":req["postData"],"requestBodyBase64":super::network::post_bytes(req),"resourceType":item.request["resourceType"]}}),
        )
    }

    pub fn release(&mut self, session: &str, run: Option<Uuid>) -> Vec<Effect> {
        let active = self.active();
        let mut effects = vec![];
        self.rules.retain(|r| {
            r.handler
                .or_else(|| r.recording.map(|(_, owner)| owner))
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
        self.disable_if_idle(session, active, &mut effects);
        effects
    }

    // A recording can finish before the rest of its script. Keep later
    // page rules, other recordings and pending handler tickets intact.
    pub fn forget_har(&mut self, session: &str, id: Uuid) -> Vec<Effect> {
        let mut effects = Vec::new();
        let active = self.active();
        self.rules
            .retain(|rule| rule.recording.is_none_or(|(key, _)| key != id));
        self.disable_if_idle(session, active, &mut effects);
        effects
    }

    fn disable_if_idle(&self, session: &str, active: bool, effects: &mut Vec<Effect>) {
        if active && !session.is_empty() && !self.active() {
            effects.push((session.into(), "Fetch.disable", json!({})));
            effects.push((
                session.into(),
                "Network.setCacheDisabled",
                json!({"cacheDisabled":false}),
            ));
        }
    }

    // Validate the entire decision before consuming the ticket. A malformed
    // fulfillment can still be corrected or aborted by its owning handler.
    pub fn answer(&mut self, session: &str, p: &Value) -> Result<(Value, Option<Effect>)> {
        let run = super::callbacks::run_id(p)?;
        let ticket = Uuid::parse_str(text(p, "ticket")?)?;
        let at = self
            .paused
            .iter()
            .position(|it| it.delivered && it.run == run && it.ticket == ticket)
            .context("request was already handled or belongs to another run")?;
        let decision = text(p, "decision")?;
        // A URL predicate runs in the interpreter, but the archive and
        // the network ticket stay in Rust. Resume exactly this rule, or
        // continue from its predecessor when the predicate declined.
        if matches!(decision, "har-accept" | "har-skip") {
            let before = self
                .rules
                .iter()
                .position(|r| r.id == self.paused[at].rule)
                .context("HAR route was removed")?;
            let rule = &self.rules[before];
            ensure!(
                rule.recording.is_some() || rule.archive.is_some(),
                "expected a HAR predicate"
            );
            let item = self.paused.remove(at);
            let network = item.request["networkId"].clone();
            if decision == "har-accept" {
                if let Some((id, _)) = rule.recording {
                    if let Some(native) = network.as_str() {
                        self.observed.push((
                            id,
                            native.to_owned(),
                            item.request["overrides"].clone(),
                        ));
                    }
                } else {
                    let (method, mut args) = rule.decision(&item.request);
                    args["requestId"] = item.request["requestId"].clone();
                    return Ok((network, Some((session.into(), method, args))));
                }
            }
            return Ok((network, self.dispatch(session, &item.request, before)));
        }
        if decision == "redirect-navigation" {
            let req = &self.paused[at].request;
            ensure!(
                req["resourceType"] == "Document",
                "expected a navigation request"
            );
            let target = origin(text(&p["options"], "url")?)?;
            let (method, mut args) = redirect_navigation(req, target.as_str());
            let item = self.paused.remove(at);
            args["requestId"] = item.request["requestId"].clone();
            return Ok((
                item.request["networkId"].clone(),
                Some((session.into(), method, args)),
            ));
        }
        let mut options = p["options"].clone();
        ensure!(options.is_object(), "invalid route options");
        options["pattern"] = json!("**/*");
        match decision {
            "abort" => options["abort"] = options.get("errorCode").cloned().unwrap_or(json!(true)),
            "fulfill" => {
                ensure!(
                    options.get("path").is_none(),
                    "response paths require authorized host file access"
                );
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
        let replacement = if self.paused[at].channel
            && matches!(decision, "continue" | "fallback")
            && options.get("headers").is_some()
        {
            let mut fields = super::network::pairs(&self.paused[at].request["request"]["headers"]);
            fields.retain(protected);
            fields.extend(rule.headers.iter().filter(|h| !protected(h)).cloned());
            Some(Value::Array(fields))
        } else {
            None
        };
        let item = self.paused.remove(at);
        let id = item.request["requestId"].clone();
        let network = item.request["networkId"].clone();
        let (method, mut args) = rule.decision(&item.request);
        if let Some(headers) = replacement {
            args["headers"] = headers;
        }
        if method == "Fetch.continueRequest" {
            Self::inherit_edits(&item.request, &mut args)
        }
        if decision == "fallback" {
            let before = self
                .rules
                .iter()
                .position(|r| r.id == item.rule)
                .unwrap_or(if item.channel { self.rules.len() } else { 0 });
            // Apply fallback edits first. A URL or body replacement can
            // turn a previous HAR miss into a match for the next rule.
            if before != 0 {
                let mut next = item.request;
                if item.channel {
                    // The official page handler already tried the same
                    // peer's context rules. Never loop back through them,
                    // even if a handler changed patterns while pending.
                    if !next["visitedPeers"].is_array() {
                        next["visitedPeers"] = json!([]);
                    }
                    next["visitedPeers"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!(run.to_string()));
                }
                if next.get("originalUrl").is_none() {
                    next["originalUrl"] = next["request"]["url"].clone()
                }
                for key in ["url", "method"] {
                    if let Some(v) = options.get(key) {
                        next["request"][key] = v.clone();
                    }
                }
                // The protocol carries a base64 string. Preserve the
                // exact bytes for matching and fetching, and expose a
                // separate UTF-8 view for postData().
                if let Some(encoded) = &rule.post_data {
                    let bytes = STANDARD.decode(encoded)?;
                    next["request"]["postData"] = json!(String::from_utf8_lossy(&bytes));
                    next["request"]["postDataBase64"] = json!(encoded);
                    next["request"]["postDataEntries"] = Value::Null;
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
        if decision == "fallback" && item.request["isFallback"] == true {
            args["isFallback"] = json!(true);
        }
        args["requestId"] = id;
        Ok((network, self.finish(session, &item.request, method, args)))
    }

    // Apply the same terminal transport after static rules and after
    // any number of asynchronous route fallbacks and header edits.
    fn finish(
        &mut self,
        session: &str,
        p: &Value,
        method: &'static str,
        args: Value,
    ) -> Option<Effect> {
        // A mock, script, or fallback can change the destination after
        // the original check. Test the effective URL before resuming.
        if method == "Fetch.continueRequest"
            && let Some(url) = args["url"].as_str()
            && self
                .origin_policy
                .as_ref()
                .is_some_and(|rule| rule.blocks(url))
        {
            if let Some(id) = args["requestId"].as_str() {
                self.cors.remove(id);
            }
            return Some((
                session.into(),
                "Fetch.failRequest",
                json!({"requestId":args["requestId"],"errorReason":"BlockedByClient"}),
            ));
        }
        if method == "Fetch.continueRequest" && self.certificates.endpoint.is_some() {
            let creds = self.api_credentials();
            return self
                .certificates
                .dispatch(session, p, args, creds, &mut self.cors);
        }
        Some((session.into(), method, args))
    }

    pub fn active(&self) -> bool {
        self.origin_policy.is_some()
            || self.certificates.endpoint.is_some()
            || self.handles_challenges()
            || !self.rules.is_empty()
            || !self.paused.is_empty()
    }
    pub fn enable(&self) -> Value {
        json!({"patterns":[{"urlPattern":"*","requestStage":"Request"}],"handleAuthRequests":self.handles_challenges()})
    }

    pub fn handle(&mut self, session: &str, method: &str, p: &Value) -> Option<Effect> {
        let id = p["requestId"].as_str().unwrap_or_default();
        let (command, mut args) = if method == "Fetch.authRequired" {
            let challenge = &p["authChallenge"];
            if self.attempted.len() >= 1024 {
                self.attempted.clear();
            }
            let is_proxy = challenge["source"] == "Proxy";
            let credentials = self
                .credentials()
                .and_then(|set| {
                    set.entries.iter().find(|c| {
                        c.proxy == is_proxy
                            && c.origin.as_ref().is_none_or(|v| challenge["origin"] == *v)
                    })
                })
                .map(|c| json!({"username":c.username,"password":c.password}))
                .or_else(|| {
                    if !is_proxy {
                        return None;
                    }
                    let (_, proxy) = self.proxy.as_ref()?;
                    let expected = Url::parse(&proxy.server).ok()?;
                    let actual = Url::parse(challenge["origin"].as_str()?).ok()?;
                    (actual.origin() == expected.origin())
                        .then(|| proxy.auth())
                        .flatten()
                });
            let reply = if let Some(mut value) = credentials
                && self.attempted.insert((id.into(), is_proxy))
            {
                value["response"] = json!("ProvideCredentials");
                value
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

    pub fn record_hits(&mut self, session: &str, hars: &mut super::network::har::Recordings) {
        for (id, native, edits) in self.observed.drain(..) {
            hars.reached(id, session, native, edits);
        }
    }

    // Remote requests use local object IDs instead of protocol network
    // IDs. Transfer the hits before sending the matching continuation.
    pub(super) fn take_hits(&mut self) -> Vec<(Uuid, String, Value)> {
        std::mem::take(&mut self.observed)
    }

    fn dispatch(&mut self, session: &str, p: &Value, before: usize) -> Option<Effect> {
        let id = p["requestId"].as_str().unwrap_or_default();
        if self.origin_policy.as_ref().is_some_and(|rule| {
            p["request"]["url"]
                .as_str()
                .is_none_or(|url| rule.blocks(url))
        }) {
            return Some((
                session.into(),
                "Fetch.failRequest",
                json!({"requestId":id,"errorReason":"BlockedByClient"}),
            ));
        }
        // A HAR update is a pass-through route. A higher-priority
        // handler may have consumed the request without reaching it.
        // Lower rules may still fulfill the request or change its URL.
        let rule = self.rules[..before]
            .iter()
            .rev()
            .filter(|r| {
                !r.channel
                    || !p["visitedPeers"].as_array().is_some_and(|peers| {
                        r.handler
                            .is_some_and(|run| peers.iter().any(|id| *id == run.to_string()))
                    })
            })
            .filter(|r| r.matches(p))
            .find(|r| {
                if r.handler.is_none()
                    && let Some((identifier, _)) = r.recording
                {
                    if let Some(native) = p["networkId"].as_str() {
                        self.observed
                            .push((identifier, native.into(), p["overrides"].clone()));
                        r.hits.fetch_add(1, Ordering::Relaxed);
                    }
                    return false;
                }
                true
            });
        let (command, mut args) = if let Some(rule) = rule {
            if !rule.predicate {
                rule.hits.fetch_add(1, Ordering::Relaxed);
            }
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
                    wide: rule.wide,
                    channel: rule.channel,
                    ticket: Uuid::new_v4(),
                    request: p.clone(),
                    delivered: false,
                    claimed: false,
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
        } else if p["isFallback"] == true {
            // On a shared server a miss must let the next controller
            // try its own rules. Explicit continue remains terminal.
            ("Fetch.continueRequest", json!({"isFallback":true}))
        } else {
            ("Fetch.continueRequest", json!({}))
        };
        if command == "Fetch.continueRequest" {
            Self::inherit_edits(p, &mut args)
        }
        args["requestId"] = json!(id);
        self.finish(session, p, command, args)
    }
}

impl Routes {
    /// A policy shares the immutable matching and response data. Counters
    /// belong to the rule, while tickets and authentication attempts always
    /// belong to a specific target.
    pub fn inherit(&mut self, from: &Self) {
        self.rules.retain(|r| !r.wide);
        self.rules.splice(0..0, from.rules.iter().cloned());
        self.certificates
            .endpoint
            .clone_from(&from.certificates.endpoint);
        self.inherited_credentials.clone_from(&from.credentials);
        self.proxy.clone_from(&from.proxy);
    }

    // Only Chromium answers individual Fetch challenges. The other
    // engines have native credential stores separate from HTTP routing.
    fn handles_challenges(&self) -> bool {
        self.credentials().is_some_and(|c| !c.engine.inspector())
            || self
                .proxy
                .as_ref()
                .is_some_and(|(engine, p)| !engine.inspector() && p.username.is_some())
    }

    fn servers(&self) -> impl Iterator<Item = &Login> {
        self.credentials()
            .into_iter()
            .flat_map(|c| c.entries.iter())
            .filter(|e| !e.proxy)
    }

    pub fn api_credentials(&self) -> Value {
        Value::Array(
            self.servers()
                .map(|c| {
                    let mut value = c.value();
                    if c.always {
                        value["send"] = json!("always")
                    }
                    value
                })
                .collect(),
        )
    }

    // WebKit authenticates the page proxy, including its first request
    // and any new renderer created during cross-site navigation.
    pub fn webkit_auth(&self) -> Value {
        let mut options =
            json!({"credentials": self.servers().map(Login::value).collect::<Vec<_>>()});
        if let Some(c) = self
            .credentials()
            .and_then(|c| c.entries.iter().find(|e| e.proxy))
        {
            options["proxyCredentials"] = c.value()
        } else if let Some((_, proxy)) = &self.proxy
            && let Some(credentials) = proxy.auth()
        {
            options["proxyCredentials"] = credentials
        }
        options
    }

    pub fn needs_webkit_auth(&self) -> bool {
        self.credentials()
            .is_some_and(|c| c.engine == super::Engine::WebKit)
            || self
                .proxy
                .as_ref()
                .is_some_and(|(engine, p)| *engine == super::Engine::WebKit && p.username.is_some())
    }

    fn credentials(&self) -> Option<&Credentials> {
        self.credentials
            .as_ref()
            .or(self.inherited_credentials.as_ref())
    }

    pub fn list(&self) -> Value {
        json!(self.rules.iter().map(|r| r.describe()).collect::<Vec<_>>())
    }

    // Only rules registered directly on this scope require a wire
    // subscription. Inherited rules share their counters and are
    // already subscribed on the enclosing context.
    pub fn subscribed(&self, wide: bool) -> bool {
        self.rules.iter().any(|r| r.wide == wide)
    }

    pub fn configure(&mut self, action: &str, p: &Value) -> Result<Value> {
        let rule = matches!(action, "route" | "route-from-har")
            .then(|| Rule::parse(p))
            .transpose()?
            .map(Arc::new);
        self.change(action, p, rule, None)
    }

    fn change(
        &mut self,
        action: &str,
        p: &Value,
        rule: Option<Arc<Rule>>,
        credentials: Option<Credentials>,
    ) -> Result<Value> {
        match action {
            "route" | "route-from-har" | "channel-routes" => {
                // Channel pattern updates replace exactly one scope in
                // one connection. Validate before mutating the old rule.
                let existing = if action == "channel-routes" {
                    let run = super::callbacks::run_id(p)?;
                    self.rules.iter().position(|r| {
                        r.channel && r.handler == Some(run) && r.wide == (p["contextWide"] == true)
                    })
                } else {
                    None
                };
                let Some(r) = rule else {
                    if let Some(i) = existing {
                        self.rules.remove(i);
                    }
                    return Ok(Value::Null);
                };
                ensure!(
                    (existing.is_some() || self.rules.len() < 256)
                        && self
                            .rules
                            .iter()
                            .enumerate()
                            .filter(|(i, _)| Some(*i) != existing)
                            .map(|(_, r)| r.bytes)
                            .sum::<usize>()
                            + r.bytes
                            <= 32 << 20,
                    "route budget exceeded"
                );
                let result = r.describe();
                if let Some(i) = existing {
                    self.rules[i] = r;
                } else {
                    self.rules.push(r);
                }
                Ok(result)
            }
            "unroute" => {
                let old = self.rules.len();
                self.rules.retain(|r| {
                    r.channel
                        || r.wide != (p["contextWide"] == true)
                        || p.get("pattern")
                            .is_some_and(|v| r.predicate || *v != r.source)
                        || p.get("id").is_some_and(|id| *id != r.id.to_string())
                });
                Ok(json!({"removed":old-self.rules.len()}))
            }
            "set-http-credentials" => {
                self.credentials = credentials;
                self.attempted.clear();
                Ok(Value::Null)
            }
            _ => bail!("invalid route change"),
        }
    }
}

impl super::events::State {
    // A disconnected peer no longer participates in routing a borrowed
    // page. Let the remaining owners decide pending requests, exactly as
    // if that peer had fallen back. Private pages and cancelled local
    // scripts use the normal abort path.
    pub fn detach_routes(&mut self, run: Uuid, cleanup: &mut Vec<Effect>) -> bool {
        let mut wake = false;
        for target in &mut self.targets {
            if self.guest_contexts.contains(&target.info.context) {
                continue;
            }
            let routes = &mut target.routes;
            let tickets = routes
                .paused
                .iter_mut()
                .filter(|item| item.run == run && item.channel)
                .map(|item| {
                    item.delivered = true;
                    item.ticket
                })
                .collect::<Vec<_>>();
            for ticket in tickets {
                let params = json!({"_script":run.to_string(),"ticket":ticket.to_string(),"decision":"fallback","options":{}});
                if let Ok((network, effect)) = routes.answer(&target.session, &params) {
                    routes.record_hits(&target.session, &mut self.hars);
                    if let Some(effect) = effect {
                        if effect.1 == "Fetch.fulfillRequest" {
                            self.traffic
                                .synthetic(&target.session, &network, &effect.2["body"]);
                        }
                        cleanup.push(effect);
                    } else {
                        wake = true;
                    }
                    routes.disable_if_idle(&target.session, true, cleanup);
                }
            }
        }
        wake
    }
}

impl super::Browser {
    pub(super) async fn routing(&self, tab: &str, action: &str, p: &Value) -> Result<Value> {
        let wire = &self.wire;
        if action == "route-answer" {
            let ticket = Uuid::parse_str(text(p, "ticket")?)?;
            let run = super::callbacks::run_id(p)?;
            let (reply, effect, idle) = wire.state(|s| -> Result<_> {
                let t = s
                    .targets
                    .iter_mut()
                    .find(|t| t.routes.owns(ticket, run))
                    .context("request was already handled or belongs to another run")?;
                if p["decision"] == "claim" {
                    return Ok((t.routes.claim(ticket, run)?, None, None));
                }
                let (network, effect) = t.routes.answer(&t.session, p)?;
                t.routes.record_hits(&t.session, &mut s.hars);
                if let Some((_, "Fetch.fulfillRequest", args)) = &effect {
                    s.traffic.synthetic(&t.session, &network, &args["body"]);
                }
                if let Some((_, "Fetch.continueRequest", args)) = &effect {
                    s.hars.continued(&t.session, &network, args);
                }
                Ok((
                    Value::Null,
                    effect,
                    (!t.routes.active()).then(|| t.session.clone()),
                ))
            })?;
            if !reply.is_null() {
                return Ok(reply);
            }
            let result = if let Some((session, method, args)) = effect {
                wire.call(&session, method, args).await.map(|_| ())
            } else {
                wire.wake();
                Ok(())
            };
            if let Some(sid) = idle {
                let mut effects = vec![];
                wire.state(|s| {
                    if let Some(t) = s.find(&sid) {
                        t.routes.disable_if_idle(&sid, true, &mut effects)
                    }
                });
                wire.release_all(effects);
            }
            result?;
            return Ok(Value::Null);
        }
        let wide = p["contextWide"] == true;
        ensure!(
            !wide || self.extension.is_none(),
            "context routes require a browser-wide connection"
        );
        let context = if wide {
            self.setting_context(tab, p)?
        } else {
            self.page(Some(tab))?.context_id()?
        };
        if action == "route-list" {
            return wire.state(|s| -> Result<_> {
                let routes = if wide {
                    &s.defaults.entry(context).or_default().routes
                } else {
                    &s.targets
                        .iter()
                        .find(|t| t.info.id == tab)
                        .context("page closed")?
                        .routes
                };
                Ok(routes.list())
            });
        }
        let rule = (matches!(action, "route" | "route-from-har")
            || (action == "channel-routes" && p.get("pattern").is_some()))
        .then(|| Rule::parse(p))
        .transpose()?
        .map(Arc::new);
        let added = rule.as_ref().map(|r| r.id);
        let engine = self.engine();
        let auth = action == "set-http-credentials";
        let credentials = if auth {
            ensure!(
                engine != super::Engine::Firefox || wide,
                "Firefox HTTP credentials require a browser context"
            );
            let entries = Login::parse(&p["credentials"])?;
            if engine.inspector() {
                let mut proxies = entries.iter().filter(|c| c.proxy);
                if let Some(proxy) = proxies.next() {
                    ensure!(
                        engine == super::Engine::WebKit
                            && proxy.origin.is_none()
                            && proxies.next().is_none(),
                        "unsupported proxy credential scope for this browser"
                    );
                }
            }
            (!entries.is_empty()).then(|| Credentials {
                engine,
                entries: entries.into(),
            })
        } else {
            None
        };
        // Apply rules to existing and future targets under the same lock.
        // This prevents a popup from missing the rule or consuming a fresh
        // count of its own. Page rules are always searched first.
        let (result, effects, previous) = wire.state(|s| -> Result<_> {
            let defaults = &mut s.defaults.entry(context.clone()).or_default().routes;
            let mut result = Value::Null;
            let mut previous = None;
            if wide {
                previous = defaults.credentials.clone();
                result = defaults.change(action, p, rule.clone(), credentials.clone())?;
            }
            let mut effects = Vec::new();
            if auth && engine == super::Engine::Firefox {
                let mut params = json!({"credentials": defaults.credentials().map(|_| defaults.servers().map(Login::value).collect::<Vec<_>>())});
                if !context.is_empty() {
                    params["browserContextId"] = json!(context);
                }
                effects.push((String::new(), "Inspector.auth", params));
            }
            for t in s.targets.iter_mut().filter(|t| {
                !t.storage_document
                    && if wide {
                        t.info.context == context
                            && matches!(t.info.kind.as_str(), "page" | "iframe" | "service_worker")
                    } else {
                        t.info.id == tab
                    }
            }) {
                let routes = &mut t.routes;
                let before = (routes.active(), routes.handles_challenges());
                if wide {
                    routes.inherit(defaults);
                    if action == "set-http-credentials" {
                        routes.attempted.clear();
                    }
                } else {
                    previous = routes.credentials.clone();
                    result = routes.change(action, p, rule.clone(), credentials.clone())?;
                }
                if auth && engine == super::Engine::WebKit {
                    effects.push((t.session.clone(), "Inspector.auth", routes.webkit_auth()));
                }
                let after = (routes.active(), routes.handles_challenges());
                if before == after {
                    continue;
                }
                let (method, params) = if after.0 {
                    ("Fetch.enable", routes.enable())
                } else {
                    ("Fetch.disable", json!({}))
                };
                effects.push((t.session.clone(), method, params));
                if before.0 != after.0 {
                    effects.push((
                        t.session.clone(),
                        "Network.setCacheDisabled",
                        json!({"cacheDisabled":after.0}),
                    ));
                }
            }
            Ok((result, effects, previous))
        })?;
        for (session, method, params) in effects {
            if let Err(e) = wire.call(&session, method, params).await {
                if !session.is_empty() && wide && wire.state(|s| s.find(&session).is_none()) {
                    continue;
                }
                wire.state(|s| {
                    let defaults = &mut s.defaults.entry(context.clone()).or_default().routes;
                    let undo = |routes: &mut Routes| {
                        if let Some(id) = added {
                            routes.rules.retain(|r| r.id != id)
                        }
                        if action == "set-http-credentials" {
                            routes.credentials.clone_from(&previous)
                        }
                    };
                    if wide {
                        undo(defaults)
                    }
                    for t in &mut s.targets {
                        if wide && t.info.context == context {
                            t.routes.inherit(defaults)
                        } else if !wide && t.info.id == tab {
                            undo(&mut t.routes)
                        }
                    }
                });
                return Err(e);
            }
        }
        Ok(result)
    }
}
