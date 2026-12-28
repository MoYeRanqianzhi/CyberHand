//! API requests use the same native HTTP client as in-process calls.
//! Bodies stay binary until requested and are scoped to both the peer and
//! the request context. Closing an owner also invalidates in-flight replies.
use super::{
    channel::{Channel, Command, Object, Outcome, Scope, reference},
    operations::{self, copy},
};
use crate::browser::{ApiRequestContext, ApiResponse, actions::text};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};
use tokio::sync::Mutex;
use uuid::Uuid;

pub(super) struct Fetched {
    method: String,
    response: ApiResponse,
}

struct Body {
    owner: String,
    data: Vec<u8>,
    log: Vec<String>,
}

#[derive(Default)]
pub(super) struct Store {
    clients: HashMap<String, Arc<Mutex<ApiRequestContext>>>,
    bodies: HashMap<String, Body>,
}

impl Store {
    // The response ID is meaningful only on the channel that issued
    // it. A disposed response cannot be used for a later fulfillment.
    pub fn body(&self, uid: &str) -> Result<Value> {
        Ok(json!(
            STANDARD.encode(
                &self
                    .bodies
                    .get(uid)
                    .context("API response was disposed")?
                    .data
            )
        ))
    }

    pub fn dispose(&mut self, guid: &str) {
        self.clients.remove(guid);
        self.bodies.retain(|_, b| b.owner != guid);
    }

    pub fn publish(&mut self, guid: &str, fetched: Fetched) -> Result<Value> {
        let Fetched { method, response } = fetched;
        ensure!(
            self.bodies.len() < 256
                && self.bodies.values().map(|b| b.data.len()).sum::<usize>() + response.body.len()
                    <= 64 << 20,
            "dispose unused API responses before retaining another body"
        );
        let uid = Uuid::new_v4().to_string();
        let mut meta = response.metadata();
        meta["fetchUid"] = json!(uid);
        meta["responseEndTiming"] = meta["timing"]["responseEnd"].clone();
        meta.as_object_mut()
            .unwrap()
            .retain(|k, v| k != "size" && !v.is_null());
        // A diagnostic log should not retain credentials, cookies or
        // request bodies after the transfer is complete.
        let log = vec![
            format!("→ {method} {}", response.url.origin().ascii_serialization()),
            format!("← {} {}", response.status, response.status_text),
        ];
        self.bodies.insert(
            uid,
            Body {
                owner: guid.into(),
                data: response.body,
                log,
            },
        );
        Ok(json!({"response":meta}))
    }

    fn response(&mut self, guid: &str, method: &str, p: &Value) -> Result<Value> {
        let id = text(p, "fetchUid")?;
        let Some(body) = self.bodies.get(id).filter(|body| body.owner == guid) else {
            return Ok(if method == "fetchLog" {
                json!({"log":[]})
            } else {
                json!({})
            });
        };
        Ok(match method {
            "fetchResponseBody" => json!({"binary":STANDARD.encode(&body.data)}),
            "fetchLog" => json!({"log":body.log}),
            _ => {
                self.bodies.remove(id);
                json!({})
            }
        })
    }
}

fn pairs(rows: &Value) -> Result<Value> {
    let mut encoded = url::form_urlencoded::Serializer::new(String::new());
    for item in rows.as_array().context("expected form fields")? {
        encoded.append_pair(text(item, "name")?, text(item, "value")?);
    }
    Ok(json!(encoded.finish()))
}

fn options(p: &Value) -> Result<Value> {
    let mut out = json!({});
    copy(
        p,
        &mut out,
        "method jsonData failOnStatusCode ignoreHTTPSErrors maxRedirects maxRetries timeout",
    );
    if let Some(rows) = p.get("headers") {
        // Route.fetch sends the browser's original header list. A new
        // connection owns its host, framing and proxy negotiation.
        let mut fields = Vec::new();
        for pair in crate::browser::route::headers(rows)? {
            let name = hyper::header::HeaderName::from_bytes(text(&pair, "name")?.as_bytes())?;
            if !crate::browser::request::transport_header(&name) {
                fields.push(pair);
            }
        }
        out["headers"] = Value::Array(fields);
    }
    if let Some(raw) = p.get("encodedParams") {
        out["params"] = json!(raw.as_str().context("expected query string")?);
    } else if let Some(params) = p.get("params") {
        out["params"] = pairs(params)?;
    }
    if let Some(value) = p.get("postData") {
        out["dataBase64"] = value.clone();
    }
    if let Some(form) = p.get("formData") {
        out["form"] = pairs(form)?;
    }
    if let Some(parts) = p.get("multipartData") {
        let mut fields = vec![];
        for field in parts.as_array().context("expected multipart data")? {
            let name = text(field, "name")?;
            let value = if let Some(file) = field.get("file") {
                ensure!(
                    field.get("value").is_none(),
                    "choose a file or a text value"
                );
                json!({"name":text(file,"name")?,"mimeType":file["mimeType"],"base64":text(file,"buffer")?})
            } else {
                json!(text(field, "value")?)
            };
            fields.push(json!({"name":name,"value":value}));
        }
        out["multipart"] = Value::Array(fields);
    }
    Ok(out)
}

