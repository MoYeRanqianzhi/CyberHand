//! AndroidDevice client for an explicitly trusted Playwright endpoint.
//! The connection owns the channels, never the peer's device or server.
//! WebView and stream identities expire independently of their names.
mod channels;

use super::{ConnectOptions, DEFAULT, PlaywrightBrowser, Rpc, commands, text, transport::Release};
use crate::browser::android::{
    AndroidAction, AndroidElementInfo, AndroidLaunch, AndroidOptions, AndroidSelector, AndroidText,
    MAX_BODY, valid_socket,
};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::timeout;
use uuid::Uuid;

/// Host policy for one Android endpoint. An external server cannot
/// attest the foreground application before injecting input. Device-wide
/// UI control is therefore a distinct, explicit test-device privilege.
#[derive(Clone)]
pub struct AndroidConnectOptions {
    pub device: AndroidOptions,
    pub headers: BTreeMap<String, String>,
    pub allow_device_ui: bool,
    pub timeout: Duration,
    pub slow_mo: Duration,
}

impl Default for AndroidConnectOptions {
    fn default() -> Self {
        Self {
            device: Default::default(),
            headers: Default::default(),
            allow_device_ui: false,
            timeout: DEFAULT,
            slow_mo: Duration::ZERO,
        }
    }
}

/// An authorized WebView on a particular connection. A new announcement
/// for the same socket invalidates the previous handle, even for a reused PID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightAndroidWebView {
    pub pkg: String,
    pub pid: i32,
    pub socket_name: String,
    generation: Uuid,
}

#[derive(Default)]
pub(super) struct Buffer {
    chunks: VecDeque<Vec<u8>>,
    bytes: usize,
}
pub(super) type Inbox = Arc<Mutex<Buffer>>;

#[derive(Default)]
pub(super) struct Events {
    views: BTreeMap<(String, String), PlaywrightAndroidWebView>,
    pub sockets: HashMap<String, Inbox>,
}

impl Events {
    pub fn view(&mut self, id: &str, method: &str, p: &Value) -> Result<()> {
        if method == "webViewRemoved" {
            self.views
                .remove(&(id.to_owned(), text(p, "socketName")?.to_owned()));
            return Ok(());
        }
        let view = &p["webView"];
        let name = text(view, "socketName")?;
        let pkg = text(view, "pkg")?;
        ensure!(
            valid_socket(name) && pkg.len() <= 256 && self.views.len() < 128,
            "invalid or excessive Android WebViews"
        );
        self.views.insert(
            (id.to_owned(), name.to_owned()),
            PlaywrightAndroidWebView {
                pkg: pkg.to_owned(),
                pid: serde_json::from_value(view["pid"].clone())?,
                socket_name: name.to_owned(),
                generation: Uuid::new_v4(),
            },
        );
        Ok(())
    }
    pub fn open(&mut self, id: &str) -> Result<()> {
        ensure!(self.sockets.len() < 16, "too many Android sockets");
        self.sockets.insert(id.into(), Default::default());
        Ok(())
    }
    pub fn data(&self, id: &str, p: &Value) -> Result<()> {
        let mut inbox = self
            .sockets
            .get(id)
            .context("closed Android socket")?
            .lock()
            .unwrap();
        let data = text(p, "data")?;
        ensure!(
            data.len() <= 6 << 20 && inbox.chunks.len() < 256,
            "Android socket queue full"
        );
        let bytes = STANDARD.decode(data)?;
        ensure!(
            inbox.bytes + bytes.len() <= 4 << 20,
            "Android socket queue full"
        );
        if !bytes.is_empty() {
            inbox.bytes += bytes.len();
            inbox.chunks.push_back(bytes);
        }
        Ok(())
    }
}

