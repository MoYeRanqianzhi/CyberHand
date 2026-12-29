//! Playwright SDK driver for a trusted, local parent. The root grants
//! browser types, then routes each browser, context and page to exactly
//! one child channel. Closing stdin retires them all together.
mod devices;
pub(super) mod files;
mod pipe;
mod signals;
use super::{
    api,
    channel::{Access, Channel, reference, response, types},
    operations,
    relay::{Children, Relay, event, publish},
};
use crate::browser::{Browser, CdpOptions, Engine, Launch, actions::text, wire::Transport};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{
    StreamExt,
    future::{AbortHandle, Abortable, BoxFuture},
    stream::FuturesUnordered,
};
use serde_json::{Value, json};
pub use signals::{DriverSignals, LaunchSignals};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    time::Duration,
};
use tokio::{
    sync::{mpsc, watch},
    time::timeout,
};

pub(super) struct LaunchReply {
    pub id: Value,
    pub parent: String,
    pub persistent: bool,
    pub deferred: HashSet<String>,
    pub options: Value,
    pub files: files::Files,
}

struct Started {
    browser: Browser,
    reply: LaunchReply,
    attached: bool,
    stop: BoxFuture<'static, ()>,
}

impl Started {
    async fn serve(self, relay: Relay) -> Result<()> {
        let mut guest = self
            .browser
            .guest_view(self.attached || self.reply.persistent);
        guest.electron = self.browser.electron.clone();
        let (shutdown, closing) = watch::channel(());
        let (_published, visible) = watch::channel(guest.contexts.values().cloned().collect());
        // A channel usually borrows a browser. Only its local launching
        // parent may request process-level changes. The process itself
        // stays here, outside all page and shared-connection views.
        let (terminate, mut requested) = tokio::sync::oneshot::channel();
        let access = Access {
            process_owner: (!self.attached && self.browser.owned()).then_some(terminate),
            driver: Some(self.reply),
            ..Default::default()
        };
        let mut serve = Box::pin(Channel::serve(guest, relay, closing, visible, access));
        let result = tokio::select! {
            result=&mut serve=>result,
            _=self.stop=>{
                shutdown.send_replace(());
                serve.await
            }
        };
        if requested.try_recv().is_ok() {
            result.and(Box::pin(self.browser.kill_owned()).await)
        } else {
            result.and(Box::pin(self.browser.close()).await)
        }
    }
}

// SDKs serialize environment overrides as ordered name/value entries.
// Only the trusted driver accepts local path and process overrides.
// They are never read by the WebSocket browser service.
fn environment(p: &Value) -> Result<Value> {
    let mut env = json!({});
    if let Some(values) = p.get("env") {
        for pair in values.as_array().context("expected environment entries")? {
            env[text(pair, "name")?] = json!(text(pair, "value")?);
        }
    }
    Ok(env)
}

fn launch_options(engine: Engine, p: &Value) -> Result<Launch> {
    let mut args = json!({"browser":engine});
    operations::copy(
        p,
        &mut args,
        "args ignoreDefaultArgs chromiumSandbox firefoxUserPrefs webkitSettings proxy",
    );
    if let Some(channel) = p.get("channel") {
        let channel: Engine = serde_json::from_value(channel.clone())?;
        ensure!(
            channel.family() == engine.family(),
            "browser and channel do not match"
        );
        args["browser"] = json!(channel);
    }
    if let Some(path) = path(p, "executablePath")? {
        args["executable"] = json!(path);
    }
    if let Some(flag) = p.get("headless") {
        args["headed"] = json!(!flag.as_bool().context("invalid headless setting")?);
    }
    if p["ignoreAllDefaultArgs"] == true {
        args["ignoreDefaultArgs"] = json!(true);
    }
    args["env"] = environment(p)?;
    let mut options: Launch = serde_json::from_value(args)?;
    options.artifacts.root = path(p, "artifactsDir")?;
    options.artifacts.downloads = path(p, "downloadsPath")?;
    options.artifacts.traces = path(p, "tracesDir")?;
    Ok(options)
}

fn path(p: &Value, key: &str) -> Result<Option<PathBuf>> {
    p.get(key)
        .map(|v| -> Result<PathBuf> {
            let raw = v
                .as_str()
                .filter(|s| !s.is_empty())
                .context("expected non-empty path")?;
            Ok(std::path::absolute(raw)?)
        })
        .transpose()
}

