//! The shared network journal expects headers keyed by name and distinct
//! start, response and completion events. Juggler sends header pairs and
//! flags an intercepted request on its start event. WebKit delivers a
//! separate pause, which must retain the original frame and resource type.
use super::{Client, Page, Scope, fields, text};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Default)]
pub(super) struct Network {
    inflight: HashMap<String, Value>,
    pub(super) headers: Option<Value>,
    pub(super) intercept: bool,
    pub(super) bypass: bool,
}

// Both pipe transports encode uploads as Base64. Keep the exact bytes
// for postDataBuffer when the body cannot round-trip through UTF-8.
fn post_data(request: &mut Value) {
    if let Some(encoded) = request["postData"].as_str()
        && let Ok(bytes) = STANDARD.decode(encoded)
    {
        if std::str::from_utf8(&bytes).is_err() {
            request["postDataBase64"] = json!(encoded)
        }
        request["postData"] = json!(String::from_utf8_lossy(&bytes));
        request["hasPostData"] = json!(true);
    }
}

// The patched WebKit header map reserves a separator for Set-Cookie.
// Commas are part of an Expires date and are never safe delimiters.
fn separate_cookies(response: &mut Value) {
    if let Some(headers) = response["headers"].as_object_mut() {
        for (key, v) in headers {
            if key.eq_ignore_ascii_case("set-cookie")
                && let Some(raw) = v.as_str()
            {
                *v = Value::String(raw.replace("playwright-set-cookie-separator", "\n"));
            }
        }
    }
}

// Inspector sends IPv4:port, and IPv6 with a colon or a final
// dot before the port. Validate the address before exposing it.
fn remote_address(value: &str) -> Option<(String, u16)> {
    let (ip, port) = value.rsplit_once([':', '.'])?;
    let ip = ip
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<std::net::IpAddr>()
        .ok()?;
    let host = match ip {
        std::net::IpAddr::V4(_) => ip.to_string(),
        std::net::IpAddr::V6(_) => format!("[{ip}]"),
    };
    Some((host, port.parse().ok()?))
}

fn dictionary(rows: &Value) -> Value {
    let mut headers = json!({});
    for row in rows.as_array().into_iter().flatten() {
        if let (Some(key), Some(value)) = (row["name"].as_str(), row["value"].as_str()) {
            if let Some(previous) = headers[key].as_str() {
                headers[key] = json!(format!("{previous}\n{value}"))
            } else {
                headers[key] = json!(value)
            }
        }
    }
    headers
}

fn header<'a>(headers: &'a Value, name: &str) -> Option<&'a str> {
    headers
        .as_object()?
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))?
        .1
        .as_str()
}

fn resource(p: &Value) -> &'static str {
    if p["navigationId"].is_string() {
        return "Document";
    }
    // EventSource shares a public content-policy category with short
    // requests. Juggler exposes its persistent lifetime in internalCause.
    if p["internalCause"] == "TYPE_INTERNAL_EVENTSOURCE" {
        return "EventSource";
    }
    match p["cause"].as_str() {
        Some("TYPE_DOCUMENT" | "TYPE_SUBDOCUMENT" | "TYPE_REFRESH") => "Document",
        Some("TYPE_STYLESHEET") => "Stylesheet",
        Some("TYPE_IMAGE" | "TYPE_IMAGESET") => "Image",
        Some("TYPE_SCRIPT" | "TYPE_INTERNAL_SCRIPT") => "Script",
        Some("TYPE_FONT") => "Font",
        Some("TYPE_XMLHTTPREQUEST") => "XHR",
        Some("TYPE_FETCH") => "Fetch",
        Some("TYPE_MEDIA") => "Media",
        Some("TYPE_WEBSOCKET") => "WebSocket",
        Some("TYPE_BEACON") => "Beacon",
        Some("TYPE_CSP_REPORT") => "CSPReport",
        Some("TYPE_WEB_MANIFEST") => "Manifest",
        _ => "Other",
    }
}

