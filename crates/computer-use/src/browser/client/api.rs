//! The context's APIRequestContext runs at the remote end. It shares
//! cookies, proxy and browser context settings there. Only response data
//! crosses the wire, never a path or a script-selected remote identifier.
use super::{PlaywrightBrowser, commands::fields};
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
        let resolved = base
            .map(|raw| url::Url::parse(&raw)?.join(url))
            .transpose()?;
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
        let mut release = self.rpc.reserve_release().await?;
        let guid = self
            .rpc
            .state(|s| s.guid(&api, "APIRequestContext").map(String::from))?;
        let mut result = self.rpc.call(&guid, "fetch", params, limit).await?;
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
            self.rpc
                .call(&guid, "fetchResponseBody", key.clone(), limit),
            self.rpc.call(&guid, "fetchLog", key, limit),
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
