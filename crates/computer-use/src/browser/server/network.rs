//! Network identity is the native journal's monotonic index within one
//! browser. A redirect, a reload and two simultaneous fetches to the same
//! URL are distinct. The channel keeps references, never a second body
//! cache. All byte reads go back through the page's scoped request store.
use super::channel::{Channel, Command, Object, Scope, reference};
use crate::browser::network::pairs;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Traffic {
    requests: BTreeMap<u64, String>,
}

impl Traffic {
    pub fn remove(&mut self, object: &Object) {
        if let Some(index) = object.data["index"].as_u64() {
            self.requests.remove(&index);
        }
    }
}

fn timing(d: &Value) -> Value {
    let native = &d["timing"];
    let phase = |key: &str| native[key].as_f64().unwrap_or(-1.);
    let response = native["receiveHeadersStart"]
        .as_f64()
        .filter(|t| *t >= 0.)
        .or_else(|| d["responseStart"].as_f64())
        .unwrap_or(-1.);
    json!({"startTime":native["startTime"].as_f64().unwrap_or_else(||d["time"].as_f64().unwrap_or(0.)*1000.),
        "domainLookupStart":phase("dnsStart"),"domainLookupEnd":phase("dnsEnd"),
        "connectStart":phase("connectStart"),"connectEnd":phase("connectEnd"),
        "secureConnectionStart":phase("sslStart"),"requestStart":phase("sendStart"),"responseStart":response})
}

fn version(d: &Value) -> &str {
    match d["protocol"].as_str() {
        None | Some("" | "http/1.1") => "HTTP/1.1",
        Some("h2") => "HTTP/2.0",
        Some(v) => v,
    }
}

fn sizes(d: &Value) -> Result<Value> {
    let fields = |h: &Value| {
        pairs(h)
            .iter()
            .map(|p| {
                p["name"].as_str().unwrap_or_default().len()
                    + p["value"].as_str().unwrap_or_default().len()
                    + 4
            })
            .sum::<usize>()
            + 2
    };
    let request = if let Some(encoded) = d["requestBodyBase64"].as_str() {
        STANDARD.decode(encoded)?.len()
    } else {
        d["requestBody"].as_str().map_or(0, str::len)
    };
    let path = url::Url::parse(d["url"].as_str().unwrap_or_default())
        .ok()
        .map_or(1, |u| {
            u[url::Position::BeforePath..url::Position::AfterQuery].len()
        });
    let req = fields(&d["requestHeaders"])
        + d["method"].as_str().map_or(0, str::len)
        + path
        + version(d).len()
        + 4;
    let res = fields(&d["responseHeaders"])
        + version(d).len()
        + 7
        + d["statusText"].as_str().map_or(0, str::len);
    let body = d["encodedBodySize"]
        .as_u64()
        .or_else(|| {
            d["responseHeaders"]
                .as_object()?
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case("content-length"))?
                .1
                .as_str()?
                .parse()
                .ok()
        })
        .unwrap_or(0);
    Ok(json!({"requestBodySize":request,"requestHeadersSize":req,
        "responseBodySize":body,"responseHeadersSize":res}))
}

fn metadata(method: &str, d: &Value) -> Result<Value> {
    Ok(match method {
        "response" => d.clone(),
        "rawRequestHeaders" => json!({"headers":pairs(&d["requestHeaders"])}),
        "rawResponseHeaders" => json!({"headers":pairs(&d["responseHeaders"])}),
        "securityDetails" => {
            if d["securityDetails"].is_object() {
                let mut details = json!({});
                for key in ["issuer", "protocol", "subjectName", "validFrom", "validTo"] {
                    if let Some(v) = d["securityDetails"].get(key).filter(|v| !v.is_null()) {
                        details[key] = v.clone()
                    }
                }
                json!({"value":details})
            } else {
                json!({})
            }
        }
        "serverAddr" => match (d["address"].as_str(), d["port"].as_u64()) {
            (Some(ip), Some(port)) if !ip.is_empty() => {
                json!({"value":{"ipAddress":ip,"port":port}})
            }
            _ => json!({}),
        },
        "httpVersion" => json!({"value":version(d)}),
        "sizes" => json!({"sizes":sizes(d)?}),
        _ => bail!("unsupported response metadata"),
    })
}