// Only the local SDK parent can name profile directories and executables.
// Network peers cannot redirect a CDP failure into a local invitation.
async fn chromium_attachment(endpoint: &str, mut cdp: CdpOptions) -> Result<Browser> {
    use crate::browser::{Approval, ChromiumAttachment, Extension, Invitation};
    match ChromiumAttachment::parse(endpoint)? {
        None => Browser::connect_over_cdp(endpoint, cdp).await,
        Some(ChromiumAttachment::Debugging {
            channel,
            user_data_dir,
        }) => {
            let address = channel.debugging_endpoint(user_data_dir).await?;
            // The profile establishes locality, but download redirection
            // still requires the parent's explicit isLocal grant.
            cdp.no_defaults |= !cdp.is_local;
            cdp.is_local = true;
            Browser::connect_over_cdp(&address, cdp).await
        }
        Some(ChromiumAttachment::Extension {
            channel,
            user_data_dir,
            executable_path,
            profile_directory,
        }) => {
            let mut approval = Approval {
                name: format!(
                    "CyberHand SDK · {:.8}",
                    uuid::Uuid::new_v4().simple().to_string()
                ),
                ..Default::default()
            };
            let mut extension = Extension::Playwright;
            if let Some(key) = cdp
                .headers
                .keys()
                .find(|name| name.eq_ignore_ascii_case("x-cyberhand-extension"))
                .cloned()
            {
                extension = serde_json::from_value(json!(cdp.headers.remove(&key)))?;
            }
            let title = approval.apply_headers(cdp.headers, true)?;
            let invitation = Invitation::for_group(extension, approval, title.as_deref()).await?;
            invitation.open(
                channel,
                executable_path.as_deref(),
                profile_directory.as_deref().unwrap_or("Default"),
                user_data_dir.as_deref(),
            )?;
            invitation
                .accept_with_artifacts(cdp.timeout, cdp.artifacts)
                .await
        }
    }
}

// Only pages already present at attachment participate in the initial
// wait. A busy renderer may finish later without delaying usable tabs.
async fn initial_pages(browser: &Browser, p: &Value) -> Result<HashSet<String>> {
    let limit = p
        .get("maxPageAttachTime")
        .map(|n| {
            n.as_f64()
                .filter(|t| (0.0..=300_000.).contains(t))
                .context("invalid maxPageAttachTime")
        })
        .transpose()?
        .unwrap_or_default();
    let pages: HashSet<_> = browser.tabs().into_iter().map(|tab| tab.id).collect();
    let wait = async {
        if p["isWebView"] == true {
            futures_util::stream::iter(pages.clone())
                .for_each_concurrent(8, |id| async move {
                    // A renderer may close independently of its siblings.
                    let _ = browser.restore_web_view(&id).await;
                })
                .await;
        }
        browser
            .wire
            .wait(|s| {
                (!s.targets
                    .iter()
                    .any(|t| pages.contains(&t.info.id) && t.initializing != 0))
                .then_some(())
            })
            .await
    };
    if limit == 0. {
        wait.await?;
    } else if let Ok(result) = timeout(Duration::from_secs_f64(limit / 1000.), wait).await {
        result?;
    }
    Ok(browser.wire.state(|s| {
        s.targets
            .iter()
            .filter(|t| t.initializing != 0 && pages.contains(&t.info.id))
            .map(|t| t.info.id.clone())
            .collect()
    }))
}

