//! HTTP API clients use a bounded Rust transport. No script is evaluated
//! in a web origin, so a page cannot replace fetch, read API credentials,
//! or recursively intercept a request made by its own route callback.
pub(super) mod connection;
pub(super) mod headers;
pub(super) mod identity;
pub(super) mod page;

use super::{
    ApiTracing, Browser,
    actions::text,
    cookies::{self, Jar},
    route::origin,
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use connection::Connector;
use http_body_util::{BodyExt, Full};
use hyper::{
    HeaderMap, Method, Request, StatusCode,
    body::Bytes,
    header::{self, HeaderName, HeaderValue},
};
use hyper_util::{
    client::legacy::Client,
    rt::{TokioExecutor, TokioTimer},
};
use serde_json::{Value, json};
use std::{
    io::Read,
    sync::{Arc, Mutex},
    time::Duration,
};
use url::Url;
use uuid::Uuid;

pub(super) const MAX_BODY: usize = 16 << 20;
type Http = Client<Connector, Full<Bytes>>;
type CustomPool = (Arc<headers::Spellings>, Http);

fn build(connector: Connector) -> Http {
    Client::builder(TokioExecutor::new())
        .pool_timer(TokioTimer::new())
        .pool_idle_timeout(Duration::from_secs(30))
        .pool_max_idle_per_host(4)
        .retry_canceled_requests(false)
        .http1_writev(false)
        .build(connector)
}

pub(super) fn transport() -> Http {
    build(Connector::new())
}

#[derive(Clone)]
pub(super) struct Transport {
    connector: Connector,
    standard: Http,
    // Bound idle pools when a script supplies new field names on every
    // call. In-flight requests own a clone of the selected client.
    custom: Arc<Mutex<Option<CustomPool>>>,
}

impl Transport {
    fn new(connector: Connector) -> Self {
        Self {
            standard: build(connector.clone()),
            connector,
            custom: Default::default(),
        }
    }
    fn select(&self, names: &headers::Spellings) -> Http {
        if names.is_empty() {
            return self.standard.clone();
        }
        let mut last = self.custom.lock().unwrap();
        if let Some((used, client)) = &*last
            && &**used == names
        {
            return client.clone();
        }
        let mut connector = self.connector.clone();
        connector.names = names.clone().into();
        let client = build(connector.clone());
        *last = Some((connector.names, client.clone()));
        client
    }
}

/// A single HTTP request bound to a native or Playwright context.
/// Call with a URL, options and a shared trace. The returned future is
/// safe to move between threads, and cancellation releases its resources.
pub type PreparedFetch = Box<
    dyn for<'a> FnOnce(
            &'a str,
            &'a Value,
            &'a ApiTracing,
        ) -> futures_util::future::BoxFuture<'a, Result<ApiResponse>>
        + Send,
>;

/// A response owns its decompressed bytes. Repeated fields such as
/// Set-Cookie remain separate and in wire order.
#[derive(Debug)]
pub struct ApiResponse {
    pub url: Url,
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Alternating request and response lines, including redirects and
    /// authentication challenges. Only the HTTP method, origin, status
    /// and its standard reason phrase are included.
    pub fetch_log: Vec<String>,
    /// Remote peer and TLS details of the final response in a redirect chain.
    pub server_addr: Option<std::net::SocketAddr>,
    pub security_details: Option<Value>,
    /// Resource Timing fields in milliseconds. Missing connection phases
    /// are -1 for pooled connections.
    pub timing: Value,
}

// Retain at most one challenge and one reply per allowed redirect hop.
// Both transports use this representation so a custom status message,
// request path or header can never turn into a saved diagnostic line.
pub(super) fn log_exchange(log: &mut Vec<String>, method: &Method, url: &Url, status: StatusCode) {
    if log.len() >= 404
        || method.as_str().len() > 32
        || url.host_str().is_none_or(|h| h.len() > 255)
    {
        return;
    }
    log.push(format!("→ {method} {}", url.origin().ascii_serialization()));
    log.push(format!("← {status}"));
}

impl ApiResponse {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
    pub fn metadata(&self) -> Value {
        json!({"url":self.url.as_str(),"status":self.status,"statusText":self.status_text,
            "headers":self.headers.iter().map(|(name,value)|json!({"name":name,"value":value})).collect::<Vec<_>>(),
            "size":self.body.len(),"securityDetails":self.security_details,"timing":self.timing,
            "serverAddr":self.server_addr.map(|a|json!({"ipAddress":a.ip().to_string(),"port":a.port()}))})
    }
}

