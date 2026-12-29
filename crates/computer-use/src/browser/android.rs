//! Android test devices selected by the embedding host. The desktop
//! speaks ADB's local server protocol itself. No adb process, USB
//! enumeration, device pairing or driver installation occurs here.
mod adb;
pub use super::client::android::{
    AndroidConnectOptions, PlaywrightAndroidDevice, PlaywrightAndroidSocket,
    PlaywrightAndroidWebView,
};
pub use super::server::AndroidServer;
mod input;
mod launch;
mod selector;
mod ui;
pub use input::{AndroidAction, AndroidDirection, AndroidPoint};
pub use launch::{AndroidBrowser, AndroidLaunch};
pub use selector::{
    AndroidBounds, AndroidElementInfo, AndroidRelation, AndroidSelector, AndroidText,
};

use super::{Browser, Wire};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::watch,
    time::timeout,
};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const MAX_BODY: usize = 64 << 20;

/// Grants for one dedicated, already authenticated test device. The
/// default grant allows identification only. Strings in command and
/// socket lists are complete literal values, never prefixes or globs.
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AndroidOptions {
    pub serial: String,
    #[serde(default)]
    pub host: Option<IpAddr>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub browser: Option<AndroidBrowser>,
    #[serde(default)]
    pub web_views: BTreeSet<String>,
    #[serde(default)]
    pub socket_names: BTreeSet<String>,
    #[serde(default)]
    pub screenshot: bool,
    /// Packages whose foreground accessibility trees and input may be used.
    #[serde(default)]
    pub ui: BTreeSet<String>,
    #[serde(default)]
    pub shell: BTreeSet<String>,
    #[serde(default)]
    pub open: BTreeSet<String>,
    #[serde(default)]
    pub push: BTreeSet<String>,
    /// SHA-256 digests of test packages, each with its exact permitted
    /// package manager options. No unlisted APK can be installed.
    #[serde(default)]
    pub install_apks: BTreeMap<String, Vec<String>>,
}

impl AndroidOptions {
    /// Pin the loopback server. A script cannot redirect the host to
    /// another address by choosing a device name or changing a DNS entry.
    pub fn address(&self) -> Result<SocketAddr> {
        let host = self.host.unwrap_or(Ipv4Addr::LOCALHOST.into());
        let port = self.port.unwrap_or(5037);
        ensure!(
            host.is_loopback() && port != 0,
            "expected a local ADB server"
        );
        ensure!(
            !self.serial.is_empty()
                && self.serial.len() <= 256
                && !self.serial.chars().any(char::is_whitespace),
            "expected an Android device serial"
        );
        Ok(SocketAddr::new(host, port))
    }

    pub(super) fn stream_command(&self, command: &str) -> Result<&str> {
        let command = self
            .open
            .get(command)
            .context("Android socket not authorized")?;
        ensure!(
            command.starts_with("shell:")
                || command.starts_with("exec:")
                || command.starts_with("localabstract:"),
            "unsupported Android stream"
        );
        Ok(command)
    }

    pub(super) fn destination(&self, path: &str, bytes: &[u8], mode: u32) -> Result<&str> {
        let path = self
            .push
            .get(path)
            .context("Android destination not authorized")?;
        ensure!(
            path.strip_prefix("/data/local/tmp/")
                .is_some_and(|name| !name.is_empty()
                    && !name.starts_with('.')
                    && !name.contains(['/', ',', '\0', '\r', '\n'])),
            "expected an Android test filename"
        );
        ensure!(
            mode <= 0o777 && bytes.len() <= MAX_BODY,
            "invalid Android file mode or size"
        );
        Ok(path)
    }