async fn launch(
    engine: Option<Engine>,
    message: Value,
    files: files::Files,
    signals: DriverSignals,
) -> Result<Started> {
    let method = text(&message, "method")?;
    let p = &message["params"];
    let ms = message["metadata"]["timeout"]
        .as_f64()
        .unwrap_or(30_000.)
        .ceil()
        .clamp(0., 300000.) as u64;
    let delay = p
        .get("slowMo")
        .map(|n| {
            n.as_f64()
                .filter(|v| (0.0..=300000.).contains(v))
                .context("invalid slowMo")
        })
        .transpose()?
        .unwrap_or_default();
    let persistent = method == "launchPersistentContext" || engine.is_none();
    let attached = method == "connectOverCDP";
    // Subscribe before starting the process. A signal during startup must
    // not leave a live browser when initialization eventually completes.
    let mut stop: BoxFuture<'static, ()> = if attached {
        Box::pin(std::future::pending())
    } else {
        signals.closing(serde::Deserialize::deserialize(p)?)
    };
    let mut options = json!({});
    if persistent || attached {
        operations::copy(p, &mut options, "selectorEngines testIdAttributeName");
    }
    let mut deferred = HashSet::new();
    let start = async {
        let browser = if let Some(engine) = engine {
            if attached {
                let mut cdp = CdpOptions::default();
                if let Some(headers) = p.get("headers") {
                    cdp.headers = serde_json::from_value(operations::headers(headers)?)?;
                }
                cdp.timeout = Duration::from_millis(if ms == 0 { 300000 } else { ms });
                cdp.is_local = p["isLocal"] == true;
                cdp.no_defaults = p["noDefaults"] == true;
                cdp.artifacts.root = path(p, "artifactsDir")?;
                let endpoint = text(p, "endpointURL")?;
                match engine {
                    Engine::Firefox => bail!("Firefox requires a Juggler transport"),
                    Engine::WebKit => Box::pin(Browser::connect_webkit(endpoint, cdp)).await?,
                    _ => {
                        // The overall deadline includes discovery, the extension
                        // prompt when present, and the initial renderer wait.
                        timeout(cdp.timeout, async {
                            let browser = Box::pin(chromium_attachment(endpoint, cdp)).await?;
                            deferred = initial_pages(&browser, p).await?;
                            Ok::<_, anyhow::Error>(browser)
                        })
                        .await
                        .context("browser connection timed out")??
                    }
                }
            } else {
                ensure!(
                    matches!(method, "launch" | "launchPersistentContext"),
                    "unsupported browser type method {method}"
                );
                let mut settings = launch_options(engine, p)?;
                settings.timeout = Some(ms);
                if persistent {
                    let dir = text(p, "userDataDir")?;
                    if !dir.is_empty() {
                        settings.profile = Some(std::path::absolute(dir)?);
                    }
                    let mut browser = Box::pin(Browser::launch(settings)).await?;
                    // Do not echo process options, secrets or storage to observers.
                    operations::copy(
                        p,
                        &mut options,
                        "acceptDownloads baseURL bypassCSP colorScheme contrast deviceScaleFactor forcedColors geolocation hasTouch isMobile javaScriptEnabled locale noDefaultViewport offline permissions reducedMotion screen serviceWorkers strictSelectors timezoneId userAgent viewport",
                    );
                    if options.get("viewport").is_none() && options["noDefaultViewport"] != true {
                        options["viewport"] = json!({"width":1280,"height":720});
                    }
                    let mut ctx = options.clone();
                    operations::copy(
                        p,
                        &mut ctx,
                        "storageState httpCredentials clientCertificates ignoreHTTPSErrors recordVideo",
                    );
                    if let Some(headers) = p.get("extraHTTPHeaders") {
                        ctx["extraHTTPHeaders"] = operations::headers(headers)?;
                    }
                    if let Err(error) = Box::pin(browser.configure_context(None, &ctx, true)).await
                    {
                        let _ = Box::pin(browser.close()).await;
                        return Err(error);
                    }
                    browser
                } else if let Some(grid) = (settings.executable.is_none())
                    .then(crate::browser::SeleniumGrid::from_env)
                    .transpose()?
                    .flatten()
                {
                    // This pipe is owned by the local SDK process. An
                    // ordinary browser server never inherits this grant.
                    Box::pin(Browser::launch_grid(grid, settings)).await?
                } else {
                    Box::pin(Browser::launch_for_server(settings)).await?
                }
            }
        } else {
            ensure!(method == "launch", "unknown Electron operation");
            // The local parent already has authority to select an executable.
            // The renderer WebSocket service has no path to this branch.
            let launch = crate::browser::ElectronLaunch {
                executable_path: path(p, "executablePath")?
                    .context("supply an Electron executablePath")?,
                cwd: path(p, "cwd")?.or(Some(std::env::current_dir()?)),
                args: p
                    .get("args")
                    .cloned()
                    .map(serde_json::from_value)
                    .transpose()?
                    .unwrap_or_default(),
                env: serde_json::from_value(environment(p)?)?,
                allow_main_process: true,
                timeout: Some(ms),
            };
            let mut app = Box::pin(Browser::launch_electron(launch)).await?;
            app.artifacts.root = path(p, "artifactsDir")?;
            app.artifacts.traces = path(p, "tracesDir")?;
            operations::copy(
                p,
                &mut options,
                "acceptDownloads bypassCSP colorScheme geolocation locale offline strictSelectors timezoneId selectorEngines testIdAttributeName",
            );
            options["noDefaultViewport"] = json!(true);
            let mut settings = options.clone();
            operations::copy(
                p,
                &mut settings,
                "httpCredentials ignoreHTTPSErrors recordVideo",
            );
            if let Some(headers) = p.get("extraHTTPHeaders") {
                settings["extraHTTPHeaders"] = operations::headers(headers)?;
            }
            if let Err(error) = Box::pin(app.configure_context(None, &settings, true)).await {
                let _ = Box::pin(app.close()).await;
                return Err(error);
            }
            app
        };
        Ok::<Browser, anyhow::Error>(browser)
    };
    let browser = tokio::select! {
        browser=Box::pin(start)=>browser?,
        _=&mut stop=>bail!("browser launch interrupted"),
    };
    browser.set_slow_mo(Duration::from_secs_f64(delay / 1000.));
    Ok(Started {
        browser,
        attached,
        stop,
        reply: LaunchReply {
            id: message["id"].clone(),
            parent: text(&message, "guid")?.into(),
            persistent,
            deferred,
            options,
            files,
        },
    })
}