/// An independent API client with an isolated cookie jar. Create a new
/// client from storage state to start another copy of a login session.
/// No browser executable or resident service is needed.
pub struct ApiRequestContext {
    client: Transport,
    origin_policy: Option<super::OriginPolicy>,
    options: Value,
    base: Option<Url>,
    // Serialize only cookie reads and updates. DNS, handshakes and
    // response bodies can run concurrently on the shared HTTP pool.
    jar: Mutex<Jar>,
    origins: Value,
}

fn scalar(v: &Value) -> Result<String> {
    match v {
        Value::String(s) => Ok(s.clone()),
        Value::Bool(_) | Value::Number(_) => Ok(v.to_string()),
        _ => bail!("expected a string, number or boolean"),
    }
}

fn pairs(value: &Value) -> Result<String> {
    if let Some(raw) = value.as_str() {
        return Ok(raw.strip_prefix('?').unwrap_or(raw).to_owned());
    }
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in value.as_object().context("expected form fields")? {
        for field in v
            .as_array()
            .map(|a| a.as_slice())
            .unwrap_or(std::slice::from_ref(v))
        {
            query.append_pair(k, &scalar(field)?);
        }
    }
    Ok(query.finish())
}

pub(super) fn transport_header(name: &HeaderName) -> bool {
    matches!(
        *name,
        header::HOST
            | header::TRANSFER_ENCODING
            | header::UPGRADE
            | header::CONNECTION
            | header::PROXY_AUTHORIZATION
            | header::PROXY_AUTHENTICATE
            | header::TRAILER
    )
}
pub(super) fn fields(
    headers: &mut HeaderMap,
    names: &mut headers::Spellings,
    v: &Value,
) -> Result<()> {
    for h in super::route::headers(v)? {
        let raw = text(&h, "name")?;
        let name = HeaderName::from_bytes(raw.as_bytes())?;
        ensure!(
            !transport_header(&name),
            "unsupported transport header {name}"
        );
        if name != header::CONTENT_LENGTH && name != header::ACCEPT_ENCODING {
            if name.as_str() != raw {
                names.insert(name.to_string(), raw.into());
            } else {
                names.remove(name.as_str());
            }
            headers.insert(name, HeaderValue::from_str(text(&h, "value")?)?);
        }
    }
    Ok(())
}

// HTML multipart parameters escape line breaks and quotes inside the
// quoted value. Normalize isolated CR and LF first so none can start a
// second header. A backslash is ordinary data in this encoding.
fn quote(field: &str) -> Result<String> {
    ensure!(
        !field
            .chars()
            .any(|c| c.is_control() && c != '\r' && c != '\n'),
        "invalid multipart field"
    );
    Ok(field
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', "%0D%0A")
        .replace('"', "%22"))
}