    pub(super) fn package_args(&self, bytes: &[u8], args: Option<&[String]>) -> Result<&[String]> {
        ensure!(
            !bytes.is_empty() && bytes.len() <= MAX_BODY,
            "invalid Android package size"
        );
        let digest = format!("{:x}", Sha256::digest(bytes));
        let allowed = self
            .install_apks
            .get(&digest)
            .context("Android package not authorized")?;
        ensure!(
            args.is_none_or(|a| a == allowed)
                && allowed.iter().all(|v| !v.is_empty()
                    && v.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-._=:".contains(&b)))
                && !allowed.iter().any(|s| s == "-S"),
            "Android package options must match the host preset"
        );
        Ok(allowed)
    }
}

/// The ADB transport ID identifies one attachment, even when a new
/// emulator later appears with the same serial number. A disconnected
/// device is never reselected by name.
pub struct AndroidDevice {
    pub(super) grant: AndroidOptions,
    target: adb::Target,
    model: String,
    browser: tokio::sync::Mutex<Option<super::wire::WeakWire>>,
    display: tokio::sync::Mutex<Option<ui::Display>>,
    closed: Arc<watch::Sender<bool>>,
}

/// A debuggable WebView approved by package or by its exact abstract
/// socket name. Identity includes the kernel socket inode, since a PID
/// and a socket name can both be reused after the app exits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AndroidWebView {
    pub pkg: String,
    pub pid: i32,
    pub socket_name: String,
    inode: u64,
    #[serde(skip)]
    target: adb::Target,
}

/// An explicitly authorized device stream. Reads and writes are bounded.
/// Dropping the device also ends any child stream's outstanding calls.
pub struct AndroidSocket {
    stream: TcpStream,
    closed: watch::Receiver<bool>,
}

impl AndroidSocket {
    pub async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        ensure!(
            bytes.len() <= MAX_BODY,
            "Android socket write exceeds 64 MiB"
        );
        tokio::select! {
            biased;
            _=self.closed.wait_for(|v|*v)=>anyhow::bail!("Android device closed"),
            result=self.stream.write_all(bytes)=>Ok(result?),
        }
    }

    /// Return the next available bytes, or an empty vector at EOF.
    pub async fn read(&mut self) -> Result<Vec<u8>> {
        let mut bytes = vec![0; 64 << 10];
        let n = tokio::select! {
            biased;
            _=self.closed.wait_for(|v|*v)=>0,
            result=self.stream.read(&mut bytes)=>result?,
        };
        bytes.truncate(n);
        Ok(bytes)
    }
    pub async fn close(mut self) -> Result<()> {
        Ok(self.stream.shutdown().await?)
    }
}

impl AndroidDevice {
    /// Open only the transport selected by this grant. Offline and
    /// unauthorized transports are absent from the result.
    pub async fn find(grant: AndroidOptions) -> Result<Option<Self>> {
        timeout(COMMAND_TIMEOUT, async {
            let Some((target, closed)) = adb::Target::find(grant.address()?, &grant.serial).await?
            else {
                return Ok(None);
            };
            let model = target.exec("getprop ro.product.model", 4096).await?;
            let model = std::str::from_utf8(&model)?.trim().to_owned();
            ensure!(
                !model.is_empty() && !model.chars().any(char::is_control),
                "invalid device model"
            );
            ensure!(!*closed.borrow(), "Android device disconnected");
            Ok(Some(Self {
                grant,
                target,
                model,
                browser: Default::default(),
                display: Default::default(),
                closed,
            }))
        })
        .await
        .context("timed out identifying Android device")?
    }
    pub fn serial(&self) -> &str {
        &self.grant.serial
    }
    pub fn model(&self) -> &str {
        &self.model
    }
    /// Wait for device loss or explicit close without polling ADB.
    pub async fn wait_closed(&self) {
        let _ = self.closed.subscribe().wait_for(|v| *v).await;
    }
    pub fn is_closed(&self) -> bool {
        *self.closed.borrow()
    }

    /// Retire the connection without stopping any app or the ADB server.
    pub fn close(&self) {
        self.closed.send_replace(true);
        if let Ok(mut slot) = self.display.try_lock() {
            slot.take();
        }
    }

    async fn perform<T>(&self, op: impl Future<Output = Result<T>>) -> Result<T> {
        let mut closed = self.closed.subscribe();
        tokio::select! {
            biased;
            _=closed.wait_for(|v|*v)=>anyhow::bail!("Android device closed"),
            result=timeout(COMMAND_TIMEOUT,op)=>result.context("Android command timed out")?,
        }
    }