impl Channel {
    // A native index is only for lookup. Clients have to present an
    // actual live channel object to reach this code, including after a
    // scope is closed and a new context reuses its old name.
    pub(super) fn network_command(&self, object: &Object, method: &str) -> Result<Command> {
        let until = match (object.kind, method) {
            ("Request", "response") => "response",
            ("Request", "rawRequestHeaders")
            | ("Response", "rawResponseHeaders" | "securityDetails" | "serverAddr") => "",
            ("Response", "sizes" | "httpVersion" | "body") => "finished",
            _ => bail!("unsupported {} method {method}", object.kind),
        };
        let index = object.data["index"]
            .as_u64()
            .context("missing request index")?;
        if method == "rawRequestHeaders"
            && let Some(route) = self.objects.values().find(|o| {
                o.kind == "Route"
                    && o.data["request"]
                        .as_str()
                        .and_then(|id| self.objects.get(id))
                        .is_some_and(|req| req.data["index"] == index)
            })
        {
            return Ok(Command::Reply(
                json!({"headers":pairs(&route.data["headers"])}),
            ));
        }
        let browser = self.browser.view();
        let tab = object.scope.tab.clone();
        let method = method.to_owned();
        Ok(Command::operation(Box::pin(async move {
            let page = browser.page(Some(&tab))?;
            let data = page
                .request_metadata(&json!({"index":index,"until":until}))
                .await?;
            if method == "body" {
                ensure!(!data["failure"].is_string(), "request failed");
                let value = page
                    .network("response-body", &json!({"index":index}))
                    .await?;
                return Ok(match value.as_str() {
                    Some(s) => json!({"binary":STANDARD.encode(s)}),
                    None => json!({"binary":value["base64"]}),
                });
            }
            metadata(&method, &data)
        })))
    }

    pub(super) fn document_request(&self, scope: &Scope, frame: &Value) -> Value {
        // Only a cross-document commit has a loader. A fragment change
        // must not recycle the previous navigation's HTTP response.
        if let Some(loader) = frame["loaderId"].as_str().filter(|id| !id.is_empty()) {
            for guid in self.traffic.requests.values().rev() {
                let o = &self.objects[guid];
                if o.scope.tab == scope.tab
                    && o.data["loaderId"] == loader
                    && o.data["frameId"] == frame["id"]
                {
                    return json!({"request":reference(guid)});
                }
            }
        }
        json!({})
    }
    fn request_guid(&self, scope: &Scope, index: &Value) -> Option<String> {
        let guid = self.traffic.requests.get(&index.as_u64()?)?;
        (self.objects[guid].scope.tab == scope.tab).then(|| guid.clone())
    }
    pub(super) fn publish_request(&mut self, scope: &Scope, d: &Value) -> Result<String> {
        if let Some(guid) = self.request_guid(scope, &d["index"]) {
            return Ok(guid);
        }
        let index = d["index"].as_u64().context("missing request index")?;
        ensure!(
            !self.traffic.requests.contains_key(&index),
            "request does not belong to this page"
        );
        let context = self.context(&scope.context)?;
        let mut init = json!({"url":d["url"],"method":d["method"],"headers":pairs(&d["requestHeaders"]),
            "resourceType":d["resourceType"].as_str().unwrap_or("other").to_ascii_lowercase(),
            "isNavigationRequest":d["resourceType"]=="Document"});
        if let Some(encoded) = d["requestBodyBase64"].as_str() {
            init["postData"] = json!(encoded)
        } else if let Some(body) = d["requestBody"].as_str() {
            init["postData"] = json!(STANDARD.encode(body))
        }
        let target = Scope {
            frame: d["frameId"].as_str().map(String::from),
            ..scope.clone()
        };
        if let Ok(frame) = self.frame(&target).or_else(|_| {
            self.frame(&Scope {
                frame: None,
                ..scope.clone()
            })
        }) {
            init["frame"] = reference(&frame)
        }
        if let Some(previous) = self.request_guid(scope, &d["redirectedFrom"]) {
            init["redirectedFrom"] = reference(&previous)
        }
        let mut data = json!({"index":index});
        if d["resourceType"] == "Document" {
            data["frameId"] = d["frameId"].clone();
            data["loaderId"] = d["loaderId"].clone();
        }
        let guid = self.create(&context, "Request", scope, init, data);
        // Dispose the request together with its response. The oldest
        // retained handle can expire, but can never point to new bytes.
        if self.traffic.requests.len() >= 512 {
            let old = self.traffic.requests.first_key_value().unwrap().1.clone();
            self.dispose(&old);
        }
        self.traffic.requests.insert(index, guid.clone());
        Ok(guid)
    }
    fn publish_response(&mut self, scope: &Scope, request: &str, d: &Value) -> Option<String> {
        if let Some(guid) = self.objects[request].data["response"].as_str() {
            return Some(guid.to_owned());
        }
        let status = d["status"].as_f64()? as u16;
        let init = json!({"request":reference(request),"url":d["url"],"status":status,
            "statusText":d["statusText"].as_str().unwrap_or_default(),"headers":pairs(&d["responseHeaders"]),
            "timing":timing(d),"fromServiceWorker":d["fromServiceWorker"]==true});
        let guid = self.create(
            request,
            "Response",
            scope,
            init,
            json!({"index":d["index"]}),
        );
        self.objects.get_mut(request).unwrap().data["response"] = json!(guid);
        Some(guid)
    }

