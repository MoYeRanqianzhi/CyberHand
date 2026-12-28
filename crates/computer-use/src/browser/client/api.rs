//! The context's APIRequestContext runs at the remote end. It shares
//! cookies, proxy and browser context settings there. Only response data
//! crosses the wire, never a path or a script-selected remote identifier.
use super::{
    PlaywrightBrowser,
    commands::{self, fields},
    transport::{Release, Rpc},
};
use crate::browser::{
    ApiResponse, ApiTracing,
    actions::{duration, text},
    request::{self, headers::Spellings},
    route,
};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use hyper::{HeaderMap, Method, Response, StatusCode};
use serde_json::{Value, json};
use std::time::Duration;

// The peer may include cookies, credentials, full URLs and custom
// headers in this diagnostic stream. Parse only complete exchanges
// and rebuild their summaries before dropping the wire message.
fn fetch_log(reply: &Value) -> Vec<String> {
    let mut log = Vec::new();
    let mut request = None;
    for line in reply["log"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if let Some(raw) = line.strip_prefix("→ ") {
            request = raw.split_once(' ').and_then(|(method, url)| {
                Some((
                    Method::from_bytes(method.as_bytes()).ok()?,
                    route::origin(url).ok()?,
                ))
            });
        } else if let Some(raw) = line.strip_prefix("← ")
            && let Some((method, url)) = request.take()
            && let Some(status) = raw
                .split_ascii_whitespace()
                .next()
                .and_then(|s| StatusCode::from_bytes(s.as_bytes()).ok())
        {
            request::log_exchange(&mut log, &method, &url, status);
        }
    }
    log
}

/// An independent HTTP client hosted on the explicitly connected
/// Playwright server. It owns no page and shares no browser cookies.
/// The local object ID fixes its identity across remote GUID reuse.
pub struct PlaywrightApiRequestContext {
    rpc: Rpc,
    api: String,
    base: Option<url::Url>,
    timeout: Option<u64>,
    release: Release,
}

impl PlaywrightBrowser {
    /// Request an isolated cookie jar at this endpoint. A server may
    /// forbid this capability. Never issue the request on the local
    /// network if remote creation fails. Only inline configuration is
    /// forwarded. Trace archives and storage files stay on the caller.
    pub async fn new_request_context(
        &self,
        options: &Value,
    ) -> Result<PlaywrightApiRequestContext> {
        ensure!(options.is_object(), "expected API request options");
        ensure!(
            options.get("tracesDir").is_none(),
            "remote trace paths are not allowed"
        );
        let base = options
            .get("baseURL")
            .map(|_| route::origin(text(options, "baseURL")?))
            .transpose()?;
        let timeout = options
            .get("timeout")
            .map(|v| v.as_u64().context("expected timeout in milliseconds"))
            .transpose()?;
        let mut params = fields(
            options,
            "baseURL userAgent ignoreHTTPSErrors failOnStatusCode maxRedirects proxy storageState",
        );
        self.client_certificates(options, &mut params)?;
        if let Some(state) = params.get("storageState") {
            ensure!(state.is_object(), "expected inline storage state");
        }
        if let Some(headers) = options.get("extraHTTPHeaders") {
            params["extraHTTPHeaders"] = json!(route::headers(headers)?);
        }
        if let Some(creds) = options.get("httpCredentials") {
            params["httpCredentials"] = commands::credentials(creds);
        }
        if let Some(limit) = params.get("maxRedirects") {
            ensure!(
                limit.as_u64().is_some_and(|n| n <= 100),
                "invalid maxRedirects"
            );
        }
        let (parent, order) = self.rpc.state(|s| -> Result<_> {
            Ok((
                s.guid(&self.playwright, "Playwright")?.to_owned(),
                s.sequence,
            ))
        })?;
        let mut release = self.rpc.client_release()?;
        let result = self
            .rpc
            .call(&parent, "newRequest", params, duration(options))
            .await
            .context("the connected Playwright server could not open an independent API context")?;
        let api = self.rpc.state(|s| -> Result<_> {
            let request = s.target(&result, "request", "APIRequestContext")?;
            ensure!(
                request.order > order && (request.parent == parent || request.parent.is_empty()),
                "expected a newly allocated independent request context"
            );
            Ok(request.id.clone())
        })?;
        release.arm(api.clone(), "APIRequestContext", "dispose", json!({}));
        Ok(PlaywrightApiRequestContext {
            rpc: self.rpc.child(),
            api,
            base,
            timeout,
            release,
        })
    }
}