// LocalUtils and independent requests belong to the SDK root. No lazy
// HTTP operation creates a hidden browser process or attaches to a page.
struct Root {
    engines: HashMap<String, Engine>,
    electron: String,
    android: String,
    tools: String,
    sdk: String,
    requests: api::Store,
    local: files::Local,
}

enum ResultObject {
    Devices(devices::Found),
    Value(Value),
    Browser(Box<Started>),
    Pipe(pipe::Connection),
    Response(String, Box<crate::browser::ApiResponse>),
}

type Task = BoxFuture<'static, Result<ResultObject>>;

impl Root {
    fn fetch(&self, guid: String, mut p: Value, timeout: Option<f64>) -> Result<Task> {
        let client = self
            .requests
            .clients
            .get(&guid)
            .context("request context closed")?
            .clone();
        let url = text(&p, "url")?.to_owned();
        if let Some(ms) = timeout
            && ms > 0.0
        {
            p["timeout"] = json!(ms.ceil().min(300000.) as u64);
        }
        let opts = api::options(&p)?;
        let trace = self.local.api.get(&guid).cloned();
        Ok(Box::pin(async move {
            let response = if let Some(trace) = trace {
                let guard = trace.read().await;
                client.fetch_traced(&url, &opts, &guard.capture).await?
            } else {
                client.fetch(&url, &opts).await?
            };
            Ok(ResultObject::Response(guid, Box::new(response)))
        }))
    }

    async fn dispatch(
        &mut self,
        guid: &str,
        method: &str,
        p: &Value,
        out: &mut Vec<Value>,
    ) -> Result<Value> {
        if guid == self.sdk {
            ensure!(method == "newRequest", "unknown SDK method {method}");
            ensure!(
                self.requests.clients.len() < 32,
                "too many API request contexts"
            );
            let client = api::client(p).await?;
            let trace = publish(out, "", "Tracing", json!({}));
            let owner = publish(
                out,
                "",
                "APIRequestContext",
                json!({"tracing":reference(&trace)}),
            );
            out.push(event(&owner, "__adopt__", reference(&trace)));
            self.local.traces.insert(trace, owner.clone());
            self.requests
                .clients
                .insert(owner.clone(), std::sync::Arc::new(client));
            return Ok(json!({"request":reference(&owner)}));
        }
        if guid == self.tools {
            return self.local.command(method, p).await;
        }
        let client = self
            .requests
            .clients
            .get(guid)
            .context("request context closed")?;
        match method {
            "fetchResponseBody" | "fetchLog" | "disposeAPIResponse" => {
                self.requests.response(guid, method, p)
            }
            "storageState" | "cookies" => {
                super::channel::cookie_result(method, api::cookie_action(client, method, p)?)
            }
            "addCookies" | "clearCookies" => api::cookie_action(client, method, p),
            "dispose" => {
                self.requests.dispose(guid);
                self.local.forget(guid);
                out.push(event(guid, "__dispose__", json!({"reason":"scopeClosed"})));
                Ok(Value::Null)
            }
            _ => bail!("unsupported API request method {method}"),
        }
    }
}