// Juggler reports absolute microseconds, including zero for skipped
// phases. WebKit already reports offsets in milliseconds. Normalize the
// names and units before sharing timing data with HAR and page scripts.
fn resource_timing(response: &mut Value, firefox: bool) {
    let Some(raw) = response.get("timing").filter(|v| v.is_object()) else {
        return;
    };
    let start = raw["startTime"].as_f64().unwrap_or_default();
    let mut timing = json!({});
    for (key, field) in [
        ("dnsStart", "domainLookupStart"),
        ("dnsEnd", "domainLookupEnd"),
        ("connectStart", "connectStart"),
        ("connectEnd", "connectEnd"),
        ("sslStart", "secureConnectionStart"),
        ("sendStart", "requestStart"),
        ("receiveHeadersStart", "responseStart"),
    ] {
        let value = raw[field].as_f64().unwrap_or(-1.);
        timing[key] = json!(if !firefox {
            value
        } else if value > 0. && start > 0. {
            (value - start) / 1000.
        } else {
            -1.
        });
    }
    if firefox && start > 0. {
        timing["startTime"] = json!(start / 1000.);
    }
    response["timing"] = timing;
}

impl Page {
    pub(super) fn network_event(
        &mut self,
        sid: &str,
        method: &str,
        mut p: Value,
        ff: bool,
    ) -> Vec<Value> {
        let emit =
            |name: &str, params: Value| json!({"sessionId":sid,"method":name,"params":params});
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64();
        if let Some(frame) = p["frameId"].as_str() {
            p["frameId"] = json!(self.frame(frame))
        }
        let id = p["requestId"].as_str().unwrap_or_default().to_owned();
        let event = match method {
            "Network.requestWillBeSent" => {
                if !ff && let Some(response) = p.get_mut("redirectResponse") {
                    separate_cookies(response);
                }
                let intercepted = p["isIntercepted"] == true;
                if ff {
                    let mut request = json!({"url":p["url"],"method":p["method"],"headers":dictionary(&p["headers"])});
                    if let Some(data) = p.get("postData") {
                        request["postData"] = data.clone();
                        post_data(&mut request);
                    }
                    let frame = p["frameId"].as_str().unwrap_or(&self.native);
                    let loader = p["navigationId"].as_str().or_else(|| {
                        let raw = self.raw_frame(frame).ok()?;
                        self.frames.get(raw)?["loaderId"].as_str()
                    });
                    p = json!({"requestId":id,"request":request,"type":resource(&p),"frameId":frame,
                        "loaderId":loader,"redirectedFrom":p["redirectedFrom"],"timestamp":now,"wallTime":now})
                } else {
                    p["wallTime"] = p["walltime"].clone();
                    if p["type"] == "StyleSheet" {
                        p["type"] = json!("Stylesheet")
                    }
                    post_data(&mut p["request"]);
                }
                if self.network.inflight.len() >= 4096 {
                    self.network.inflight.clear()
                }
                let meta = json!({"requestId":id,"networkId":id,"resourceType":p["type"],"frameId":p["frameId"],
                    "loaderId":p["loaderId"],"restartNavigation":p["type"]=="Document"});
                self.network.inflight.insert(id, meta.clone());
                if intercepted {
                    let mut pause = meta;
                    pause["request"] = p["request"].clone();
                    return vec![emit(method, p), emit("Fetch.requestPaused", pause)];
                }
                emit(method, p)
            }
            "Network.responseReceived" if ff => {
                let headers = dictionary(&p["headers"]);
                let mime = header(&headers, "content-type")
                    .and_then(|s| s.split(';').next())
                    .unwrap_or_default();
                let mut response = fields(
                    &p,
                    &[
                        "status",
                        "statusText",
                        "remoteIPAddress",
                        "remotePort",
                        "securityDetails",
                        "fromServiceWorker",
                        "timing",
                    ],
                );
                response["mimeType"] = json!(mime);
                response["headers"] = headers;
                response["fromDiskCache"] = p["fromCache"].clone();
                resource_timing(&mut response, true);
                emit(
                    method,
                    json!({"requestId":id,"response":response,"timestamp":now}),
                )
            }
            "Network.responseReceived" => {
                separate_cookies(&mut p["response"]);
                resource_timing(&mut p["response"], false);
                p["response"]["fromServiceWorker"] =
                    json!(p["response"]["source"] == "service-worker");
                emit(method, p)
            }
            "Network.requestFinished" | "Network.requestFailed" => {
                self.network.inflight.remove(&id);
                if method == "Network.requestFailed" {
                    emit(
                        "Network.loadingFailed",
                        json!({"requestId":id,"timestamp":now,"errorText":p["errorCode"]}),
                    )
                } else {
                    emit(
                        "Network.loadingFinished",
                        json!({"requestId":id,"timestamp":now,"encodedDataLength":p["transferSize"],"encodedBodySize":p["encodedBodySize"],
                            "responseEndTime":p["responseEndTime"],"protocol":p["protocolVersion"]}),
                    )
                }
            }
            "Network.loadingFinished" | "Network.loadingFailed" => {
                self.network.inflight.remove(&id);
                // WebKit reports wire details only at EOF. A body byte
                // count excludes the response headers, even on HTTP/1.
                let mut metrics = p["metrics"].take();
                if metrics["requestHeaders"].is_object() {
                    p["requestHeaders"] = metrics["requestHeaders"].take();
                }
                if let Some(protocol) = metrics["protocol"].as_str() {
                    p["protocol"] = json!(protocol);
                }
                if let Some((host, port)) =
                    metrics["remoteAddress"].as_str().and_then(remote_address)
                {
                    p["address"] = json!(host);
                    p["port"] = json!(port);
                }
                if let Some(protocol) = metrics["securityConnection"]["protocol"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                {
                    p["securityDetails"] = json!({"protocol":protocol});
                }
                let headers = metrics["responseHeaderBytesReceived"].as_u64();
                if let Some(n) = headers {
                    p["responseHeadersSize"] = json!(n);
                }
                if let Some(n) = metrics["responseBodyBytesReceived"].as_u64() {
                    p["encodedDataLength"] = json!(n.saturating_add(headers.unwrap_or_default()));
                    p["encodedBodySize"] = json!(n);
                }
                emit(method, p)
            }
            "Network.requestIntercepted" => {
                let mut pause = self
                    .network
                    .inflight
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| json!({"requestId":id,"networkId":id}));
                pause["request"] = p["request"].take();
                post_data(&mut pause["request"]);
                emit("Fetch.requestPaused", pause)
            }
            "Page.webSocketCreated" => emit(
                "Network.webSocketCreated",
                json!({"requestId":p["wsid"],"url":p["requestURL"]}),
            ),
            "Page.webSocketOpened" => emit(
                "Network.webSocketHandshakeResponseReceived",
                json!({"requestId":p["wsid"],"response":{"status":101}}),
            ),
            "Page.webSocketClosed" => {
                let closed = emit("Network.webSocketClosed", json!({"requestId":p["wsid"]}));
                if p["error"].as_str().is_some_and(|error| !error.is_empty()) {
                    return vec![
                        emit(
                            "Network.webSocketFrameError",
                            json!({"requestId":p["wsid"],"errorMessage":p["error"]}),
                        ),
                        closed,
                    ];
                }
                closed
            }
            "Page.webSocketFrameSent" | "Page.webSocketFrameReceived" => emit(
                if method.ends_with("Sent") {
                    "Network.webSocketFrameSent"
                } else {
                    "Network.webSocketFrameReceived"
                },
                json!({"requestId":p["wsid"],"timestamp":p["timestamp"],"response":{"opcode":p["opcode"],"payloadData":p["data"]}}),
            ),
            _ => emit(method, p),
        };
        vec![event]
    }
}

