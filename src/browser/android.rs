//! Device privileges are assigned to one controller and one invocation.
//! A named preset grants access to a specific test device. Script values
//! can narrow that selection, never expand the host's allow lists.
use super::{Controller, Pool};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use cyberhand_computer_use::browser::{
    ServerOptions,
    android::{
        AndroidConnectOptions, AndroidDevice, AndroidOptions, AndroidServer, AndroidSocket,
        AndroidWebView, PlaywrightAndroidDevice, PlaywrightAndroidSocket, PlaywrightAndroidWebView,
    },
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{cell::RefCell, collections::BTreeMap, fs::File, path::Path, rc::Rc, time::Duration};
use tokio::{sync::Mutex, time::timeout};
use uuid::Uuid;

#[derive(Default)]
pub(super) struct Store {
    devices: BTreeMap<Uuid, Rc<Device>>,
    servers: BTreeMap<Uuid, Server>,
}

struct Server {
    owner: String,
    run: Uuid,
    server: AndroidServer,
    _lease: File,
}

// The outer handle owns either a local ADB connection or a Playwright
// connection. A view from a previous attachment can never choose which
// transport receives a command.
enum Link {
    Local(Box<AndroidDevice>),
    Remote(Box<PlaywrightAndroidDevice>),
}
#[derive(PartialEq, Eq, Clone)]
enum View {
    Local(AndroidWebView),
    Remote(PlaywrightAndroidWebView),
}
enum Stream {
    Local(AndroidSocket),
    Remote(PlaywrightAndroidSocket),
}
impl Stream {
    async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        match self {
            Self::Local(s) => s.write(bytes).await,
            Self::Remote(s) => s.write(bytes).await,
        }
    }
    async fn read(&mut self) -> Result<Vec<u8>> {
        match self {
            Self::Local(s) => s.read().await,
            Self::Remote(s) => s.read().await,
        }
    }
}

