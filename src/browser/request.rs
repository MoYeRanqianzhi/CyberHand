//! API contexts and response bodies belong to one controller and one
//! interpreter invocation. Returning a short opaque handle keeps large
//! payloads out of the script heap until a body is explicitly requested.
use super::{Controller, Instance, Pool, session::Session};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use cyberhand_computer_use::browser::{
    ApiRequestContext, ApiResponse, ApiTracing, PlaywrightApiRequestContext,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, rc::Rc};
use tokio::sync::Mutex;
use uuid::Uuid;

// A new client stays on the endpoint that allocated it. Reopening
// a browser under the same name cannot redirect an existing handle.
enum Client {
    Local(Box<ApiRequestContext>),
    Remote(Box<PlaywrightApiRequestContext>),
}

struct Independent {
    client: Client,
    tracing: ApiTracing,
}

#[derive(Default)]
pub(super) struct Requests {
    clients: BTreeMap<Uuid, Rc<Mutex<Independent>>>,
    // A browser name can be reopened and a context name can be reused.
    // Retain API traces only under the actual pair of native identities
    // and only for this controller's interpreter invocation.
    shared: BTreeMap<(String, String), Rc<Mutex<ApiTracing>>>,
    responses: BTreeMap<Uuid, (Option<Uuid>, ApiResponse)>,
}

pub(super) type Store = BTreeMap<(String, Uuid), Requests>;

fn id(value: &Value) -> Result<Uuid> {
    Ok(Uuid::parse_str(
        value.as_str().context("expected API handle")?,
    )?)
}

fn key(owner: &Controller, p: &Value) -> Result<(String, Uuid)> {
    Ok((owner.key.clone(), id(&p["_script"])?))
}

// Only export the user-visible call site. The internal script identity
// is used to select the recording and does not belong in its archive.
fn fetch_options(p: &Value) -> Result<Value> {
    let mut opts = p["options"].clone();
    let fields = opts
        .as_object_mut()
        .context("expected API request options")?;
    fields.remove("_site");
    if let Some(site) = p.get("_site") {
        fields.insert(
            "_site".to_string(),
            json!({"file":site["file"],"line":site["line"],"column":site["column"]}),
        );
    }
    Ok(opts)
}

impl Requests {
    fn retain_response(&mut self, client: Option<Uuid>, response: ApiResponse) -> Result<Value> {
        let bytes = self
            .responses
            .values()
            .map(|(_, r)| r.body.len())
            .sum::<usize>();
        ensure!(
            self.responses.len() < 256 && bytes + response.body.len() <= 32 << 20,
            "dispose earlier responses before requesting more data"
        );
        let handle = Uuid::new_v4();
        let mut data = response.metadata();
        data["responseId"] = json!(handle.to_string());
        self.responses.insert(handle, (client, response));
        Ok(data)
    }

    fn insert(&mut self, client: Client) -> Result<Value> {
        ensure!(
            self.clients.len() < 32,
            "dispose earlier API contexts first"
        );
        let handle = Uuid::new_v4();
        self.clients.insert(
            handle,
            Rc::new(Mutex::new(Independent {
                client,
                tracing: ApiTracing::default(),
            })),
        );
        Ok(json!(handle.to_string()))
    }

    fn operate(&mut self, action: &str, p: &Value) -> Result<Value> {
        match action {
            "api-response-dispose" => {
                self.responses.remove(&id(&p["responseId"])?);
                Ok(Value::Null)
            }
            "api-read" | "api-log" => {
                let (_, r) = self
                    .responses
                    .get(&id(&p["responseId"])?)
                    .context("API response disposed")?;
                if action == "api-log" {
                    return Ok(json!(r.fetch_log));
                }
                let pos = p["offset"].as_u64().unwrap_or_default();
                ensure!(pos <= r.body.len() as u64, "invalid API response offset");
                let start = pos as usize;
                Ok(
                    json!({"base64":STANDARD.encode(&r.body[start..(start+(192<<10)).min(r.body.len())])}),
                )
            }
            _ => bail!("unknown API request command"),
        }
    }
}