impl Channel {
    pub(super) fn new_request(&mut self, parent: &str, p: &Value) -> Result<Value> {
        ensure!(
            self.requests.clients.len() < 32,
            "too many API request contexts"
        );
        let mut config = json!({});
        copy(
            p,
            &mut config,
            "baseURL userAgent ignoreHTTPSErrors extraHTTPHeaders failOnStatusCode maxRedirects httpCredentials proxy storageState",
        );
        ensure!(
            p["clientCertificates"].as_array().is_none_or(Vec::is_empty),
            "client certificates are unavailable for this connection"
        );
        let client = ApiRequestContext::new(config)?;
        let scope = Scope::default();
        let trace = self.create(parent, "Tracing", &scope, json!({}), Value::Null);
        let guid = self.create(
            parent,
            "APIRequestContext",
            &scope,
            json!({"tracing":reference(&trace)}),
            Value::Null,
        );
        self.adopt(&guid, &trace);
        self.requests
            .clients
            .insert(guid.clone(), Arc::new(Mutex::new(client)));
        Ok(json!({"request":reference(&guid)}))
    }

    pub(super) fn api_command(
        &mut self,
        guid: &str,
        object: &Object,
        method: &str,
        p: &Value,
    ) -> Result<Command> {
        let standalone = self.requests.clients.get(guid).cloned();
        let scope = &object.scope;
        match method {
            "dispose" => {
                self.dispose(guid);
                Ok(Command::Reply(json!({})))
            }
            "fetchResponseBody" | "fetchLog" | "disposeAPIResponse" => {
                Ok(Command::Reply(self.requests.response(guid, method, p)?))
            }
            "fetch" => {
                let mut url = text(p, "url")?.to_owned();
                let mut options = options(p)?;
                let context = scope.context.clone();
                let browser = self.browser.view();
                let tracing = self.recordings.api.get(guid).cloned();
                if standalone.is_none() {
                    let settings = &self.objects[&object.parent].data;
                    if let Some(base) = settings["baseURL"].as_str() {
                        url = url::Url::parse(base)?.join(&url)?.into();
                    }
                    if options.get("ignoreHTTPSErrors").is_none()
                        && settings["ignoreHTTPSErrors"] == true
                    {
                        options["ignoreHTTPSErrors"] = json!(true)
                    }
                }
                Ok(Command::Work(Box::pin(async move {
                    let method = options["method"]
                        .as_str()
                        .unwrap_or("GET")
                        .to_ascii_uppercase();
                    // Allocate a shared journal only once a tracing
                    // command selected this request context. Ordinary
                    // page requests keep their own independent futures.
                    let mut local = Default::default();
                    let mut journal;
                    let trace = if let Some(t) = &tracing {
                        journal = t.lock().await;
                        &mut *journal
                    } else {
                        &mut local
                    };
                    let response = if let Some(client) = standalone {
                        client
                            .lock()
                            .await
                            .fetch_traced(&url, &options, trace)
                            .await?
                    } else {
                        browser
                            .fetch_traced(None, Some(&context), &url, &options, trace)
                            .await?
                    };
                    Ok(Outcome::Fetched(Box::new(Fetched { method, response })))
                })))
            }
            "storageState" | "addCookies" | "cookies" | "clearCookies" => {
                let Some(client) = standalone else {
                    return Ok(Command::operation(operations::prepare(
                        self, object, method, p, None,
                    )?));
                };
                let mut args = json!({});
                let action = operations::context_action(method, p, &mut args)?;
                Ok(Command::operation(Box::pin(async move {
                    let mut api = client.lock().await;
                    match action {
                        "state-save" => api.storage_state(),
                        "cookie-list" => Ok(json!(api.cookies(&args)?)),
                        "cookie-add" => {
                            api.add_cookies(
                                args["cookies"].as_array().context("expected cookies")?,
                            )?;
                            Ok(Value::Null)
                        }
                        "cookie-clear" => {
                            api.clear_cookies(&args)?;
                            Ok(Value::Null)
                        }
                        _ => unreachable!(),
                    }
                })))
            }
            _ => bail!("unsupported API request method {method}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_fields_and_binary_uploads_keep_wire_order() -> Result<()> {
        let opt = options(&json!({
            "headers":[{"name":"Connection","value":"close"},{"name":"x-value","value":"1"},{"name":"Host","value":"override.test"}],
            "params":[{"name":"a","value":"1"},{"name":"b","value":" "},{"name":"a","value":"+"}],
            "multipartData":[{"name":"x","value":"A"},{"name":"y","value":"B"},
                {"name":"x","file":{"name":"c.bin","buffer":"AP8="}}]
        }))?;
        assert_eq!(opt["params"], "a=1&b=+&a=%2B");
        assert_eq!(opt["headers"], json!([{"name":"x-value","value":"1"}]));
        assert_eq!(opt["multipart"][2]["value"]["base64"], "AP8=");
        assert!(options(&json!({"multipartData":[{"name":"x","file":{"path":"p"}}]})).is_err());
        Ok(())
    }
}