fn utilities(method: &str, p: &Value) -> Result<Value> {
    match method {
        "globToRegex" => {
            let pattern = crate::browser::url_glob_regex(
                text(p, "glob")?,
                p["baseURL"].as_str(),
                p["webSocketUrl"] == true,
            )?;
            Ok(json!({"regex":pattern.as_str()}))
        }
        "asLocatorDescription" => {
            let description = super::recorder::describe(text(p, "selector")?, &p["sdkLanguage"]);
            Ok(json!({"description":description}))
        }
        _ => bail!("unsupported local SDK method {method}"),
    }
}

fn initialize(out: &mut Vec<Value>, id: Value) -> Root {
    let mut engines = HashMap::new();
    let mut init = types(|kind, mut fields| {
        let engine = match fields["name"].as_str() {
            Some("chromium") => Some(Engine::Chromium),
            Some("firefox") => Some(Engine::Firefox),
            Some("webkit") => Some(Engine::WebKit),
            _ => None,
        };
        if let Some(e) = engine
            && let Ok(executable) = e.executable()
        {
            fields["executablePath"] = json!(executable);
        }
        let guid = publish(out, "", kind, fields);
        if let Some(e) = engine {
            engines.insert(guid.clone(), e);
        }
        guid
    });
    let descriptors: Vec<_> = crate::browser::devices()
        .iter()
        .map(|(name, device)| json!({"name":name,"descriptor":device}))
        .collect();
    let tools = publish(
        out,
        "",
        "LocalUtils",
        json!({"deviceDescriptors":descriptors}),
    );
    init["utils"] = reference(&tools);
    let android = init["android"]["guid"].as_str().unwrap().to_owned();
    let init_electron = init["electron"]["guid"].as_str().unwrap().to_owned();
    let sdk = publish(out, "", "Playwright", init);
    out.push(response(id, Ok(json!({"playwright":reference(&sdk)}))));
    Root {
        electron: init_electron,
        android,
        engines,
        tools,
        sdk,
        requests: Default::default(),
        local: Default::default(),
    }
}

/// Serve a trusted local Playwright SDK over a framed transport until EOF.
/// The parent can choose native executables, environment, profiles and
/// local debugger endpoints. Never expose this API on a network listener
/// or pass it messages from an untrusted tool or browser document. For
/// isolated WebSocket clients use [super::PlaywrightServer] instead.
pub async fn run_playwright_driver(stream: impl Transport) -> Result<()> {
    run_playwright_driver_with_android(stream, Vec::new()).await
}

/// Serve a local SDK with explicit grants for dedicated Android test
/// devices. Only matching online transports are visible to devices().
/// This never starts ADB, installs a driver or selects another serial.
pub async fn run_playwright_driver_with_android(
    stream: impl Transport,
    grants: Vec<crate::browser::android::AndroidOptions>,
) -> Result<()> {
    DriverSignals::default().serve(stream, grants).await
}