impl Link {
    fn close(&self) {
        match self {
            Self::Local(d) => d.close(),
            Self::Remote(d) => d.stop(),
        }
    }
    fn is_closed(&self) -> bool {
        match self {
            Self::Local(d) => d.is_closed(),
            Self::Remote(d) => d.is_closed(),
        }
    }
    fn serial(&self) -> &str {
        match self {
            Self::Local(d) => d.serial(),
            Self::Remote(d) => d.serial(),
        }
    }
    fn model(&self) -> &str {
        match self {
            Self::Local(d) => d.model(),
            Self::Remote(d) => d.model(),
        }
    }
    async fn web_views(&self) -> Result<Vec<View>> {
        Ok(match self {
            Self::Local(d) => d.web_views().await?.into_iter().map(View::Local).collect(),
            Self::Remote(d) => d.web_views()?.into_iter().map(View::Remote).collect(),
        })
    }
    async fn screenshot(&self) -> Result<Vec<u8>> {
        match self {
            Self::Local(d) => d.screenshot().await,
            Self::Remote(d) => d.screenshot().await,
        }
    }
    async fn shell(&self, command: &str) -> Result<Vec<u8>> {
        match self {
            Self::Local(d) => d.shell(command).await,
            Self::Remote(d) => d.shell(command).await,
        }
    }
    async fn open(&self, command: &str) -> Result<Stream> {
        Ok(match self {
            Self::Local(d) => Stream::Local(d.open(command).await?),
            Self::Remote(d) => Stream::Remote(d.open(command).await?),
        })
    }
    async fn push(&self, bytes: &[u8], path: &str, mode: u32) -> Result<()> {
        match self {
            Self::Local(d) => d.push(bytes, path, mode).await,
            Self::Remote(d) => d.push(bytes, path, mode).await,
        }
    }
    async fn install_apk(&self, bytes: &[u8], args: Option<&[String]>) -> Result<()> {
        match self {
            Self::Local(d) => d.install_apk(bytes, args).await,
            Self::Remote(d) => d.install_apk(bytes, args).await,
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RemotePreset {
    ws_endpoint: String,
    #[serde(default)]
    ws_headers: BTreeMap<String, String>,
    #[serde(default)]
    allow_device_ui: bool,
    device: AndroidOptions,
}

struct Device {
    owner: String,
    run: Uuid,
    preset: String,
    address: Option<std::net::SocketAddr>,
    device: Link,
    views: RefCell<BTreeMap<Uuid, View>>,
    sockets: RefCell<BTreeMap<Uuid, Rc<Mutex<Stream>>>>,
    // The same ADB transport may be visible to several resident hosts.
    // Releasing the OS lock never removes another host's lock file.
    _lease: File,
}

impl Drop for Device {
    fn drop(&mut self) {
        self.device.close()
    }
}

impl Store {
    pub(super) fn release(&mut self, owner: &Controller, run: Option<Uuid>) {
        self.servers
            .retain(|_, s| s.owner != owner.key || run.is_some_and(|r| r != s.run));
        self.devices.retain(|_, d| {
            let keep = d.owner != owner.key || run.is_some_and(|id| d.run != id);
            if !keep {
                d.device.close()
            }
            keep
        });
    }
    pub(super) fn empty(&self) -> bool {
        self.devices.is_empty() && self.servers.is_empty()
    }
    fn device(&self, owner: &Controller, p: &Value) -> Result<(Uuid, Rc<Device>)> {
        let run = run_id(p)?;
        let id = uuid(p, "androidDevice")?;
        let device = self
            .devices
            .get(&id)
            .filter(|d| d.owner == owner.key && d.run == run)
            .context("Android device closed or owned by another run")?;
        Ok((id, device.clone()))
    }
}

pub(super) fn run_id(p: &Value) -> Result<Uuid> {
    uuid(&p["_site"], "run").context("use Android from a script")
}
fn uuid(p: &Value, key: &str) -> Result<Uuid> {
    Ok(Uuid::parse_str(string(p, key)?)?)
}
fn string<'a>(p: &'a Value, key: &str) -> Result<&'a str> {
    p[key]
        .as_str()
        .with_context(|| format!("expected Android {key}"))
}

fn bytes(p: &Value) -> Result<Vec<u8>> {
    let data = string(p, "base64")?;
    ensure!(
        data.len() <= (64 << 20) * 4 / 3 + 4,
        "Android transfer too large"
    );
    Ok(STANDARD.decode(data)?)
}

impl Device {
    async fn views(&self) -> Result<Value> {
        let live = self.device.web_views().await?;
        let mut views = self.views.borrow_mut();
        views.retain(|_, v| live.contains(v));
        let mut rows = Vec::new();
        for view in live {
            let id = views
                .iter()
                .find_map(|(k, v)| (*v == view).then_some(*k))
                .unwrap_or_else(Uuid::new_v4);
            let (pkg, pid, name) = match &view {
                View::Local(v) => (&v.pkg, v.pid, &v.socket_name),
                View::Remote(v) => (&v.pkg, v.pid, &v.socket_name),
            };
            rows.push(json!({"id":id.to_string(),"pkg":pkg,"pid":pid,"socketName":name}));
            views.insert(id, view);
        }
        Ok(Value::Array(rows))
    }