/// A bounded remote byte stream. Dropping the stream releases its
/// channel without disconnecting the parent device.
pub struct PlaywrightAndroidSocket {
    rpc: Rpc,
    id: String,
    inbox: Inbox,
    release: Release,
}
impl PlaywrightAndroidSocket {
    pub async fn read(&mut self) -> Result<Vec<u8>> {
        self.rpc
            .wait(|s| {
                let mut buffer = self.inbox.lock().unwrap();
                if let Some(bytes) = buffer.chunks.pop_front() {
                    buffer.bytes -= bytes.len();
                    return Ok(Some(bytes));
                }
                Ok(
                    (!s.android.sockets.contains_key(&self.id) || !self.rpc.connected())
                        .then(Vec::new),
                )
            })
            .await
    }
    pub async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        ensure!(
            bytes.len() <= MAX_BODY,
            "Android socket write exceeds 64 MiB"
        );
        let guid = self.rpc.state(|s| {
            ensure!(
                s.android.sockets.contains_key(&self.id),
                "Android socket closed"
            );
            s.guid(&self.id, "AndroidSocket").map(String::from)
        })?;
        self.rpc
            .call(
                &guid,
                "write",
                json!({"data":STANDARD.encode(bytes)}),
                DEFAULT,
            )
            .await?;
        Ok(())
    }
    pub async fn close(mut self) -> Result<()> {
        if let Ok(guid) = self
            .rpc
            .state(|s| s.guid(&self.id, "AndroidSocket").map(String::from))
        {
            self.rpc.call(&guid, "close", json!({}), DEFAULT).await?;
        }
        self.release.disarm();
        Ok(())
    }
}

/// A single authorized, preconnected Android device on a WS(S) server.
pub struct PlaywrightAndroidDevice {
    rpc: Rpc,
    channels: channels::Channels,
    id: String,
    model: String,
    options: AndroidConnectOptions,
    local: bool,
}

impl PlaywrightAndroidDevice {
    pub async fn connect(endpoint: &str, options: AndroidConnectOptions) -> Result<Self> {
        ensure!(
            options.device.ui.is_empty()
                && options.device.host.is_none()
                && options.device.port.is_none(),
            "external Android servers do not support local ADB or per-package UI settings"
        );
        Self::open_device(endpoint, options, false).await
    }

    pub(in crate::browser) async fn local(
        endpoint: &str,
        device: AndroidOptions,
        timeout: Duration,
        slow_mo: Duration,
    ) -> Result<Self> {
        let options = AndroidConnectOptions {
            allow_device_ui: !device.ui.is_empty(),
            device,
            timeout,
            slow_mo,
            ..Default::default()
        };
        Self::open_device(endpoint, options, true).await
    }

    async fn open_device(
        endpoint: &str,
        options: AndroidConnectOptions,
        local: bool,
    ) -> Result<Self> {
        options.device.address()?;
        let limit = options.timeout;
        let connect = async {
            let config = ConnectOptions {
                headers: options.headers.clone(),
                ..Default::default()
            };
            let socket = Rpc::websocket(endpoint, &config, "android").await?;
            let (channels, rpc) = channels::Channels::start(socket).await?;
            let result = rpc
                .call(
                    "",
                    "initialize",
                    json!({"sdkLanguage":"javascript","supportsLoneSurrogates":false}),
                    Duration::ZERO,
                )
                .await?;
            let (id, model) = rpc.state(|s| -> Result<_> {
                let pw = s.target(&result, "playwright", "Playwright")?;
                let android = s.target(&pw.init, "android", "Android")?;
                let device = s
                    .target(&pw.init, "preConnectedAndroidDevice", "AndroidDevice")
                    .context("expected an Android server endpoint")?;
                ensure!(
                    device.parent == s.guid(&android.id, "Android")?
                        && device.init["serial"] == options.device.serial,
                    "Android server returned a different device"
                );
                let model = text(&device.init, "model")?;
                ensure!(
                    !model.is_empty()
                        && model.len() <= 4096
                        && !model.chars().any(char::is_control),
                    "invalid Android model"
                );
                Ok((device.id.clone(), model.to_owned()))
            })?;
            Ok(Self {
                rpc,
                channels,
                id,
                model,
                options,
                local,
            })
        };
        if limit.is_zero() {
            connect.await
        } else {
            timeout(limit, connect)
                .await
                .context("Android connection timed out")?
        }
    }