async fn drive(
    mut stream: impl Transport,
    grants: Vec<crate::browser::android::AndroidOptions>,
    signals: &DriverSignals,
) -> Result<()> {
    let mut devices = devices::Devices::new(grants)?;
    let Some(first) = stream.receive().await? else {
        return Ok(());
    };
    ensure!(
        first["guid"] == "" && first["method"] == "initialize",
        "invalid driver initializer"
    );
    let mut out = Vec::new();
    let mut root = initialize(&mut out, first["id"].clone());
    let (tx, mut messages) = mpsc::channel(64);
    let mut children = Children::new(tx);
    let mut active = HashMap::<Value, AbortHandle>::new();
    let mut pending = FuturesUnordered::<BoxFuture<'static, (Value, Result<ResultObject>)>>::new();
    let result = async {
        loop {
            if !out.is_empty() {
                for value in out.drain(..){ stream.send(value).await?; }
                stream.flush().await?;
            }
            tokio::select! {
                Some((key,message))=messages.recv()=>children.forward(key,message,&mut out)?,
                _=children.tasks.join_next(),if !children.tasks.is_empty()=>{},
                Some((id,result))=pending.next(),if !pending.is_empty()=>{
                    active.remove(&id);
                    match result {
                        Ok(ResultObject::Devices(found))=>{
                            let payload=devices.publish(found,&root.android,&mut children,&mut out);
                            out.push(response(id,Ok(payload)));
                        }
                        Ok(ResultObject::Value(value))=>out.push(response(id,Ok(value))),
                        Ok(ResultObject::Response(guid,reply))=>{
                            let result = if root.requests.clients.contains_key(&guid) {
                                root.requests.publish(&guid,*reply)
                            } else {Err(anyhow::anyhow!("request context closed"))};
                            out.push(response(id,result));
                        }
                        Ok(ResultObject::Pipe(connection))=>{
                            let result=connection.publish(&root.tools,&mut children,&mut out);
                            out.push(response(id,Ok(result)));
                        }
                        Ok(ResultObject::Browser(started))=>{
                            let relay=children.relay();
                            children.inflight.insert(id,relay.key);
                            children.start(relay.key,started.serve(relay));
                        }
                        Err(error)=>out.push(response(id,Err(error))),
                    }
                }
                incoming=stream.receive()=>{
                    let Some(message)=incoming? else {return Ok(())};
                    let method=text(&message,"method")?;
                    if method=="__waitInfo__"{continue}
                    if method=="__abort__" {
                        if let Some(handle)=active.get(&message["params"]["id"]){handle.abort()}
                        else{let _=children.deliver(message);}
                        continue
                    }
                    let id=message["id"].clone();
                    ensure!((id.as_u64().is_some_and(|i|i>0)||id.as_str().is_some_and(|s|!s.is_empty()&&s.len()<=128))
                        && !active.contains_key(&id) && !children.inflight.contains_key(&id),"invalid driver command ID");
                    if active.len()+children.inflight.len()>=128 {
                        out.push(response(id,Err(anyhow::anyhow!("too many pending driver commands"))));
                        continue
                    }
                    let guid=text(&message,"guid")?;
                    let task:Result<Task>=if guid==root.electron || root.engines.contains_key(guid){
                        let engine=root.engines.get(guid).copied();
                        if active.len()+children.senders.len()>=16 {
                            out.push(response(id,Err(anyhow::anyhow!("close a driver browser first"))));
                            continue
                        }
                        let files = root.local.files.clone();
                        let signals=signals.clone();
                        Ok(Box::pin(async move {
                            let started=Box::pin(launch(engine,message,files,signals)).await?;
                            Ok(ResultObject::Browser(Box::new(started)))
                        }))
                    } else if guid==root.android && method=="devices" {
                        devices.find(&message["params"])
                    } else if guid==root.tools && method=="connect" {
                        if active.len()+children.senders.len()>=16 {
                            out.push(response(id,Err(anyhow::anyhow!("close a driver connection first"))));
                            continue
                        }
                        Ok(Box::pin(async move {
                            Ok(ResultObject::Pipe(pipe::open(message).await?))
                        }))
                    } else if root.requests.clients.contains_key(guid) && method=="fetch" {
                        root.fetch(guid.to_owned(),message["params"].clone(),message["metadata"]["timeout"].as_f64())
                    } else if root.local.traces.contains_key(guid) {
                        root.local.record(guid,method,&message["params"])
                    } else if guid==root.tools || guid==root.sdk || root.requests.clients.contains_key(guid) {
                        let result=Box::pin(root.dispatch(guid,method,&message["params"],&mut out)).await;
                        out.push(response(id,result));
                        continue
                    } else {
                        if let Err(error)=children.deliver(message) {
                            out.push(response(id,Err(error)));
                        }
                        continue
                    };
                    match task {
                        Err(error)=>out.push(response(id,Err(error))),
                        Ok(work)=>{
                            let (stop,cancel)=AbortHandle::new_pair();
                            active.insert(id.clone(),stop);
                            pending.push(Box::pin(async move {
                                let result=Abortable::new(work,cancel).await
                                    .unwrap_or_else(|_|Err(anyhow::anyhow!("operation aborted")));
                                (id,result)
                            }));
                        }
                    }
                }
            }
        }
    }.await;
    // Stop dispatch first. Dropping both queues unblocks children even
    // if the parent exited while a large frame was waiting to be written.
    drop(pending);
    drop(messages);
    children.senders.clear();
    let _ = timeout(Duration::from_secs(16), async {
        while children.tasks.join_next().await.is_some() {}
    })
    .await;
    stream.close().await;
    result
}