impl PlaywrightApiRequestContext {
    /// Send an HTTP request from this connection's independent client.
    pub async fn fetch(&self, url: &str, opts: &Value) -> Result<ApiResponse> {
        self.fetch_traced(url, opts, &mut ApiTracing::default())
            .await
    }
    /// Record the remote response in a host-owned API trace.
    pub async fn fetch_traced(
        &self,
        url: &str,
        opts: &Value,
        trace: &mut ApiTracing,
    ) -> Result<ApiResponse> {
        ensure!(
            opts.is_null() || opts.is_object(),
            "expected request options"
        );
        let mut opts = opts.clone();
        if let Some(timeout) = self.timeout
            && opts.get("timeout").is_none()
        {
            opts["timeout"] = json!(timeout);
        }
        self.rpc
            .api_fetch(self.api.clone(), self.base.as_ref(), url, &opts, trace)
            .await
    }

    async fn command(&self, action: &str, opts: &Value) -> Result<Value> {
        let (method, params) =
            commands::context_command(action, opts)?.context("unknown API context operation")?;
        let guid = self
            .rpc
            .state(|s| s.guid(&self.api, "APIRequestContext").map(String::from))?;
        self.rpc.call(&guid, method, params, super::DEFAULT).await
    }

    /// Read this client's cookies, optionally scoped to a list of URLs.
    pub async fn cookies(&self, query: &Value) -> Result<Vec<Value>> {
        let mut result = self.command("cookie-list", query).await?;
        Ok(std::mem::take(
            result["cookies"]
                .as_array_mut()
                .context("expected cookie list")?,
        ))
    }
    /// Add cookies to the standalone jar without touching a page.
    pub async fn add_cookies(&self, cookies: &[Value]) -> Result<()> {
        self.command("cookie-add", &json!({"cookies":cookies}))
            .await?;
        Ok(())
    }
    /// Clear only matching cookie names, domains or paths.
    pub async fn clear_cookies(&self, filter: &Value) -> Result<()> {
        self.command("cookie-clear", filter).await?;
        Ok(())
    }
    /// Return storage data. No remote filesystem path is accepted.
    pub async fn storage_state(&self) -> Result<Value> {
        let value = self.command("state-save", &json!({})).await?;
        ensure!(
            value["cookies"].is_array() && value["origins"].is_array(),
            "invalid remote storage state"
        );
        Ok(value)
    }
    /// Wait for remote disposal. Dropping the handle or cancelling this
    /// future also schedules cleanup on the owning connection.
    pub async fn dispose(mut self) -> Result<()> {
        let guid = self
            .rpc
            .state(|s| s.guid(&self.api, "APIRequestContext").map(String::from))?;
        self.rpc
            .call(&guid, "dispose", json!({}), super::DEFAULT)
            .await?;
        self.release.disarm();
        Ok(())
    }
}

impl PlaywrightBrowser {
    /// Send an HTTP request through the selected remote browser context.
    /// A relative URL resolves against that context's configured base URL.
    pub async fn fetch(
        &self,
        context: Option<&str>,
        url: &str,
        options: &Value,
    ) -> Result<ApiResponse> {
        self.fetch_traced(context, url, options, &mut ApiTracing::default())
            .await
    }

    /// The channel returns the final response of a redirect chain. Record
    /// that exchange and the original call without fabricating intermediate
    /// responses or local connection timings.
    pub async fn fetch_traced(
        &self,
        context: Option<&str>,
        url: &str,
        opts: &Value,
        trace: &mut ApiTracing,
    ) -> Result<ApiResponse> {
        self.prepare_fetch(context)?(url, opts, trace).await
    }

    /// Bind a single fetch to this endpoint and its current context
    /// object. An outstanding request never owns the connection's stop
    /// sender or follows a context name to a replacement object.
    pub fn prepare_fetch(&self, context: Option<&str>) -> Result<request::PreparedFetch> {
        let context = self.context(context.unwrap_or_default())?;
        let (api, base) = self.rpc.state(|s| -> Result<_> {
            let ctx = s.object(&context, "BrowserContext")?;
            let api = s.target(&ctx.init, "requestContext", "APIRequestContext")?;
            ensure!(
                api.parent == context,
                "request client belongs to another context"
            );
            Ok((
                api.id.clone(),
                ctx.init["options"]["baseURL"].as_str().map(String::from),
            ))
        })?;
        let base = base.as_deref().map(url::Url::parse).transpose()?;
        let rpc = self.rpc.child();
        Ok(Box::new(move |url, opts, trace| {
            Box::pin(async move { rpc.api_fetch(api, base.as_ref(), url, opts, trace).await })
        }))
    }
}