pub(super) fn payload(options: &Value, headers: &mut HeaderMap) -> Result<Bytes> {
    let fields = ["data", "dataBase64", "jsonData", "form", "multipart"];
    ensure!(
        fields.iter().filter(|k| options.get(k).is_some()).count() <= 1,
        "choose one request body"
    );
    let (bytes, mime) = if let Some(data) = options.get("data") {
        if let Some(v) = data.as_str() {
            // Parameters do not change the media type. A prefix test
            // would also quote raw text intended for application/jsonp.
            let json = headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(';').next())
                .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"));
            let bytes = if json && serde_json::from_str::<Value>(v).is_err() {
                serde_json::to_vec(v)?
            } else {
                v.as_bytes().to_vec()
            };
            (bytes, "application/octet-stream".into())
        } else {
            (serde_json::to_vec(data)?, "application/json".into())
        }
    } else if let Some(data) = options.get("jsonData") {
        // Already serialized by the client. Preserve key order, numeric
        // spelling and quoted strings even for signed request bodies.
        let raw = data.as_str().context("expected JSON text")?;
        (raw.as_bytes().to_vec(), "application/json".into())
    } else if let Some(data) = options.get("dataBase64") {
        (
            STANDARD.decode(data.as_str().context("expected base64 data")?)?,
            "application/octet-stream".into(),
        )
    } else if let Some(form) = options.get("form") {
        (
            pairs(form)?.into_bytes(),
            "application/x-www-form-urlencoded".into(),
        )
    } else if let Some(parts) = options.get("multipart") {
        let boundary = format!("----CyberHand{}", Uuid::new_v4().simple());
        let mut bytes = Vec::new();
        // A list preserves the order of interleaved fields with the
        // same name. Object form remains convenient for a native caller.
        let entries: Vec<_> = if let Some(parts) = parts.as_array() {
            parts
                .iter()
                .map(|p| {
                    Ok((
                        text(p, "name")?,
                        p.get("value").context("missing multipart field")?,
                    ))
                })
                .collect::<Result<_>>()?
        } else {
            parts
                .as_object()
                .context("expected multipart fields")?
                .iter()
                .map(|(k, v)| (k.as_str(), v))
                .collect()
        };
        for (key, part) in entries {
            for value in part
                .as_array()
                .map(|v| v.as_slice())
                .unwrap_or(std::slice::from_ref(part))
            {
                bytes.extend_from_slice(
                    format!(
                        "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"",
                        quote(key)?
                    )
                    .as_bytes(),
                );
                if value.is_object() {
                    let name = quote(text(value, "name")?)?;
                    let mime = value["mimeType"]
                        .as_str()
                        .unwrap_or("application/octet-stream");
                    HeaderValue::from_str(mime)?;
                    bytes.extend_from_slice(
                        format!("; filename=\"{name}\"\r\nContent-Type: {mime}\r\n\r\n").as_bytes(),
                    );
                    bytes.extend_from_slice(&STANDARD.decode(text(value, "base64")?)?);
                } else {
                    bytes.extend_from_slice(b"\r\n\r\n");
                    bytes.extend_from_slice(scalar(value)?.as_bytes());
                }
                bytes.extend_from_slice(b"\r\n");
                ensure!(bytes.len() <= MAX_BODY, "multipart body too large");
            }
        }
        bytes.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        (bytes, format!("multipart/form-data; boundary={boundary}"))
    } else {
        return Ok(Bytes::new());
    };
    ensure!(bytes.len() <= MAX_BODY, "request body too large");
    headers
        .entry(header::CONTENT_TYPE)
        .or_insert(HeaderValue::from_str(&mime)?);
    Ok(bytes.into())
}

// Apply content codings in reverse order, checking every intermediate
// expansion. Keep decode work off the browser reader even for tiny input
// that expands to many MiB. The permit survives cancellation of a worker.
async fn decode(input: Vec<u8>, encoding: String) -> Result<Vec<u8>> {
    if input.is_empty() || encoding.is_empty() || encoding.eq_ignore_ascii_case("identity") {
        return Ok(input);
    }
    static DECODERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
    let permit = DECODERS.acquire().await?;
    tokio::task::spawn_blocking(move || {
        let _guard = permit;
        let mut data = input;
        for (i, name) in encoding.rsplit(',').enumerate() {
            ensure!(i < 4, "too many response content encodings");
            let name = name.trim().to_ascii_lowercase();
            let bytes = data.as_slice();
            let decoder: Box<dyn Read + '_> = match name.as_str() {
                "" | "identity" => continue,
                "gzip" | "x-gzip" => Box::new(flate2::read::MultiGzDecoder::new(bytes)),
                "deflate" => Box::new(flate2::read::ZlibDecoder::new(bytes)),
                "br" => {
                    use brotli_decompressor::{BrotliDecoderParameter, Decompressor};
                    let mut br = Decompressor::new(bytes, 16 << 10);
                    // HTTP Brotli uses the standard 24-bit window limit.
                    ensure!(
                        br.set_parameter(
                            BrotliDecoderParameter::BROTLI_DECODER_PARAM_LARGE_WINDOW,
                            0
                        ),
                        "cannot limit Brotli window"
                    );
                    Box::new(br)
                }
                _ => bail!("unsupported response content encoding"),
            };
            let mut out = Vec::new();
            decoder
                .take(MAX_BODY as u64 + 1)
                .read_to_end(&mut out)
                .with_context(|| format!("failed to decompress '{name}' encoding"))?;
            ensure!(out.len() <= MAX_BODY, "decoded API response too large");
            data = out;
        }
        Ok(data)
    })
    .await?
}