    pub fn serial(&self) -> &str {
        &self.options.device.serial
    }
    pub fn model(&self) -> &str {
        &self.model
    }
    pub fn is_closed(&self) -> bool {
        !self.rpc.connected()
    }
    pub async fn wait_closed(&self) {
        self.rpc.disconnected().await
    }
    /// Signal just this connection to stop, including all page readers.
    pub fn stop(&self) {
        self.rpc.stop()
    }
    pub async fn close(&self) {
        self.rpc.close().await
    }

    async fn address(&self) -> Result<String> {
        if !self.options.slow_mo.is_zero() {
            tokio::time::sleep(self.options.slow_mo).await
        }
        self.rpc
            .state(|s| s.guid(&self.id, "AndroidDevice").map(String::from))
    }
    async fn call(&self, method: &str, params: Value, limit: Duration) -> Result<Value> {
        self.rpc
            .call(&self.address().await?, method, params, limit)
            .await
    }

    pub fn web_views(&self) -> Result<Vec<PlaywrightAndroidWebView>> {
        let policy = &self.options.device;
        ensure!(!self.is_closed(), "Android device closed");
        self.rpc.state(|s| {
            s.guid(&self.id, "AndroidDevice")?;
            Ok(s.android
                .views
                .iter()
                .filter(|((id, _), v)| {
                    id == &self.id
                        && (policy.socket_names.contains(&v.socket_name)
                            || (!v.pkg.is_empty() && policy.web_views.contains(&v.pkg)))
                })
                .map(|(_, view)| view.clone())
                .collect())
        })
    }

    pub async fn shell(&self, command: &str) -> Result<Vec<u8>> {
        let command = self
            .options
            .device
            .shell
            .get(command)
            .context("Android command not authorized")?;
        let result = self
            .call("shell", json!({"command":command}), DEFAULT)
            .await?;
        Ok(STANDARD.decode(text(&result, "result")?)?)
    }

    pub async fn screenshot(&self) -> Result<Vec<u8>> {
        ensure!(
            self.options.device.screenshot,
            "Android screenshots not authorized"
        );
        let result = self.call("screenshot", json!({}), DEFAULT).await?;
        let data = STANDARD.decode(text(&result, "binary")?)?;
        ensure!(
            data.starts_with(b"\x89PNG\r\n\x1a\n"),
            "Android screenshot unavailable"
        );
        Ok(data)
    }

    pub async fn open(&self, command: &str) -> Result<PlaywrightAndroidSocket> {
        let command = self.options.device.stream_command(command)?;
        let (id, inbox, release) = self
            .rpc
            .android_socket(&self.address().await?, command)
            .await?;
        Ok(PlaywrightAndroidSocket {
            rpc: self.rpc.child(),
            id,
            inbox,
            release,
        })
    }

    pub async fn push(&self, bytes: &[u8], path: &str, mode: u32) -> Result<()> {
        let path = self.options.device.destination(path, bytes, mode)?;
        self.call(
            "push",
            json!({"file":STANDARD.encode(bytes),"path":path,"mode":mode}),
            DEFAULT,
        )
        .await?;
        Ok(())
    }

    pub async fn install_apk(&self, bytes: &[u8], args: Option<&[String]>) -> Result<()> {
        let allowed = self.options.device.package_args(bytes, args)?;
        let mut args = allowed.to_vec();
        // The official service appends the byte count directly to args.
        // Its final -S is implicit in the local ADB implementation.
        if !self.local {
            args.push("-S".to_owned())
        }
        self.call(
            "installApk",
            json!({"file":STANDARD.encode(bytes),"args":args}),
            DEFAULT,
        )
        .await?;
        Ok(())
    }