impl Pool {
    pub(super) async fn api(&self, owner: &Controller, p: &Value, action: &str) -> Result<Value> {
        let key = key(owner, p)?;
        let context = p.get("requestContext").map(id).transpose()?;
        let result = if action == "api-new" {
            let client = ApiRequestContext::create(p["options"].clone()).await?;
            self.insert_client(key, Client::Local(Box::new(client)))?
        } else if action == "api-dispose" {
            let handle = context.context("expected API context")?;
            let entry = self.2.borrow_mut().get_mut(&key).and_then(|run| {
                run.responses
                    .retain(|_, (client, _)| *client != Some(handle));
                run.clients.remove(&handle)
            });
            // A fetch already holding a borrow checks the registry again
            // before publishing. Its last reference also owns cleanup.
            if let Some(entry) = entry.and_then(|rc| Rc::try_unwrap(rc).ok())
                && let Client::Remote(client) = entry.into_inner().client
            {
                client.dispose().await?;
            }
            Value::Null
        } else if let Some(handle) =
            context.filter(|_| !matches!(action, "api-read" | "api-log" | "api-response-dispose"))
        {
            let entry = self
                .2
                .borrow()
                .get(&key)
                .and_then(|m| m.clients.get(&handle))
                .cloned()
                .context("API context disposed")?;
            let mut active = entry.lock().await;
            let Independent { client, tracing } = &mut *active;
            let opts = &p["options"];
            match action {
                _ if p["apiTracing"] == true => tracing.command(p).await?,
                "api-fetch" => {
                    let opts = fetch_options(p)?;
                    let url = p["url"].as_str().context("expected request URL")?;
                    let response = match client {
                        Client::Local(c) => c.fetch_traced(url, &opts, tracing).await?,
                        Client::Remote(c) => c.fetch_traced(url, &opts, tracing).await?,
                    };
                    let mut store = self.2.borrow_mut();
                    let run = store.get_mut(&key).context("API context disposed")?;
                    ensure!(run.clients.contains_key(&handle), "API context disposed");
                    run.retain_response(Some(handle), response)?
                }
                "api-cookies" => json!(match client {
                    Client::Local(c) => c.cookies(opts)?,
                    Client::Remote(c) => c.cookies(opts).await?,
                }),
                "api-add-cookies" => {
                    let cookies = opts["cookies"].as_array().context("expected cookie list")?;
                    match client {
                        Client::Local(c) => c.add_cookies(cookies)?,
                        Client::Remote(c) => c.add_cookies(cookies).await?,
                    }
                    Value::Null
                }
                "api-clear-cookies" => {
                    match client {
                        Client::Local(c) => c.clear_cookies(opts)?,
                        Client::Remote(c) => c.clear_cookies(opts).await?,
                    }
                    Value::Null
                }
                "api-storage-state" => match client {
                    Client::Local(c) => c.storage_state()?,
                    Client::Remote(c) => c.storage_state().await?,
                },
                _ => bail!("unknown API command"),
            }
        } else {
            let mut store = self.2.borrow_mut();
            ensure!(
                store.len() < 128 || store.contains_key(&key),
                "too many request clients"
            );
            store.entry(key).or_default().operate(action, p)?
        };
        Ok(json!({"result":result,"controller":owner.label}))
    }

    /// Only the session-bound factory can opt into remote allocation.
    /// A native session uses a fresh local client, like the global factory.
    pub(super) async fn scoped_api(
        &self,
        owner: &Controller,
        entry: &Instance,
        p: &Value,
    ) -> Result<Value> {
        let key = key(owner, p)?;
        let options = &p["options"];
        let client = match &entry.browser {
            Session::Native(_) => {
                Client::Local(Box::new(ApiRequestContext::create(options.clone()).await?))
            }
            Session::Playwright(peer) => {
                Client::Remote(Box::new(peer.new_request_context(options).await?))
            }
        };
        let result = self.insert_client(key, client)?;
        Ok(json!({"result":result,"browserId":entry.browser.id()}))
    }

    fn insert_client(&self, key: (String, Uuid), client: Client) -> Result<Value> {
        let mut store = self.2.borrow_mut();
        ensure!(
            store.len() < 128 || store.contains_key(&key),
            "too many request clients"
        );
        store.entry(key).or_default().insert(client)
    }