// Hyper can surface a reset before headers as an incomplete message
// or while a chunked body is arriving as an unexpected EOF. Only retry
// interrupted transport, never an invalid coding or an HTTP status.
async fn retry(error: &anyhow::Error, attempts: &mut u64, limit: u64) -> bool {
    if *attempts >= limit
        || !error.chain().any(|e| {
            e.downcast_ref::<std::io::Error>().is_some_and(|v| {
                matches!(
                    v.kind(),
                    std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::UnexpectedEof
                )
            }) || e
                .downcast_ref::<hyper::Error>()
                .is_some_and(hyper::Error::is_incomplete_message)
        })
    {
        return false;
    }
    *attempts += 1;
    tokio::time::sleep(Duration::from_millis(50 << (*attempts).min(5))).await;
    true
}

// Both transports validate the same HTTP method and encode query
// fields exactly once. Fragments never travel to the server.
pub(super) fn destination(raw: &str, options: &Value) -> Result<(Url, Method)> {
    let mut url = origin(raw)?;
    url.set_fragment(None);
    if let Some(params) = options.get("params") {
        let query = pairs(params)?;
        if !query.is_empty() {
            let q = url
                .query()
                .filter(|value| !value.is_empty())
                .map(|value| format!("{value}&{query}"))
                .unwrap_or(query);
            url.set_query(Some(&q));
        }
    }
    let method = Method::from_bytes(
        options["method"]
            .as_str()
            .unwrap_or("GET")
            .to_ascii_uppercase()
            .as_bytes(),
    )?;
    ensure!(
        !matches!(method, Method::CONNECT | Method::TRACE),
        "unsupported HTTP method"
    );
    Ok((url, method))
}

impl ApiRequestContext {
    /// Create an independent client. Inline clientCertificates entries
    /// contain an exact HTTPS origin with a base64 cert/key pair, PFX,
    /// a private CA bundle, or both an identity and its trusted roots.
    /// Trust is scoped to that origin and hostnames are always checked.
    /// No option causes the embedded library to open a private file.
    pub fn new(mut options: Value) -> Result<Self> {
        let identities = options
            .as_object_mut()
            .and_then(|obj| obj.remove("clientCertificates"))
            .map(|entries| identity::Certificates::parse(&entries))
            .transpose()?
            .unwrap_or_default();
        Self::with_identities(options, identities)
    }

    /// Equivalent to [Self::new] for asynchronous hosts. Password-protected
    /// identity imports use bounded workers instead of the event loop.
    pub async fn create(mut options: Value) -> Result<Self> {
        let identities = match options
            .as_object_mut()
            .and_then(|obj| obj.remove("clientCertificates"))
        {
            Some(entries) => identity::Certificates::load(entries).await?,
            None => Default::default(),
        };
        Self::with_identities(options, identities)
    }

    fn with_identities(options: Value, identities: identity::Certificates) -> Result<Self> {
        let base = options
            .get("baseURL")
            .map(|v| origin(v.as_str().context("invalid baseURL")?))
            .transpose()?;
        let proxy = options
            .get("proxy")
            .cloned()
            .map(serde_json::from_value)
            .transpose()?
            .map(Arc::new);
        let mut jar = Jar::default();
        let mut origins = json!([]);
        if let Some(state) = options.get("storageState") {
            jar.add(
                state["cookies"]
                    .as_array()
                    .context("expected cookie storage state")?,
            )?;
            if let Some(rows) = state.get("origins") {
                ensure!(rows.is_array(), "expected origins");
                origins = rows.clone()
            }
        }
        let mut connector = Connector::new().with_proxy(proxy);
        connector.identities = identities;
        Ok(Self {
            client: Transport::new(connector),
            origin_policy: None,
            options,
            base,
            jar: Mutex::new(jar),
            origins,
        })
    }
    /// Restrict the initial URL and every redirect for this request
    /// client. Per-call browser options cannot replace the host filter.
    pub fn with_origin_policy(mut self, policy: Option<super::OriginPolicy>) -> Self {
        self.origin_policy = policy;
        self
    }
    pub fn add_cookies(&self, cookies: &[Value]) -> Result<()> {
        self.jar.lock().unwrap().add(cookies)
    }
    /// Match all supplied name, domain and path predicates. Invalid
    /// regular expressions leave the entire cookie jar unchanged.
    pub fn clear_cookies(&self, filter: &Value) -> Result<()> {
        self.jar.lock().unwrap().clear(filter)
    }
    pub fn cookies(&self, query: &Value) -> Result<Vec<Value>> {
        self.jar.lock().unwrap().list(query)
    }
    pub fn storage_state(&self) -> Result<Value> {
        Ok(json!({"cookies":self.jar.lock().unwrap().list(&Value::Null)?,"origins":self.origins}))
    }
    /// Send an HTTP(S) request. The timeout covers DNS, headers, all
    /// redirects and the response body. An interrupted future owns no
    /// background retry loop.
    pub async fn fetch(&self, url: &str, options: &Value) -> Result<ApiResponse> {
        self.fetch_traced(url, options, &ApiTracing::default())
            .await
    }