impl Rpc {
    async fn api_fetch(
        &self,
        api: String,
        base: Option<&url::Url>,
        url: &str,
        opts: &Value,
        trace: &mut ApiTracing,
    ) -> Result<ApiResponse> {
        let resolved = base.map(|raw| raw.join(url)).transpose()?;
        let (url, method) =
            request::destination(resolved.as_ref().map_or(url, url::Url::as_str), opts)?;
        let mut headers = HeaderMap::new();
        let mut spellings = Spellings::new();
        request::fields(&mut headers, &mut spellings, &opts["headers"])?;
        let body = request::payload(opts, &mut headers)?;
        let mut params = fields(
            opts,
            "failOnStatusCode ignoreHTTPSErrors maxRedirects maxRetries",
        );
        for (key, max) in [("maxRedirects", 100), ("maxRetries", 20)] {
            ensure!(
                params
                    .get(key)
                    .is_none_or(|n| n.as_u64().is_some_and(|n| n <= max)),
                "invalid {key}"
            );
        }
        params["url"] = json!(url.as_str());
        params["method"] = json!(method.as_str());
        params["headers"] = Value::Array(
            headers
                .iter()
                .map(|(k, v)| {
                    let name = spellings
                        .get(k.as_str())
                        .map(String::as_str)
                        .unwrap_or(k.as_str());
                    json!({"name":name,"value":String::from_utf8_lossy(v.as_bytes())})
                })
                .collect(),
        );
        if !body.is_empty()
            || ["data", "dataBase64", "jsonData", "form", "multipart"]
                .iter()
                .any(|key| opts.get(key).is_some())
        {
            params["postData"] = json!(STANDARD.encode(&body))
        }
        let mut call = trace.begin(url.as_str(), opts, opts.get("_site"));
        let mut exchange = call.exchange(&url, &method, &headers, &spellings, &body);
        let limit = duration(opts);
        let operation = Box::pin(self.fetch_response(api, params, limit));
        let result = if limit.is_zero() {
            operation.await
        } else {
            tokio::time::timeout(limit, operation)
                .await
                .context("API request timed out")
                .and_then(|v| v)
        };
        match &result {
            Ok((data, response)) => {
                exchange.headers(response, &data.status_text, &data.headers);
                exchange.hop.addr = data.server_addr;
                exchange.hop.security.clone_from(&data.security_details);
                let size = response
                    .headers()
                    .get(hyper::header::CONTENT_LENGTH)
                    .and_then(|v| v.to_str().ok()?.parse().ok())
                    .unwrap_or(data.body.len());
                exchange.record(Some((&data.body, size)), None)
            }
            Err(error) => exchange.record(None, Some(&error.to_string())),
        }
        drop(exchange);
        call.end(result.as_ref().err().map(|e| e.to_string()));
        result.map(|(data, _)| data)
    }

    async fn fetch_response(
        &self,
        api: String,
        params: Value,
        limit: Duration,
    ) -> Result<(ApiResponse, Response<()>)> {
        let mut release = self.reserve_release().await?;
        let guid = self.state(|s| s.guid(&api, "APIRequestContext").map(String::from))?;
        let mut result = self.call(&guid, "fetch", params, limit).await?;
        let row = &mut result["response"];
        let key = json!({"fetchUid":text(row,"fetchUid")?});
        release.arm(api, "APIRequestContext", "disposeAPIResponse", key.clone());
        let status = u16::try_from(row["status"].as_u64().context("missing HTTP status")?)?;
        let mut builder = Response::builder().status(status);
        let mut headers = Vec::new();
        for item in row["headers"].as_array().context("missing HTTP headers")? {
            let (name, value) = (text(item, "name")?, text(item, "value")?);
            builder = builder.header(name, value);
            headers.push((name.to_owned(), value.to_owned()));
        }
        let response = builder.body(())?;
        let url = route::origin(text(row, "url")?)?;
        let status_text = text(row, "statusText")?.to_owned();
        let server_addr = row["serverAddr"]["ipAddress"].as_str().and_then(|ip| {
            Some(std::net::SocketAddr::new(
                ip.parse().ok()?,
                u16::try_from(row["serverAddr"]["port"].as_u64()?).ok()?,
            ))
        });
        let security_details = row.get("securityDetails").cloned();
        let mut timing = row["timing"].take();
        ensure!(
            timing.is_object() || timing.is_null(),
            "invalid response timing"
        );
        if row["responseEndTiming"].is_number() {
            timing["responseEnd"] = row["responseEndTiming"].take();
        }
        // Read both parts before releasing the remote response. Neither
        // request depends on the other, so this costs one round trip.
        let (bytes, diagnostics) = tokio::try_join!(
            self.call(&guid, "fetchResponseBody", key.clone(), limit),
            self.call(&guid, "fetchLog", key, limit),
        )?;
        let fetch_log = fetch_log(&diagnostics);
        drop(diagnostics);
        let encoded = text(&bytes, "binary")?;
        ensure!(
            encoded.len() <= request::MAX_BODY.div_ceil(3) * 4,
            "encoded API response too large"
        );
        let body = STANDARD.decode(encoded)?;
        ensure!(
            body.len() <= request::MAX_BODY,
            "decoded API response too large"
        );
        Ok((
            ApiResponse {
                status,
                status_text,
                url,
                headers,
                body,
                fetch_log,
                server_addr,
                security_details,
                timing,
            },
            response,
        ))
    }
}