    /// Wait for a matching widget to appear or disappear. A zero duration
    /// delegates the deadline to the embedding host's cancellation policy.
    pub async fn wait(
        &self,
        selector: &AndroidSelector,
        gone: bool,
        limit: Duration,
    ) -> Result<()> {
        self.require_ui()?;
        let mut params = json!({"androidSelector":wire_selector(selector,0)?});
        if gone {
            params["state"] = json!("gone")
        }
        self.call("wait", params, limit).await?;
        Ok(())
    }

    pub async fn info(
        &self,
        selector: &AndroidSelector,
        limit: Duration,
    ) -> Result<AndroidElementInfo> {
        self.require_ui()?;
        let mut row = self
            .call(
                "info",
                json!({"androidSelector":wire_selector(selector,0)?}),
                limit,
            )
            .await?;
        Ok(serde_json::from_value(row["info"].take())?)
    }

    fn require_ui(&self) -> Result<()> {
        ensure!(
            self.options.allow_device_ui,
            "Android device UI not authorized"
        );
        Ok(())
    }

    pub async fn act(
        &self,
        selector: Option<&AndroidSelector>,
        action: AndroidAction,
        limit: Duration,
    ) -> Result<()> {
        self.require_ui()?;
        let mut params = serde_json::to_value(action)?;
        let kind = params["kind"].take();
        let method = kind.as_str().context("expected Android action")?;
        let args = params.as_object_mut().unwrap();
        args.retain(|k, v| k != "kind" && !v.is_null());
        ensure!(
            method == "press" || method.starts_with("input") == selector.is_none(),
            "expected an Android widget or coordinate input"
        );
        if method == "inputSwipe" {
            let start = args.remove("from").unwrap();
            args.get_mut("segments")
                .unwrap()
                .as_array_mut()
                .unwrap()
                .insert(0, start);
        }
        if let Some(selector) = selector {
            let target = wire_selector(selector, 0)?;
            if method == "press" {
                // A targeted key press focuses the target first. Never
                // send a key after the prerequisite tap has failed.
                self.call("tap", json!({"androidSelector":target}), limit)
                    .await?;
            } else {
                params["androidSelector"] = target;
            }
        }
        self.call(
            if method == "press" {
                "inputPress"
            } else {
                method
            },
            params,
            limit,
        )
        .await?;
        Ok(())
    }

    pub async fn connect_to_web_view(
        &self,
        view: &PlaywrightAndroidWebView,
    ) -> Result<PlaywrightBrowser> {
        self.context(
            Some(view),
            json!({"socketName":view.socket_name}),
            &Value::Null,
        )
        .await
    }

    /// External servers can forcibly restart their browser package and
    /// replace the device command line. Require an explicit restart grant.
    pub async fn launch_browser(
        &self,
        request: AndroidLaunch,
        options: &Value,
    ) -> Result<PlaywrightBrowser> {
        let grant = self
            .options
            .device
            .browser
            .as_ref()
            .context("Android browser launch not authorized")?;
        let pkg = grant.validate(&request)?;
        ensure!(
            self.local || grant.restart,
            "external Android browser launch requires restart authorization"
        );
        ensure!(
            options.get("clientCertificates").is_none(),
            "Android client certificates are not enabled"
        );
        let mut params = commands::context_options(options)?;
        params.as_object_mut().unwrap().remove("proxy");
        params["pkg"] = json!(pkg);
        params["args"] = json!(grant.args);
        if let Some(proxy) = &grant.proxy {
            params["proxy"] = json!(proxy)
        }
        self.context(None, params, options).await
    }