    async fn dispatch(&self, action: &str, p: &Value) -> Result<Value> {
        let device = &self.device;
        match action {
            "android-views" => return self.views().await,
            "android-ui" => {
                let selector = p
                    .get("selector")
                    .map(|s| serde_json::from_value(s.clone()))
                    .transpose()?;
                let mut operation = p["operation"].clone();
                let kind = string(&operation, "kind")?.to_owned();
                let ms = p["timeout"].as_u64().context("expected Android timeout")?;
                let work = async {
                    let limit = Duration::from_millis(ms);
                    if matches!(kind.as_str(), "info" | "snapshot" | "wait") {
                        let target = selector.as_ref().context("expected Android selector")?;
                        let info = match device {
                            Link::Local(d) => d.info(target).await?,
                            Link::Remote(d) => {
                                // Yield the IPC lane between misses, so a
                                // concurrent fill can satisfy this waiter.
                                let slice = Duration::from_millis(150);
                                if kind == "wait" {
                                    let gone = operation["gone"] == true;
                                    return match timeout(slice, d.wait(target, gone, limit)).await {
                                        Ok(result) => {
                                            result?;
                                            Ok(json!(!gone))
                                        }
                                        Err(_) => Ok(json!(gone)),
                                    };
                                }
                                if kind == "snapshot" {
                                    timeout(slice, d.info(target, limit))
                                        .await
                                        .ok()
                                        .transpose()?
                                } else {
                                    Some(d.info(target, limit).await?)
                                }
                            }
                        };
                        return if kind == "wait" {
                            Ok(json!(info.is_some()))
                        } else {
                            Ok(serde_json::to_value(info)?)
                        };
                    }
                    if kind == "inputPress" {
                        operation["kind"] = json!("press");
                    }
                    let action = serde_json::from_value(operation)?;
                    let done = match device {
                        Link::Local(d) => d.act(selector.as_ref(), action).await?,
                        Link::Remote(d) => {
                            d.act(selector.as_ref(), action, limit).await?;
                            true
                        }
                    };
                    Ok(json!(done))
                };
                return if ms == 0 {
                    Box::pin(work).await
                } else {
                    timeout(Duration::from_millis(ms), Box::pin(work))
                        .await
                        .context("Android operation timed out")?
                };
            }
            "android-screenshot" => {
                return Ok(
                    json!({"base64":STANDARD.encode(device.screenshot().await?),"mime":"image/png"}),
                );
            }
            "android-shell" => {
                return Ok(
                    json!({"base64":STANDARD.encode(device.shell(string(p,"command")?).await?)}),
                );
            }
            "android-push" => {
                let mode = p
                    .get("mode")
                    .map(|v| serde_json::from_value(v.clone()))
                    .transpose()?
                    .unwrap_or(0o644);
                device
                    .push(&bytes(p)?, string(p, "destination")?, mode)
                    .await?;
            }
            "android-install" => {
                let args = p
                    .get("args")
                    .map(|v| serde_json::from_value::<Vec<String>>(v.clone()))
                    .transpose()?;
                device.install_apk(&bytes(p)?, args.as_deref()).await?;
            }
            "android-open" => {
                ensure!(
                    self.sockets.borrow().len() < 16,
                    "close an Android socket first"
                );
                let socket = device.open(string(p, "command")?).await?;
                let id = Uuid::new_v4();
                let mut sockets = self.sockets.borrow_mut();
                ensure!(sockets.len() < 16, "close an Android socket first");
                sockets.insert(id, Rc::new(Mutex::new(socket)));
                return Ok(json!({"socket":id.to_string()}));
            }
            "android-read" | "android-write" | "android-end" => {
                let id = uuid(p, "socket")?;
                if action == "android-end" {
                    self.sockets.borrow_mut().remove(&id);
                    return Ok(Value::Null);
                }
                let socket = self
                    .sockets
                    .borrow()
                    .get(&id)
                    .cloned()
                    .context("Android socket closed")?;
                let mut socket = socket.lock().await;
                if action == "android-write" {
                    timeout(Duration::from_secs(30), socket.write(&bytes(p)?))
                        .await
                        .context("Android socket write timed out")??;
                } else {
                    // A short idle interval lets a single IPC connection
                    // deliver a write or close while a listener is active.
                    let Ok(result) = timeout(Duration::from_millis(100), socket.read()).await
                    else {
                        return Ok(json!({"pending":true}));
                    };
                    let data = result?;
                    if data.is_empty() {
                        self.sockets.borrow_mut().remove(&id);
                        return Ok(json!({"closed":true}));
                    }
                    return Ok(json!({"base64":STANDARD.encode(data)}));
                }
            }
            _ => bail!("unknown Android operation"),
        }
        Ok(Value::Null)
    }
}

fn catalog<'a>(home: &Path, p: &'a Value) -> Result<(&'a str, Vec<AndroidOptions>, Value)> {
    let preset = p
        .get("preset")
        .map(|_| string(p, "preset"))
        .transpose()?
        .unwrap_or("android");
    let catalog: Value = crate::config::read_jsonc(home, "browser")?;
    let settings = catalog["presets"][preset]
        .get("android")
        .context("Android requires a trusted android preset")?;
    let grants = if settings.is_array() {
        serde_json::from_value::<Vec<AndroidOptions>>(settings.clone())?
    } else {
        vec![serde_json::from_value(settings.clone())?]
    };
    ensure!(grants.len() <= 16, "too many Android devices in preset");
    Ok((
        preset,
        grants,
        catalog["presets"][preset]["androidServer"].clone(),
    ))
}