    /// Send one API action and record every actual HTTP exchange in
    /// the supplied trace, including redirects and retries.
    pub async fn fetch_traced(
        &self,
        url: &str,
        options: &Value,
        tracing: &ApiTracing,
    ) -> Result<ApiResponse> {
        self.fetch_with(url, options, None, tracing).await
    }

    async fn fetch_with(
        &self,
        raw: &str,
        options: &Value,
        shared: Option<(&super::wire::Wire, &str)>,
        tracing: &ApiTracing,
    ) -> Result<ApiResponse> {
        let timeout = options
            .get("timeout")
            .or_else(|| self.options.get("timeout"))
            .map(|v| v.as_u64().context("expected timeout in milliseconds"))
            .transpose()?
            .unwrap_or(30000);
        let base = self.base.as_ref().map(|u| u.join(raw)).transpose()?;
        let url = base.as_ref().map(|u| u.as_str()).unwrap_or(raw);
        let mut call = tracing.begin(url, options, options.get("_site"));
        let result = {
            let task = Box::pin(self.send(url, options, shared, &mut call));
            if timeout == 0 {
                task.await
            } else {
                tokio::time::timeout(Duration::from_millis(timeout), task)
                    .await
                    .context("API request timed out")
                    .and_then(|r| r)
            }
        };
        call.end(result.as_ref().err().map(|e| e.to_string()));
        result
    }

