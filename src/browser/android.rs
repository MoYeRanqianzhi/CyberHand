//! Device privileges are assigned to one controller and one invocation.
//! A named preset grants access to a specific test device. Script values
//! can narrow that selection, never expand the host's allow lists.
use super::{Controller, Pool};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use cyberhand_computer_use::browser::{
    Browser, ServerOptions,
    android::{AndroidDevice, AndroidOptions, AndroidServer, AndroidSocket, AndroidWebView},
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

struct Device {
    owner: String,
    run: Uuid,
    preset: String,
    address: std::net::SocketAddr,
    device: AndroidDevice,
    views: RefCell<BTreeMap<Uuid, AndroidWebView>>,
    sockets: RefCell<BTreeMap<Uuid, Rc<Mutex<AndroidSocket>>>>,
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
            rows.push(json!({"id":id.to_string(),"pkg":view.pkg,"pid":view.pid,"socketName":view.socket_name}));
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
                    if matches!(kind.as_str(), "info" | "snapshot" | "wait") {
                        let info = device
                            .info(selector.as_ref().context("expected Android selector")?)
                            .await?;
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
                    Ok(json!(device.act(selector.as_ref(), action).await?))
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

fn lease(home: &Path, grant: &AndroidOptions) -> Result<File> {
    let address = grant.address()?;
    let key = format!(
        "{:x}",
        Sha256::digest(format!("{}\0{}", address, grant.serial))
    );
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
                    && d.address == address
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
                    address,
                    device,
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
        let value = if action == "android-launch-server" {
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
                d.device.close();
                Value::Null
            } else if action == "android-status" {
                json!({"closed":d.device.is_closed()})
            } else {
                d.dispatch(action, p).await?
            }
        };
        Ok(json!({"result":value}))
    }

    pub(super) async fn android_browser(&self, owner: &Controller, p: &Value) -> Result<Browser> {
        let (_, d) = self.4.borrow().device(owner, p)?;
        if let Some(launch) = p.get("androidLaunch") {
            ensure!(
                p.get("androidView").is_none(),
                "choose a browser or a WebView"
            );
            return d
                .device
                .launch_browser(serde_json::from_value(launch.clone())?)
                .await;
        }
        let view = d
            .views
            .borrow()
            .get(&uuid(p, "androidView")?)
            .cloned()
            .context("Android WebView closed")?;
        d.device.connect_to_web_view(&view).await
    }
}