// A local driver has one parent for its entire lifetime. Reserve each
// selected device once, using the same lock as a Harness invocation.
pub(crate) fn driver_grants(home: &Path, preset: &str) -> Result<(Vec<AndroidOptions>, Vec<File>)> {
    let (_, grants, _) = catalog(home, &json!({"preset":preset}))?;
    let locks = grants
        .iter()
        .map(|g| lease(home, g))
        .collect::<Result<Vec<_>>>()?;
    Ok((grants, locks))
}

fn lease(home: &Path, grant: &AndroidOptions) -> Result<File> {
    let address = grant.address()?;
    lease_key(home, &format!("{}\0{}", address, grant.serial))
}
fn lease_key(home: &Path, identity: &str) -> Result<File> {
    let key = format!("{:x}", Sha256::digest(identity));
    let path = home.join("browser-devices");
    std::fs::create_dir_all(&path)?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path.join(key))?;
    lock.try_lock().context("Android device already in use")?;
    Ok(lock)
}

impl Pool {
    async fn connect_android(&self, home: &Path, owner: &Controller, p: &Value) -> Result<Value> {
        let run = run_id(p)?;
        let endpoint = string(p, "endpoint")?;
        ensure!(!endpoint.is_empty(), "expected Android endpoint");
        let ms = p["timeout"]
            .as_u64()
            .context("invalid Android connection timeout")?;
        let timeout = Duration::from_millis(if ms == 0 { 300_000 } else { ms.min(300_000) });
        let slow_mo = Duration::from_millis(
            p["slowMo"]
                .as_u64()
                .filter(|&v| v <= 300_000)
                .context("invalid Android slowMo")?,
        );
        // No persistent file is created for an address supplied only by a script.
        let reserve = || lease_key(home, &format!("android-ws\0{endpoint}"));
        let local = {
            let store = self.4.borrow();
            store
                .servers
                .values()
                .find(|s| s.server.ws_endpoint() == endpoint)
                .map(|s| {
                    ensure!(
                        s.owner == owner.key && s.run == run,
                        "Android server belongs to another run"
                    );
                    ensure!(
                        p.get("headers").is_none() && p.get("preset").is_none(),
                        "a local Android publication uses its own settings"
                    );
                    Ok::<_, anyhow::Error>(s.server.connect(timeout, slow_mo))
                })
                .transpose()?
        };
        let (lock, device) = if let Some(open) = local {
            (reserve()?, Box::pin(open).await?)
        } else {
            let preset = p
                .get("preset")
                .map(|_| string(p, "preset"))
                .transpose()?
                .unwrap_or("android");
            let catalog: Value = crate::config::read_jsonc(home, "browser")?;
            let settings: RemotePreset = serde_json::from_value(
                catalog["presets"][preset]
                    .get("androidConnect")
                    .context(
                        "use an androidConnect preset or an Android server published in this run",
                    )?
                    .clone(),
            )?;
            ensure!(
                endpoint == settings.ws_endpoint,
                "Android endpoint must match the host preset"
            );
            if let Some(headers) = p.get("headers") {
                ensure!(
                    headers == &serde_json::to_value(&settings.ws_headers)?,
                    "Android headers must match the host preset"
                )
            }
            (
                reserve()?,
                Box::pin(PlaywrightAndroidDevice::connect(
                    &settings.ws_endpoint,
                    AndroidConnectOptions {
                        device: settings.device,
                        headers: settings.ws_headers,
                        allow_device_ui: settings.allow_device_ui,
                        timeout,
                        slow_mo,
                    },
                ))
                .await?,
            )
        };
        let id = Uuid::new_v4();
        let d = Rc::new(Device {
            owner: owner.key.clone(),
            run,
            preset: String::new(),
            address: None,
            device: Link::Remote(Box::new(device)),
            views: Default::default(),
            sockets: Default::default(),
            _lease: lock,
        });
        let row = json!({"id":id.to_string(),"model":d.device.model(),"serial":d.device.serial(),"views":d.views().await?});
        let mut store = self.4.borrow_mut();
        ensure!(store.devices.len() < 32, "close an Android device first");
        store.devices.insert(id, d);
        Ok(row)
    }

