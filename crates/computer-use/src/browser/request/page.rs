//! Authenticated HTTPS for native pages. A matched request goes through
//! the same verified Rust transport as context.request. Return a single
//! response to the renderer so its cookie, redirect, CSP and CORS rules
//! still apply. Unmatched traffic stays on the browser's network stack.
use super::{ApiRequestContext, Connector, Transport, identity::Certificates};
use crate::browser::{Browser, actions::text, events::Effect, network, route, wire::WeakWire};
use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};
use tokio::sync::{Semaphore, oneshot};
use uuid::Uuid;

#[derive(Clone)]
pub(in crate::browser) struct Endpoint {
    wire: WeakWire,
    transport: Transport,
    // Share capacity across frames and tabs. Reserve enough for each
    // small message to bound their count as well as their total bytes.
    queued: Arc<Semaphore>,
    active: Arc<Semaphore>,
}

struct Pending {
    ticket: Uuid,
    network: Value,
    _stop: oneshot::Sender<()>,
}

#[derive(Default)]
pub(in crate::browser) struct Requests {
    pub endpoint: Option<Endpoint>,
    pub offline: bool,
    pending: HashMap<String, Pending>,
}

impl Requests {
    pub fn cancel(&mut self, network: &Value) {
        if !self.pending.is_empty() {
            self.pending.retain(|_, v| v.network != *network);
        }
    }

    // Only a final network decision gets here. A route that fulfilled,
    // aborted or handed off the request keeps its original semantics.
    pub fn dispatch(
        &mut self,
        session: &str,
        p: &Value,
        mut args: Value,
        credentials: Value,
        overrides: &mut std::collections::BTreeMap<String, String>,
    ) -> Option<Effect> {
        let pass = |args| Some((session.to_owned(), "Fetch.continueRequest", args));
        let Some(endpoint) = &self.endpoint else {
            return pass(args);
        };
        let req = &p["request"];
        let raw = args["url"]
            .as_str()
            .or_else(|| req["url"].as_str())
            .unwrap_or_default();
        let Some(url) = route::origin(raw)
            .ok()
            .filter(|u| endpoint.transport.connector.identities.matches(u))
        else {
            return pass(args);
        };
        let id = p["requestId"].as_str()?.to_owned();
        let cors = overrides.remove(&id);
        let failed = || {
            Some((
                session.to_owned(),
                "Fetch.failRequest",
                json!({"requestId":id,"errorReason":"Failed"}),
            ))
        };
        // Refuse to forward any cookies or headers across origins when
        // a handler changes the destination of an existing request.
        if self.offline
            || !route::origin(p["originalUrl"].as_str().or_else(|| req["url"].as_str())?)
                .is_ok_and(|v| v.origin() == url.origin())
        {
            return failed();
        }
        let Some(options) = request_options(req, &mut args).ok() else {
            return failed();
        };
        let data = options["dataBase64"].as_str().map_or(0, str::len);
        let fields: usize = options["headers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                row["name"].as_str().map_or(0, str::len) + row["value"].as_str().map_or(0, str::len)
            })
            .sum();
        let cost = (data + fields + url.as_str().len()).max(256 << 10);
        let Ok(reservation) = endpoint
            .queued
            .clone()
            .try_acquire_many_owned(cost.try_into().unwrap_or(u32::MAX))
        else {
            return failed();
        };
        let ticket = Uuid::new_v4();
        let (stop, cancel) = oneshot::channel();
        self.pending.insert(
            id.clone(),
            Pending {
                ticket,
                network: p["networkId"].clone(),
                _stop: stop,
            },
        );
        let session = session.to_owned();
        let endpoint = endpoint.clone();
        tokio::spawn(async move {
            let _reserved = reservation;
            let task = async {
                let permit = endpoint.active.acquire().await?;
                let api = ApiRequestContext {
                    client: endpoint.transport,
                    // The route has already checked this URL. A redirect
                    // is returned to the browser for a fresh route check.
                    origin_policy: None,
                    base: None,
                    jar: Default::default(),
                    origins: Value::Null,
                    options: json!({"httpCredentials":credentials}),
                };
                let reply = api.fetch(url.as_str(), &options).await?;
                Ok::<_, anyhow::Error>((response(reply, cors), permit))
            };
            // The target owns the stop sender. A failed navigation or
            // a retired target drops the socket future immediately.
            let result = tokio::select! {
                biased;
                _ = cancel => return,
                result = task => result,
            };
            let Some(wire) = endpoint.wire.upgrade() else {
                return;
            };
            let (result, _capacity) = match result {
                Ok((body, permit)) => (Some(body), Some(permit)),
                Err(_) => (None, None),
            };
            let effect = wire.state(|state| {
                let target = state.targets.iter_mut().find(|t| t.session == session)?;
                let pending = &mut target.routes.certificates.pending;
                if pending.get(&id)?.ticket != ticket {
                    return None;
                }
                let item = pending.remove(&id)?;
                let (method, mut params) = match result {
                    Some(data) => {
                        state
                            .traffic
                            .synthetic(&session, &item.network, &data["body"]);
                        ("Fetch.fulfillRequest", data)
                    }
                    None => ("Fetch.failRequest", json!({"errorReason":"Failed"})),
                };
                params["requestId"] = Value::String(id);
                Some((session, method, params))
            });
            if let Some(effect) = effect {
                let _ = wire.post(effect).await;
            }
        });
        None
    }
}