    /// Run one of the host's literal fixture commands. The value sent
    /// to the device always comes from the trusted grant.
    pub async fn shell(&self, command: &str) -> Result<Vec<u8>> {
        let command = self
            .grant
            .shell
            .get(command)
            .context("Android command not authorized")?;
        self.perform(self.target.exec(command, MAX_BODY)).await
    }

    /// Only local fixture services and explicitly named shell processes
    /// are exposed. Host protocol commands cannot select a new device.
    pub async fn open(&self, command: &str) -> Result<AndroidSocket> {
        let command = self.grant.stream_command(command)?;
        Ok(AndroidSocket {
            stream: self.perform(self.target.service(command)).await?,
            closed: self.closed.subscribe(),
        })
    }

    /// Capture the Android display in the platform's lossless PNG format.
    pub async fn screenshot(&self) -> Result<Vec<u8>> {
        ensure!(self.grant.screenshot, "Android screenshots not authorized");
        let bytes = self
            .perform(self.target.exec("screencap -p", MAX_BODY))
            .await?;
        ensure!(
            bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
            "Android screenshot unavailable"
        );
        Ok(bytes)
    }

    /// Write only to a predeclared file in the test device's temporary
    /// directory. The protocol uses binary frames, never shell redirection.
    pub async fn push(&self, bytes: &[u8], path: &str, mode: u32) -> Result<()> {
        let path = self.grant.destination(path, bytes, mode)?;
        self.perform(self.target.push(path, bytes, mode)).await
    }

    /// Package manager arguments are part of the host's approval of
    /// the APK. Never concatenate a caller's arguments into a command.
    pub async fn install_apk(&self, bytes: &[u8], args: Option<&[String]>) -> Result<()> {
        let allowed = self.grant.package_args(bytes, args)?;
        let command = format!(
            "exec:cmd package install {} -S {}",
            allowed.join(" "),
            bytes.len()
        );
        self.perform(async {
            let mut stream = self.target.service(&command).await?;
            stream.write_all(bytes).await?;
            let reply = adb::read_body(stream, 64 << 10).await?;
            ensure!(
                std::str::from_utf8(&reply)?.trim() == "Success",
                "Android package manager rejected the installation"
            );
            Ok(())
        })
        .await
    }
}

impl AndroidDevice {
    // ADB's process change stream is a wakeup only. Never expose the
    // PID list or treat membership as authorization. Resolve fresh
    // sockets against the original device grant after each change.
    pub(super) async fn web_view_changes(
        &self,
        tx: tokio::sync::mpsc::Sender<Vec<AndroidWebView>>,
    ) -> Result<()> {
        if self.grant.web_views.is_empty() && self.grant.socket_names.is_empty() {
            return Ok(());
        }
        let mut stream = self.perform(self.target.service("track-jdwp")).await?;
        loop {
            adb::frame(&mut stream).await?;
            // A process can appear before its WebView has opened the
            // debugging socket. Coalesce a burst and allow startup to settle.
            for ms in [150, 850] {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                if tx.send(self.web_views().await?).await.is_err() {
                    return Ok(());
                }
            }
        }
    }