    async fn launch_android_server(
        &self,
        home: &Path,
        owner: &Controller,
        p: &Value,
    ) -> Result<Value> {
        let run = run_id(p)?;
        let (_, grants, settings) = catalog(home, p)?;
        ensure!(
            settings.is_object(),
            "Android publication requires an androidServer preset"
        );
        let options: ServerOptions = serde_json::from_value(settings.clone())?;
        for key in ["host", "port", "wsPath"] {
            if let Some(value) = p.get(key) {
                ensure!(
                    value == &settings[key]
                        || (key == "port" && value == 0 && options.port.is_none()),
                    "Android listener must match the host preset"
                );
            }
        }
        let mut found = None;
        for grant in grants {
            if p.get("deviceSerialNumber")
                .is_some_and(|v| v != &grant.serial)
            {
                continue;
            }
            let address = grant.address()?;
            ensure!(
                p.get("adbHost")
                    .is_none_or(|v| v == &address.ip().to_string())
                    && p.get("adbPort").is_none_or(|v| v == address.port()),
                "ADB address must match the host preset"
            );
            let lock = lease(home, &grant)?;
            if let Some(device) = AndroidDevice::find(grant).await? {
                ensure!(
                    found.is_none(),
                    "more than one Android device available. Specify deviceSerialNumber"
                );
                found = Some((device, lock));
            }
        }
        let (device, lock) = found.context("no matching Android device found")?;
        let server = AndroidServer::launch(device, options).await?;
        let key = Uuid::new_v4();
        let row = json!({"server":key.to_string(),"endpoint":server.ws_endpoint()});
        let mut store = self.4.borrow_mut();
        ensure!(store.servers.len() < 16, "close an Android server first");
        store.servers.insert(
            key,
            Server {
                owner: owner.key.clone(),
                run,
                server,
                _lease: lock,
            },
        );
        Ok(row)
    }