    // The navigation result, response event and request.response() can
    // arrive in any order. All three must resolve to the very same object.
    pub(super) fn navigation_response(&mut self, scope: &Scope, d: &Value) -> Result<Value> {
        if !d["status"].is_number() || d["url"].as_str().is_none_or(|s| s.starts_with("data:")) {
            return Ok(json!({}));
        }
        let request = self.publish_request(scope, d)?;
        let Some(response) = self.publish_response(scope, &request, d) else {
            return Ok(json!({}));
        };
        Ok(json!({"response":reference(&response)}))
    }
    pub(super) fn page_requests(&mut self, scope: &Scope, rows: &Value) -> Result<Value> {
        let mut requests = vec![];
        for d in rows.as_array().context("expected request records")? {
            if d["url"].as_str().is_some_and(|s| !s.starts_with("data:")) {
                let guid = self.publish_request(scope, d)?;
                requests.push(reference(&guid))
            }
        }
        Ok(json!({"requests":requests}))
    }
    pub(super) fn traffic_event(
        &mut self,
        page: &str,
        context: &str,
        scope: &Scope,
        event: &str,
        record: &Value,
    ) -> Result<()> {
        let expanded;
        let d = if record["truncated"] == true {
            // Only a record delivered by this context's journal can
            // request expansion. Expired bodies are never fetched anew.
            let Some(index) = record["index"].as_u64() else {
                return Ok(());
            };
            let Some(row) = self.browser.wire.state(|s| s.traffic.record_data(index)) else {
                return Ok(());
            };
            expanded = row;
            &expanded
        } else {
            record
        };
        if d["url"].as_str().is_none_or(|s| s.starts_with("data:")) {
            return Ok(());
        }
        let name = match event {
            "requestfinished" => "requestFinished",
            "requestfailed" => "requestFailed",
            other => other,
        };
        let existing = self.request_guid(scope, &d["index"]);
        if existing.is_none()
            && d["resourceType"] != "Document"
            && !self.subscribed(scope, name)
            && self.request_guid(scope, &d["redirectedFrom"]).is_none()
        {
            return Ok(());
        }
        let request = self.publish_request(scope, d)?;
        let mut params = json!({"page":reference(page)});
        if event != "response" {
            params["request"] = reference(&request);
        }
        if matches!(event, "response" | "requestfinished")
            && let Some(guid) = self.publish_response(scope, &request, d)
        {
            params["response"] = reference(&guid);
        }
        if event == "response" && params.get("response").is_none() {
            return Ok(());
        }
        if matches!(event, "requestfailed" | "requestfinished") {
            params["responseEndTiming"] = json!(d["duration"].as_f64().unwrap_or(-1.));
            if let Some(error) = d["failure"].as_str() {
                params["failureText"] = json!(error)
            }
        }
        self.emit(context, name, params);
        Ok(())
    }
    pub(super) fn socket_event(&mut self, page: &str, scope: &Scope, event: &str, d: &Value) {
        let Some(id) = d["id"].as_str() else { return };
        if event == "websocket" {
            let Some(url) = d["url"].as_str() else { return };
            let worker = self.worker_subscription(scope, d, "webSocket");
            let owner = worker.as_deref().unwrap_or(page);
            let guid = self.create(
                owner,
                "WebSocket",
                scope,
                json!({"url":url}),
                json!({"id":id}),
            );
            if let Some(worker) = worker {
                self.emit(&worker, "webSocket", json!({"webSocket":reference(&guid)}));
            }
            self.emit(page, "webSocket", json!({"webSocket":reference(&guid)}));
            return;
        }
        let Some(guid) = self.find("WebSocket", |o| {
            o.scope.tab == scope.tab && o.data["id"] == id
        }) else {
            return;
        };
        match event {
            "framesent" | "framereceived" => {
                let name = if event == "framesent" {
                    "frameSent"
                } else {
                    "frameReceived"
                };
                self.emit(&guid, name, json!({"opcode":d["opcode"],"data":d["data"]}))
            }
            "socketerror" => self.emit(
                &guid,
                "socketError",
                json!({"error":d["error"].as_str().unwrap_or("WebSocket error")}),
            ),
            "socketclosed" => {
                self.emit(&guid, "close", json!({}));
                self.dispose(&guid);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn binary_body_headers_and_missing_timings_remain_distinct() -> Result<()> {
        let d = json!({"url":"https://example.test/path?q=1","time":1.5,"method":"POST",
            "requestBodyBase64":"AP8A","responseHeaders":{"Set-Cookie":"a=1\nb=2","Content-Length":"42"},
            "protocol":"h2","responseStart":8.25});
        assert_eq!(
            metadata("rawResponseHeaders", &d)?["headers"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        assert_eq!(sizes(&d)?["requestBodySize"], 3);
        assert_eq!(sizes(&d)?["responseBodySize"], 42);
        assert_eq!(timing(&d)["startTime"], 1500.);
        assert_eq!(timing(&d)["responseStart"], 8.25);
        assert_eq!(timing(&d)["secureConnectionStart"], -1.);
        assert_eq!(version(&d), "HTTP/2.0");
        Ok(())
    }
}