    async fn send(
        &self,
        raw: &str,
        options: &Value,
        shared: Option<(&super::wire::Wire, &str)>,
        call: &mut super::trace::api::Call<'_>,
    ) -> Result<ApiResponse> {
        let (mut url, mut method) = destination(raw, options)?;
        let opt = |key: &str| options.get(key).unwrap_or(&self.options[key]);
        let number = |key: &str, default: u64| -> Result<u64> {
            let n = opt(key);
            if n.is_null() {
                Ok(default)
            } else {
                n.as_u64().with_context(|| format!("invalid {key}"))
            }
        };
        let redirects = number("maxRedirects", 20)?;
        let retries = number("maxRetries", 0)?;
        ensure!(
            redirects <= 100 && retries <= 20,
            "redirect or retry limit exceeded"
        );
        ensure!(
            opt("ignoreHTTPSErrors") != true,
            "HTTPS certificate checks are enabled for API requests"
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            header::USER_AGENT,
            HeaderValue::from_str(self.options["userAgent"].as_str().unwrap_or("CyberHand"))?,
        );
        headers.insert(header::ACCEPT, HeaderValue::from_static("*/*"));
        headers.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("gzip,deflate,br"),
        );
        let mut spellings = headers::Spellings::new();
        fields(
            &mut headers,
            &mut spellings,
            &self.options["extraHTTPHeaders"],
        )?;
        fields(&mut headers, &mut spellings, &options["headers"])?;
        let client = self.client.select(&spellings);
        let mut body = payload(options, &mut headers)?;
        let credentials = super::route::Login::parse(&self.options["httpCredentials"])?;
        let first_origin = url.origin();
        let mut auth_sent = false;
        let mut challenges = false;
        let mut hops = 0;
        let mut attempts = 0;
        let mut fetch_log = Vec::new();
        'request: loop {
            ensure!(
                self.origin_policy
                    .as_ref()
                    .is_none_or(|rule| rule.permits(&url)),
                "net::ERR_BLOCKED_BY_CLIENT (HTTP origin policy)"
            );
            let mut request = Request::builder()
                .method(method.clone())
                .uri(url.as_str())
                .body(Full::new(body.clone()))?;
            let fields = request.headers_mut();
            fields.clone_from(&headers);
            if !fields.contains_key(header::COOKIE) {
                let value = if let Some((wire, id)) = shared {
                    let mut args = json!({});
                    if !id.is_empty() {
                        args["browserContextId"] = json!(id)
                    }
                    let data = wire.call("", "Storage.getCookies", args).await?;
                    cookies::header(
                        data["cookies"]
                            .as_array()
                            .context("invalid browser cookies")?,
                        &url,
                    )
                } else {
                    self.jar.lock().unwrap().request_header(&url)
                };
                if !value.is_empty() {
                    fields.insert(header::COOKIE, HeaderValue::from_str(&value)?);
                }
            }
            // Re-select for every redirect. Unscoped API credentials can
            // only authenticate the initially requested origin.
            let current = url.origin();
            let credential = credentials.iter().find(|c| {
                !c.proxy
                    && match &c.origin {
                        Some(origin) => current.ascii_serialization() == *origin,
                        None => current == first_origin,
                    }
            });
            if let Some(c) = credential
                && !fields.contains_key(header::AUTHORIZATION)
                && (challenges || c.always)
            {
                let auth = STANDARD.encode(format!("{}:{}", c.username, c.password));
                fields.insert(
                    header::AUTHORIZATION,
                    HeaderValue::from_str(&format!("Basic {auth}"))?,
                );
                auth_sent = true;
            }
            let mut exchange = call.exchange(&url, &method, fields, &spellings, &body);
            let response = match client.request(request).await {
                Ok(r) => r,
                Err(error) => {
                    exchange.record(None, Some(&error.to_string()));
                    let err = anyhow::Error::new(error);
                    if retry(&err, &mut attempts, retries).await {
                        continue;
                    }
                    return Err(err.context("HTTP request failed"));
                }
            };
            let (status_text, metadata) = connection::metadata(&response);
            exchange.headers(&response, &status_text, &metadata);
            let status = response.status();
            log_exchange(&mut fetch_log, &method, &url, status);
            let fields = response.headers();
            let cookies = fields
                .get_all(header::SET_COOKIE)
                .iter()
                .filter_map(|v| cookies::from_header(&url, v.to_str().ok()?))
                .collect::<Vec<_>>();
            if !cookies.is_empty() {
                if let Some((wire, id)) = shared {
                    let mut args = json!({"cookies":cookies});
                    if !id.is_empty() {
                        args["browserContextId"] = json!(id)
                    }
                    wire.call("", "Storage.setCookies", args).await?;
                } else {
                    self.jar.lock().unwrap().add(&cookies)?
                }
            }
            if status == StatusCode::UNAUTHORIZED
                && credential.is_some()
                && !auth_sent
                && !headers.contains_key(header::AUTHORIZATION)
                && fields.get_all(header::WWW_AUTHENTICATE).iter().any(|v| {
                    v.to_str()
                        .is_ok_and(|s| s.to_ascii_lowercase().starts_with("basic"))
                })
            {
                exchange.record(None, None);
                challenges = true;
                continue;
            }
            if redirects > 0
                && matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
                && let Some(location) = fields.get(header::LOCATION)
            {
                exchange.record(None, None);
                ensure!(hops < redirects, "maximum API redirects exceeded");
                hops += 1;
                let mut next = origin(url.join(location.to_str()?)?.as_str())?;
                next.set_fragment(None);
                if next.origin() != url.origin() {
                    // A caller may use a custom header as a secret.
                    // Across origins only ordinary representation headers
                    // survive. Recompute cookies for the destination.
                    let mut safe = HeaderMap::new();
                    for key in [
                        header::ACCEPT,
                        header::ACCEPT_ENCODING,
                        header::ACCEPT_LANGUAGE,
                        header::USER_AGENT,
                        header::CONTENT_TYPE,
                    ] {
                        if let Some(value) = headers.get(&key) {
                            safe.insert(key, value.clone());
                        }
                    }
                    headers = safe;
                    challenges = false;
                    auth_sent = false;
                }
                if (matches!(status.as_u16(), 301 | 302) && method == Method::POST)
                    || (status.as_u16() == 303 && method != Method::HEAD)
                {
                    method = Method::GET;
                    body = Bytes::new();
                    headers.remove(header::CONTENT_TYPE);
                    headers.remove(header::CONTENT_ENCODING);
                }
                url = next;
                continue;
            }
            let encoding = fields
                .get_all(header::CONTENT_ENCODING)
                .iter()
                .map(|v| v.to_str())
                .collect::<Result<Vec<_>, _>>()?
                .join(",");
            let mut stream = response.into_body();
            let mut raw = Vec::new();
            while let Some(chunk) = stream.frame().await {
                let chunk = match chunk {
                    Ok(chunk) => chunk,
                    Err(error) => {
                        exchange.record(None, Some(&error.to_string()));
                        let err = anyhow::Error::new(error);
                        if retry(&err, &mut attempts, retries).await {
                            continue 'request;
                        }
                        return Err(err.context("HTTP response interrupted"));
                    }
                };
                if let Ok(data) = chunk.into_data() {
                    ensure!(
                        raw.len() + data.len() <= MAX_BODY,
                        "API response exceeds 16 MiB"
                    );
                    raw.extend_from_slice(&data);
                }
            }
            let encoded = raw.len();
            let body = match decode(raw, encoding).await {
                Ok(body) => body,
                Err(error) => {
                    exchange.record(None, Some(&error.to_string()));
                    return Err(error);
                }
            };
            exchange.record(Some((&body, encoded)), None);
            ensure!(
                opt("failOnStatusCode") != true || (200..400).contains(&status.as_u16()),
                "HTTP {status}"
            );
            let hop = &mut exchange.hop;
            return Ok(ApiResponse {
                server_addr: hop.addr,
                security_details: hop.security.take(),
                timing: hop.time.take(),
                url,
                status: status.as_u16(),
                status_text,
                headers: metadata,
                body,
                fetch_log,
            });
        }
    }
}