// Preserve browser headers, including its own cookie selection. Never
// synthesize cookies from the entire context for a cross-site request.
fn request_options(req: &Value, args: &mut Value) -> Result<Value> {
    let method = args.get("method").unwrap_or(&req["method"]);
    let mut headers = if let Some(fields) = args["headers"].as_array() {
        fields.clone()
    } else {
        network::pairs(&req["headers"])
    };
    headers.retain(|h| transferable(h["name"].as_str().unwrap_or("")));
    let mut out = json!({"method":method,"headers":headers,"maxRedirects":0});
    if let Some(data) = args.get_mut("postData") {
        out["dataBase64"] = data.take();
    } else if let Some(entries) = req["postDataEntries"].as_array().filter(|s| !s.is_empty()) {
        let mut bytes = Vec::new();
        for entry in entries {
            STANDARD.decode_vec(text(entry, "bytes")?, &mut bytes)?;
        }
        out["dataBase64"] = Value::String(STANDARD.encode(bytes));
    } else if let Some(data) = req["postDataBase64"].as_str() {
        out["dataBase64"] = json!(data);
    } else if let Some(data) = req["postData"].as_str() {
        out["dataBase64"] = Value::String(STANDARD.encode(data));
    } else {
        ensure!(req["hasPostData"] != true, "missing browser request body");
    }
    Ok(out)
}

fn transferable(name: &str) -> bool {
    hyper::header::HeaderName::from_bytes(name.as_bytes()).is_ok_and(|h| {
        !super::transport_header(&h)
            && !matches!(
                h.as_str(),
                "keep-alive" | "proxy-connection" | "te" | "content-length"
            )
    })
}

fn response(reply: super::ApiResponse, cors: Option<String>) -> Value {
    // API responses are already decoded. Keeping the wire encoding or
    // compressed length would cause the browser to decode them twice.
    let mut fields = Vec::new();
    for (name, value) in reply.headers {
        if transferable(&name)
            && !name.eq_ignore_ascii_case("content-encoding")
            && !(cors.is_some() && name.eq_ignore_ascii_case("access-control-allow-origin"))
        {
            fields.push(json!({"name":name,"value":value}));
        }
    }
    if let Some(origin) = cors {
        fields.push(json!({"name":"Access-Control-Allow-Origin","value":origin}));
    }
    json!({"responseCode":reply.status,"responsePhrase":reply.status_text,
        "responseHeaders":fields,"body":STANDARD.encode(reply.body)})
}

impl Browser {
    pub(in crate::browser) async fn install_certificates(
        &self,
        name: Option<&str>,
        rows: &Value,
    ) -> Result<()> {
        if rows.as_array().is_some_and(Vec::is_empty) {
            return Ok(());
        }
        ensure!(
            self.extension.is_none() && (name.is_some() || self.owned()),
            "client certificates require an owned context"
        );
        let context = self.context_id(name)?;
        let identities = Certificates::load(rows.clone()).await?;
        let wire = self.wire.downgrade();
        self.install_network(&context, move |defaults, _| {
            let proxy = defaults.routes.proxy.as_ref().map(|(_, p)| p.clone());
            let mut connector = Connector::new().with_proxy(proxy);
            connector.identities = identities;
            let transport = Transport::new(connector);
            defaults.http = Some(transport.clone());
            defaults.routes.certificates.endpoint = Some(Endpoint {
                transport,
                wire,
                queued: Arc::new(Semaphore::new(16 << 20)),
                active: Arc::new(Semaphore::new(8)),
            });
        })
        .await
    }
}