    async fn context(
        &self,
        view: Option<&PlaywrightAndroidWebView>,
        params: Value,
        options: &Value,
    ) -> Result<PlaywrightBrowser> {
        let root = self.address().await?;
        let rpc = timeout(DEFAULT, self.channels.context(&root))
            .await
            .context("Android attachment timed out")??;
        let method = if let Some(view) = view {
            ensure!(
                self.web_views()?.contains(view),
                "Android WebView closed or replaced"
            );
            "connectToWebView"
        } else {
            "launchBrowser"
        };
        let result = rpc.call(&root, method, params, DEFAULT).await?;
        let (id, guid, user_agent) = rpc.state(|s| -> Result<_> {
            let ctx = s.target(&result, "context", "BrowserContext")?;
            ensure!(ctx.parent == root, "foreign Android context");
            Ok((
                ctx.id.clone(),
                s.guid(&ctx.id, "BrowserContext")?.to_owned(),
                ctx.init["options"]["userAgent"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            ))
        })?;
        if let Some(view) = view {
            ensure!(
                self.web_views()?.contains(view),
                "Android WebView changed during connection"
            );
        }
        let selected = timeout(
            DEFAULT,
            rpc.wait(|s| {
                s.guid(&id, "BrowserContext")?;
                Ok(s.tabs(&root).into_iter().next().map(|tab| tab.id))
            }),
        )
        .await
        .context("Android page did not open")??;
        let browser = PlaywrightBrowser {
            rpc,
            input: Default::default(),
            pending: Default::default(),
            id: Uuid::new_v4().to_string(),
            root,
            playwright: String::new(),
            engine: crate::browser::Engine::Chromium,
            version: String::new(),
            user_agent,
            contexts: BTreeMap::from([(String::new(), id.clone())]),
            private: std::collections::HashSet::from([String::new()]),
            reuse: Default::default(),
            selected,
            slow_mo: self.options.slow_mo,
            allow_client_certificates: false,
        };
        browser.subscribe(&guid).await?;
        browser
            .video_directory(&id, &options["recordVideo"]["dir"])
            .await?;
        Ok(browser)
    }
}

// Protocol text fields carry regular expression sources. Anchor literal
// strings, including punctuation, and keep the nested relation boundary.
fn wire_selector(selector: &AndroidSelector, depth: usize) -> Result<Value> {
    ensure!(depth < 16, "Android selector too deep");
    let mut value = json!({});
    for (name, term) in [
        ("text", &selector.text),
        ("clazz", &selector.clazz),
        ("desc", &selector.desc),
        ("pkg", &selector.pkg),
        ("res", &selector.res),
    ] {
        let Some(term) = term else { continue };
        let pattern = match term {
            AndroidText::Exact(text) => format!("^{}$", regex::escape(text)),
            AndroidText::Pattern { regex, flags } => {
                ensure!(
                    flags.chars().all(|c| "gimsuy".contains(c)),
                    "invalid Android regex flags"
                );
                let flags = flags
                    .chars()
                    .filter(|c| "ims".contains(*c))
                    .collect::<String>();
                if flags.is_empty() {
                    regex.clone()
                } else {
                    format!("(?{flags}){regex}")
                }
            }
        };
        ensure!(pattern.len() <= 4096, "Android selector too long");
        value[name] = json!(pattern);
    }
    for (key, v) in [
        ("enabled", selector.enabled),
        ("clickable", selector.clickable),
        ("longClickable", selector.long_clickable),
        ("scrollable", selector.scrollable),
        ("checkable", selector.checkable),
        ("checked", selector.checked),
        ("mixed", selector.mixed),
        ("focused", selector.focused),
        ("focusable", selector.focusable),
        ("selected", selector.selected),
    ] {
        if let Some(v) = v {
            value[key] = json!(v)
        }
    }
    if let Some(depth) = selector.depth {
        value["depth"] = json!(depth)
    }
    for (name, condition) in [
        ("hasChild", &selector.has_child),
        ("hasDescendant", &selector.has_descendant),
    ] {
        if let Some(child) = condition {
            value[name] = json!({"androidSelector":wire_selector(&child.selector,depth+1)?});
            if name == "hasDescendant"
                && let Some(max) = child.max_depth
            {
                value[name]["maxDepth"] = json!(max)
            }
        }
    }
    Ok(value)
}