    async fn android_devices(&self, home: &Path, owner: &Controller, p: &Value) -> Result<Value> {
        let run = run_id(p)?;
        let (preset, grants, _) = catalog(home, p)?;
        // A disconnected transport no longer owns the serial. Its
        // successor gets a fresh ID even in the same invocation.
        self.4
            .borrow_mut()
            .devices
            .retain(|_, d| !d.device.is_closed());
        let mut result = Vec::new();
        let mut added = Vec::new();
        for grant in grants {
            let address = grant.address()?;
            ensure!(
                p.get("host").is_none_or(|v| v == &address.ip().to_string())
                    && p.get("port").is_none_or(|v| v == address.port()),
                "Android server must match the host preset"
            );
            let existing = self.4.borrow().devices.iter().find_map(|(id, d)| {
                (d.owner == owner.key
                    && d.run == run
                    && d.preset == preset
                    && d.address == Some(address)
                    && d.device.serial() == grant.serial
                    && !d.device.is_closed())
                .then(|| (*id, d.clone()))
            });
            let (id, d) = if let Some(existing) = existing {
                existing
            } else {
                let lock = lease(home, &grant)?;
                let Some(device) = AndroidDevice::find(grant).await? else {
                    continue;
                };
                let d = Rc::new(Device {
                    owner: owner.key.clone(),
                    run,
                    preset: preset.to_owned(),
                    address: Some(address),
                    device: Link::Local(Box::new(device)),
                    views: Default::default(),
                    sockets: Default::default(),
                    _lease: lock,
                });
                let id = Uuid::new_v4();
                added.push((id, d.clone()));
                (id, d)
            };
            result.push(json!({"id":id.to_string(),"model":d.device.model(),"serial":d.device.serial(),"views":d.views().await?}));
        }
        // Publish atomically. A failed lookup or interrupted enumeration
        // releases every new device and preserves existing handles.
        let mut store = self.4.borrow_mut();
        ensure!(
            store.devices.len() + added.len() <= 32,
            "close an Android device first"
        );
        store.devices.extend(added);
        Ok(Value::Array(result))
    }

    pub(super) async fn android(
        &self,
        home: &Path,
        owner: &Controller,
        p: &Value,
        action: &str,
    ) -> Result<Value> {
        ensure!(
            self.3.as_ref().is_none_or(|d| d.origin_policy.is_none()),
            "Android cannot enforce HTTP origin filtering"
        );
        let value = if action == "android-connect" {
            self.connect_android(home, owner, p).await?
        } else if action == "android-launch-server" {
            self.launch_android_server(home, owner, p).await?
        } else if action == "android-server-close" {
            let key = uuid(p, "server")?;
            let run = run_id(p)?;
            let entry = {
                let mut store = self.4.borrow_mut();
                ensure!(
                    store
                        .servers
                        .get(&key)
                        .is_some_and(|s| s.owner == owner.key && s.run == run),
                    "Android server closed or owned by another run"
                );
                store.servers.remove(&key).unwrap()
            };
            entry.server.close().await?;
            Value::Null
        } else if action == "android-devices" {
            self.android_devices(home, owner, p).await?
        } else {
            let (id, d) = self.4.borrow().device(owner, p)?;
            if action == "android-close" {
                self.4.borrow_mut().devices.remove(&id);
                match &d.device {
                    Link::Remote(remote) => remote.close().await,
                    Link::Local(device) => device.close(),
                }
                Value::Null
            } else if action == "android-status" {
                json!({"closed":d.device.is_closed()})
            } else {
                d.dispatch(action, p).await?
            }
        };
        Ok(json!({"result":value}))
    }

    pub(super) async fn android_browser(
        &self,
        owner: &Controller,
        p: &Value,
        profile: &super::profile::Profile,
    ) -> Result<super::Session> {
        use super::Session;
        let (_, d) = self.4.borrow().device(owner, p)?;
        if let Some(launch) = p.get("androidLaunch") {
            ensure!(
                p.get("androidView").is_none(),
                "choose a browser or a WebView"
            );
            let launch = serde_json::from_value(launch.clone())?;
            return Ok(match &d.device {
                Link::Local(device) => {
                    Session::Native(Box::new(device.launch_browser(launch).await?))
                }
                Link::Remote(device) => Session::Playwright(Box::new(
                    device
                        .launch_browser(launch, &profile.context_options())
                        .await?,
                )),
            });
        }
        let view = d
            .views
            .borrow()
            .get(&uuid(p, "androidView")?)
            .cloned()
            .context("Android WebView closed")?;
        match (&d.device, view) {
            (Link::Local(device), View::Local(view)) => Ok(Session::Native(Box::new(
                device.connect_to_web_view(&view).await?,
            ))),
            (Link::Remote(device), View::Remote(view)) => Ok(Session::Playwright(Box::new(
                device.connect_to_web_view(&view).await?,
            ))),
            _ => bail!("WebView belongs to another Android connection"),
        }
    }
}