    /// Discover only WebViews that have enabled debugging in an
    /// authorized package. A socket can also be named explicitly for
    /// embedders that do not put a PID in the abstract socket name.
    pub async fn web_views(&self) -> Result<Vec<AndroidWebView>> {
        self.perform(async {
            if self.grant.web_views.is_empty() && self.grant.socket_names.is_empty() {
                return Ok(vec![]);
            }
            let sockets = self.target.exec("cat /proc/net/unix", 4 << 20).await?;
            let processes = if self.grant.web_views.is_empty() {
                vec![]
            } else {
                self.target.exec("ps -A -o PID,NAME", 2 << 20).await?
            };
            let names: BTreeMap<i32, &str> = std::str::from_utf8(&processes)?
                .lines()
                .filter_map(|line| {
                    let mut fields = line.split_ascii_whitespace();
                    let pid = fields.next()?.parse().ok()?;
                    let name = fields.next()?;
                    Some((pid, name))
                })
                .collect();
            let mut views = vec![];
            for line in std::str::from_utf8(&sockets)?.lines() {
                let mut fields = line.split_ascii_whitespace();
                // A listening stream has the accept flag and no peer.
                if fields.nth(3) != Some("00010000")
                    || fields.next() != Some("0001")
                    || fields.next() != Some("01")
                {
                    continue;
                }
                let Some(inode) = fields.next().and_then(|id| id.parse().ok()) else {
                    continue;
                };
                let Some(name) = fields.next().and_then(|n| n.strip_prefix('@')) else {
                    continue;
                };
                if fields.next().is_some() || !valid_socket(name) {
                    continue;
                }
                let pid = name
                    .strip_prefix("webview_devtools_remote_")
                    .and_then(|tail| tail.split('_').next())
                    .and_then(|s| s.parse::<i32>().ok())
                    .filter(|pid| *pid > 0)
                    .unwrap_or(-1);
                let pkg = names.get(&pid).copied().unwrap_or_default();
                if !self.grant.socket_names.contains(name)
                    && (pkg.is_empty() || !self.grant.web_views.contains(pkg))
                {
                    continue;
                }
                ensure!(views.len() < 128, "too many Android WebViews");
                views.push(AndroidWebView {
                    pkg: pkg.to_owned(),
                    pid,
                    socket_name: name.to_owned(),
                    inode,
                    target: self.target,
                });
            }
            Ok(views)
        })
        .await
    }

    /// Attach over an ADB abstract stream directly. No TCP forward,
    /// externally reachable debugging port or shared browser discovery
    /// service is created. An expired identity cannot target a new app.
    pub async fn connect_to_web_view(&self, view: &AndroidWebView) -> Result<Browser> {
        self.perform(async {
            ensure!(
                self.web_views().await?.contains(view),
                "Android WebView closed or replaced"
            );
            let socket = self
                .target
                .service(&format!("localabstract:{}", view.socket_name))
                .await?;
            ensure!(
                self.web_views().await?.contains(view),
                "Android WebView changed during connection"
            );
            let browser = self.connect_browser(socket).await?;
            browser.restore_web_view(&browser.selected).await?;
            Ok(browser)
        })
        .await
    }

    async fn connect_browser(&self, socket: TcpStream) -> Result<Browser> {
        let (ws, _) =
            tokio_tungstenite::client_async("ws://localhost/devtools/browser", socket).await?;
        let wire = Wire::start(DeviceWire {
            ws,
            closed: self.closed.subscribe(),
        });
        let mut browser = Browser::from_cdp(wire, false, None).await?;
        if browser.selected.is_empty() {
            browser.selected = browser
                .wire
                .wait(|s| {
                    s.targets
                        .iter()
                        .find(|t| t.info.kind == "page")
                        .map(|t| t.info.id.clone())
                })
                .await?;
        }
        browser.wait_initialized(&browser.selected).await?;
        Ok(browser)
    }
}

pub(super) fn valid_socket(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 107
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

// The browser can outlive a Rust reference to its Android device. End
// both directions at the device boundary, including a pending read on
// an idle WebView. Dropping a page never closes the whole device.
struct DeviceWire {
    ws: tokio_tungstenite::WebSocketStream<TcpStream>,
    closed: watch::Receiver<bool>,
}

impl super::wire::Transport for DeviceWire {
    async fn receive(&mut self) -> Result<Option<serde_json::Value>> {
        tokio::select! {
            biased;
            _=self.closed.wait_for(|v|*v)=>Ok(None),
            reply=self.ws.receive()=>reply,
        }
    }
    async fn send(&mut self, command: serde_json::Value) -> Result<()> {
        tokio::select! {
            biased;
            _=self.closed.wait_for(|v|*v)=>anyhow::bail!("Android device closed"),
            reply=self.ws.send(command)=>reply,
        }
    }
    async fn flush(&mut self) -> Result<()> {
        tokio::select! {
            biased;
            _=self.closed.wait_for(|v|*v)=>anyhow::bail!("Android device closed"),
            reply=self.ws.flush()=>reply,
        }
    }
    async fn close(&mut self) {
        let _ = self.ws.close(None).await;
    }
}