impl Client {
    pub(super) async fn webkit_interception(&self, scope: Scope<'_>, enabled: bool) -> Result<()> {
        if enabled {
            self.send(
                scope,
                "Network.setInterceptionEnabled",
                json!({"enabled":true}),
            )
            .await?;
        }
        self.send(
            scope,
            if enabled {
                "Network.addInterception"
            } else {
                "Network.removeInterception"
            },
            if self.webview {
                json!({"url":".*","stage":"request","isRegex":true})
            } else {
                json!({"url":"","stage":"request"})
            },
        )
        .await?;
        if !enabled {
            self.send(
                scope,
                "Network.setInterceptionEnabled",
                json!({"enabled":false}),
            )
            .await?;
        }
        Ok(())
    }
    pub(super) async fn network(&self, sid: &str, method: &str, p: &Value) -> Result<Value> {
        let ff = self.firefox;
        match method {
            "Network.getCookies" if self.webview => {
                self.read_cookies(json!({"page":sid}), &p["urls"]).await
            }
            "Network.getCookies" => self.read_cookies(self.context(sid)?, &p["urls"]).await,
            "Network.getResponseBody" => {
                let data = self.render(sid, method, fields(p, &["requestId"])).await?;
                if !ff {
                    return Ok(data);
                }
                ensure!(data["evicted"] != true, "response body evicted");
                Ok(json!({"body":data["base64body"],"base64Encoded":true}))
            }
            "Page.getResourceContent" if !ff => {
                let mut options = p.clone();
                options["frameId"] = json!(self.page(sid, |page| Ok(
                    page.raw_frame(text(p, "frameId")?)?.to_owned()
                ))?);
                self.render(sid, method, options).await
            }
            "Network.setBypassServiceWorker" if p["bypass"] == true => {
                // Hidden pages must not inherit any application scripts.
                // Firefox exposes a bypass flag on the interception call.
                // WebKit must keep interception online to serve local data.
                if ff {
                    self.render(
                        sid,
                        "Page.setInitScripts",
                        json!({"scripts":[{"script":"void 0","worldName":"CyberHand"}]}),
                    )
                    .await?;
                } else {
                    self.render(sid, "Page.setBootstrapScript", json!({}))
                        .await?;
                }
                self.page(sid, |page| {
                    page.network.bypass = true;
                    page.scripts = Default::default();
                    Ok(json!({}))
                })
            }
            "Network.setCacheDisabled" => {
                if ff {
                    self.render(sid, "Page.setCacheDisabled", p.clone()).await
                } else {
                    self.render(
                        sid,
                        "Network.setResourceCachingDisabled",
                        json!({"disabled":p["cacheDisabled"]}),
                    )
                    .await
                }
            }
            "Network.setExtraHTTPHeaders" => {
                let headers = if ff {
                    json!(super::super::route::headers(&p["headers"])?)
                } else {
                    p["headers"].clone()
                };
                let options = json!({"headers":headers});
                self.render(sid, method, options.clone()).await?;
                self.page(sid, |page| {
                    page.network.headers = Some(options);
                    Ok(json!({}))
                })
            }
            "Fetch.enable" | "Fetch.disable" => {
                ensure!(
                    p["handleAuthRequests"] != true,
                    "HTTP authentication requires inspector credentials"
                );
                let enabled = method == "Fetch.enable";
                let (target, active, bypass) = self.page(sid, |page| {
                    Ok((
                        page.target.clone(),
                        page.network.intercept,
                        page.network.bypass,
                    ))
                })?;
                if active != enabled || (ff && enabled && bypass) {
                    if ff {
                        self.render(
                            sid,
                            "Network.setRequestInterception",
                            json!({"enabled":enabled,"bypassServiceWorker":bypass}),
                        )
                        .await?;
                    } else {
                        self.webkit_interception(Scope::Renderer(sid, &target), enabled)
                            .await?;
                    }
                    self.page(sid, |page| {
                        page.network.intercept = enabled;
                        Ok(())
                    })?;
                }
                Ok(json!({}))
            }
            "Fetch.failRequest" => {
                if ff {
                    let reason = text(p, "errorReason")?.to_lowercase();
                    self.render(
                        sid,
                        "Network.abortInterceptedRequest",
                        json!({"requestId":p["requestId"],"errorCode":reason}),
                    )
                    .await
                } else {
                    let reason = match p["errorReason"].as_str() {
                        Some("Aborted") => "Cancellation",
                        Some("TimedOut") => "Timeout",
                        Some("AccessDenied") => "AccessControl",
                        _ => "General",
                    };
                    self.render(
                        sid,
                        "Network.interceptRequestWithError",
                        json!({"requestId":p["requestId"],"errorType":reason}),
                    )
                    .await
                }
            }
            "Fetch.continueRequest" => {
                let mut options = fields(p, &["requestId", "url", "method", "headers", "postData"]);
                if !ff && options["headers"].is_array() {
                    options["headers"] = dictionary(&options["headers"])
                }
                self.render(
                    sid,
                    if ff {
                        "Network.resumeInterceptedRequest"
                    } else {
                        "Network.interceptWithRequest"
                    },
                    options,
                )
                .await
            }
            "Fetch.fulfillRequest" => {
                let status = p["responseCode"].as_u64().context("missing route status")?;
                let reason = p["responsePhrase"].as_str().unwrap_or("OK");
                let mut options =
                    json!({"requestId":p["requestId"],"status":status,"statusText":reason});
                let method = if ff {
                    options["headers"] = p["responseHeaders"].clone();
                    options["base64body"] = p["body"].clone();
                    "Network.fulfillInterceptedRequest"
                } else {
                    let headers = dictionary(&p["responseHeaders"]);
                    options["mimeType"] = json!(
                        header(&headers, "content-type")
                            .and_then(|s| s.split(';').next())
                            .unwrap_or("application/octet-stream")
                    );
                    options["headers"] = headers;
                    options["base64Encoded"] = json!(true);
                    options["content"] = p["body"].clone();
                    "Network.interceptRequestWithResponse"
                };
                self.render(sid, method, options).await
            }
            _ => bail!("unsupported inspector network operation {method}"),
        }
    }
}