    pub(super) async fn browser_api(
        &self,
        owner: &Controller,
        entry: &Instance,
        p: &mut Value,
    ) -> Result<Value> {
        let key = key(owner, p)?;
        let tab = p["tab"]
            .as_str()
            .unwrap_or(entry.browser.selected())
            .to_owned();
        let context = p["context"].as_str().map(str::to_owned);
        let name = context
            .as_deref()
            .or_else(|| entry.browser.context_name(&tab));
        let scope = (
            entry.browser.id().to_owned(),
            match &entry.browser {
                Session::Native(b) => b.context_id(name)?,
                Session::Playwright(b) => b.context_id(name)?.to_owned(),
            },
        );
        let trace = {
            let mut store = self.2.borrow_mut();
            ensure!(
                store.len() < 128 || store.contains_key(&key),
                "too many request clients"
            );
            let run = store.entry(key.clone()).or_default();
            if p["apiTracing"] == true {
                ensure!(
                    run.shared.len() < 128 || run.shared.contains_key(&scope),
                    "too many API contexts"
                );
                run.shared
                    .entry(scope.clone())
                    .or_insert_with(|| {
                        let dirs = &entry.profile.launch.artifacts;
                        let trace = dirs
                            .traces
                            .as_ref()
                            .or(dirs.root.as_ref())
                            .map(ApiTracing::with_directory)
                            .unwrap_or_default();
                        Rc::new(Mutex::new(trace))
                    })
                    .clone()
            } else {
                run.shared.get(&scope).cloned().unwrap_or_default()
            }
        };
        let mut trace = trace.lock().await;
        if p["apiTracing"] == true {
            let result = trace.command(p).await;
            if !trace.is_active()
                && let Some(run) = self.2.borrow_mut().get_mut(&key)
            {
                run.shared.remove(&scope);
            }
            let result = result?;
            return Ok(json!({"browserId":entry.browser.id(),"tab":tab,"result":result}));
        }
        let profile = name
            .and_then(|n| entry.contexts.get(n))
            .unwrap_or(&entry.profile);
        profile.resolve_url(p)?;
        let opts = fetch_options(p)?;
        let url = p["url"].as_str().context("expected request URL")?;
        let response = match &entry.browser {
            Session::Native(b) => {
                b.fetch_traced(Some(&tab), context.as_deref(), url, &opts, &mut trace)
                    .await?
            }
            Session::Playwright(b) => b.fetch_traced(name, url, &opts, &mut trace).await?,
        };
        let mut store = self.2.borrow_mut();
        let result = store
            .get_mut(&key)
            .context("API context disposed")?
            .retain_response(None, response)?;
        Ok(json!({"browserId":entry.browser.id(),"tab":tab,"result":result}))
    }

    /// Keep a fetched body in Rust when a route only edits its status
    /// or headers. Replacing the body invalidates the original encoding
    /// and length. Repeated Set-Cookie fields must not be comma-joined.
    pub(super) fn response_for_route(&self, owner: &Controller, p: &mut Value) -> Result<()> {
        let key = key(owner, p)?;
        let opts = &mut p["options"];
        let handle = id(&opts["responseId"])?;
        let store = self.2.borrow();
        let (_, r) = store
            .get(&key)
            .and_then(|m| m.responses.get(&handle))
            .context("API response disposed")?;
        if opts.get("status").is_none() {
            opts["status"] = json!(r.status)
        }
        if !["body", "bodyBase64", "json"]
            .iter()
            .any(|k| opts.get(k).is_some())
        {
            opts["bodyBase64"] = json!(STANDARD.encode(&r.body));
        }
        if opts.get("headers").is_none() {
            let fields = r
                .headers
                .iter()
                .filter(|(k, _)| {
                    !matches!(
                        k.to_ascii_lowercase().as_str(),
                        "content-length"
                            | "content-encoding"
                            | "transfer-encoding"
                            | "connection"
                            | "keep-alive"
                            | "upgrade"
                    )
                })
                .map(|(name, value)| json!({"name":name,"value":value}))
                .collect::<Vec<_>>();
            opts["headers"] = json!(fields);
        }
        Ok(())
    }
}