impl Browser {
    /// Share the native cookie store of one browser context. An extension
    /// only grants access to specific tabs, never browser-wide cookie data.
    pub async fn fetch(
        &self,
        tab: Option<&str>,
        context: Option<&str>,
        url: &str,
        options: &Value,
    ) -> Result<ApiResponse> {
        self.fetch_traced(tab, context, url, options, &ApiTracing::default())
            .await
    }

    /// Share cookies and transport with the browser, while the caller
    /// owns a separate trace for API traffic.
    pub async fn fetch_traced(
        &self,
        tab: Option<&str>,
        context: Option<&str>,
        url: &str,
        options: &Value,
        tracing: &ApiTracing,
    ) -> Result<ApiResponse> {
        self.prepare_fetch(tab, context)?(url, options, tracing).await
    }

    /// Bind a single request to the current native context before
    /// releasing a host's browser lock. The returned operation owns
    /// neither the browser nor a task. Dropping its future cancels the
    /// request, and changing the selected page cannot retarget it.
    pub fn prepare_fetch(&self, tab: Option<&str>, context: Option<&str>) -> Result<PreparedFetch> {
        ensure!(
            self.extension.is_none(),
            "API requests require a browser-wide context"
        );
        let id =
            self.setting_context(tab.unwrap_or(&self.selected), &json!({"context":context}))?;
        let (client, defaults, origin_policy) = self.wire.state(|s| {
            let defaults = s.defaults.entry(id.clone()).or_default();
            let mut options = defaults.request_options();
            if options["userAgent"].is_null() && !s.user_agent.is_empty() {
                options["userAgent"] = json!(s.user_agent);
            }
            (
                defaults
                    .http
                    .get_or_insert_with(|| {
                        let proxy = defaults.routes.proxy.as_ref().map(|(_, p)| p.clone());
                        Transport::new(Connector::new().with_proxy(proxy))
                    })
                    .clone(),
                options,
                s.origin_policy.clone(),
            )
        });
        let owner = self.wire.downgrade();
        Ok(Box::new(move |url, options, tracing| {
            Box::pin(async move {
                let wire = owner.upgrade().context("browser closed")?;
                let api = ApiRequestContext {
                    client,
                    origin_policy,
                    options: defaults,
                    base: None,
                    jar: Mutex::default(),
                    origins: json!([]),
                };
                api.fetch_with(url, options, Some((&wire, &id)), tracing)
                    .await
            })
        }))
    }
}
