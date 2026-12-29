//! The standalone Playwright endpoint owns one browser per connection.
//! Only the local host supplies process settings. A WebSocket handshake
//! selects a browser and may narrow the host's startup budget.
use super::{Channel, Incoming, MAX_CLIENTS, Request, Socket, handshake};
mod controller;
use crate::browser::server::{
    channel::Access,
    room::{Hub, Room},
};
use crate::browser::{Browser, Engine, Launch, RemoteLaunchOptions, ServerOptions};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{collections::HashSet, sync::Arc, time::Duration};
use tokio::{
    sync::watch,
    task::{JoinHandle, JoinSet},
};

/// Sharing is a property of the listening endpoint, never a client grant.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PlaywrightServerMode {
    /// Each connection owns a fresh process and disposable profile.
    #[default]
    Default,
    /// Reuse the process for sequential workers. Anyone with this endpoint
    /// can also request inspection of its active contexts via connect=first.
    Extension,
}

/// Local settings for a Playwright service. Provide one launch template
/// per allowed engine family. An omitted family cannot be requested.
/// Each template must use a disposable browser profile.
#[derive(Clone)]
pub struct PlaywrightServerOptions {
    pub endpoint: ServerOptions,
    pub mode: PlaywrightServerMode,
    /// Exact Host header values. Empty requires the advertised authority.
    pub allowed_hosts: Vec<String>,
    pub max_clients: usize,
    pub browsers: Vec<Launch>,
    /// Optional host-managed Chrome or Edge pool. The WebSocket client
    /// cannot specify a hub URL, capabilities or authorization headers.
    pub grid: Option<crate::browser::SeleniumGrid>,
    pub slow_mo: Duration,
}

impl Default for PlaywrightServerOptions {
    fn default() -> Self {
        Self {
            endpoint: ServerOptions::default(),
            mode: PlaywrightServerMode::Default,
            allowed_hosts: vec![],
            grid: None,
            max_clients: MAX_CLIENTS,
            browsers: [Engine::Chromium, Engine::Firefox, Engine::WebKit]
                .into_iter()
                .map(|browser| Launch {
                    browser,
                    ..Default::default()
                })
                .collect(),
            slow_mo: Duration::ZERO,
        }
    }
}

/// A private, loopback Playwright endpoint. No process starts until a
/// client completes the WebSocket handshake. Dropping the handle stops
/// accepting clients. Use [Self::close] to wait for their browsers to exit.
pub struct PlaywrightServer {
    endpoint: String,
    stop: watch::Sender<()>,
    task: JoinHandle<Result<()>>,
}

impl PlaywrightServer {
    pub async fn listen(mut options: PlaywrightServerOptions) -> Result<Self> {
        if !options.allowed_hosts.is_empty() {
            options.endpoint.allowed_hosts = std::mem::take(&mut options.allowed_hosts);
        }
        ensure!(
            (1..=256).contains(&options.max_clients),
            "expected 1 to 256 browser clients"
        );
        ensure!(
            !options.browsers.is_empty(),
            "at least one browser is required"
        );
        let mut families = HashSet::new();
        for launch in &options.browsers {
            ensure!(
                families.insert(launch.browser.family()),
                "duplicate browser family"
            );
            ensure!(
                options.grid.is_none() || launch.browser.family() == "chromium",
                "Grid requires a Chromium launch template"
            );
            ensure!(
                launch.profile.is_none(),
                "run-server requires disposable browser profiles"
            );
        }
        let (socket, endpoint) = Socket::open_path(&options.endpoint, false, true).await?;
        let (stop, shutdown) = watch::channel(());
        let task = tokio::spawn(serve(socket, Arc::new(options), shutdown));
        Ok(Self {
            endpoint,
            stop,
            task,
        })
    }

    pub fn ws_endpoint(&self) -> &str {
        &self.endpoint
    }

    pub async fn wait_closed(&self) {
        self.stop.closed().await;
    }

    pub async fn close(self) -> Result<()> {
        self.stop.send_replace(());
        self.task
            .await
            .context("browser service stopped unexpectedly")?
    }
}

async fn serve(
    mut socket: Socket,
    options: Arc<PlaywrightServerOptions>,
    mut shutdown: watch::Receiver<()>,
) -> Result<()> {
    let mut peers = JoinSet::new();
    let extension =
        (options.mode == PlaywrightServerMode::Extension).then(|| Arc::new(Extension::default()));
    let (stop, closing) = watch::channel(());
    // Leave excess connections in the OS listen queue. There is no
    // unbounded collection of waiting tasks or partially read handshakes.
    let result = loop {
        tokio::select! {
            biased;
            _ = shutdown.changed() => break Ok(()),
            _ = async { extension.as_ref().unwrap().hub.stop.notified().await }, if extension.is_some()=>break Ok(()),
            _ = peers.join_next(), if !peers.is_empty() => {},
            incoming = socket.accept(), if peers.len() < options.max_clients => {
                let incoming = match incoming { Ok(i) => i, Err(e) => break Err(e) };
                peers.spawn(connect(incoming, options.clone(), closing.clone(), extension.clone()));
            }
        }
    };
    drop(socket);
    drop(stop);
    while peers.join_next().await.is_some() {}
    if let Some(pool) = extension {
        pool.close().await;
    }
    result
}

// Extension workers serialize their checkouts, while an explicit
// inspector may join during a running test. Browser ownership never
// passes to a worker, and each endpoint has its own registry.
#[derive(Default)]
struct Extension {
    hub: Arc<Hub>,
    worker: tokio::sync::Mutex<()>,
    entries: tokio::sync::Mutex<Vec<Entry>>,
}

struct Entry {
    browser: Browser,
    room: Room,
}

impl Extension {
    async fn checkout(
        &self,
        start: Start,
        options: &PlaywrightServerOptions,
    ) -> Result<(Browser, Access)> {
        let mut entries = self.entries.lock().await;
        entries.retain(|e| e.browser.connected());
        let index = entries.iter().position(|e| {
            let engine = e.browser.engine();
            if start.inspect {
                engine.family() == start.launch.browser.family()
            } else {
                engine == start.launch.browser
            }
        });
        let entry = if let Some(index) = index {
            &entries[index]
        } else {
            let browser = Box::pin(options.launch(start.launch)).await?;
            entries.push(Entry {
                browser,
                room: Room::new(self.hub.clone()),
            });
            self.hub.changed.notify_one();
            entries.last().unwrap()
        };
        if !start.inspect {
            entry.browser.set_slow_mo(start.slow_mo);
        }
        let access = Access {
            member: Some(entry.room.member(start.inspect)),
            ..Default::default()
        };
        Ok((entry.browser.guest_view(false), access))
    }

    async fn close(&self) {
        let entries = std::mem::take(&mut *self.entries.lock().await);
        futures_util::future::join_all(
            entries
                .into_iter()
                .map(|entry| Box::pin(entry.browser.close())),
        )
        .await;
    }
}

impl PlaywrightServerOptions {
    async fn launch(&self, template: Launch) -> Result<Browser> {
        if let Some(grid) = &self.grid {
            Box::pin(Browser::launch_grid(grid.clone(), template)).await
        } else {
            Box::pin(Browser::launch_for_server(template)).await
        }
    }
}

struct Start {
    inspect: bool,
    network: Option<crate::browser::client::forward::Rules>,
    launch: Launch,
    slow_mo: Duration,
}

impl Start {
    fn parse(
        request: &Request,
        path: &str,
        options: &PlaywrightServerOptions,
    ) -> Result<Option<Self>> {
        ensure!(request.uri().path() == path, "unknown browser endpoint");
        let query = request.uri().query().unwrap_or_default();
        if query == "debug-controller" {
            ensure!(
                options.mode == PlaywrightServerMode::Extension,
                "debug controller requires extension mode"
            );
            return Ok(None);
        }
        let field = |key: &str, header: &str| -> Result<Option<String>> {
            let mut fields =
                url::form_urlencoded::parse(query.as_bytes()).filter(|(name, _)| name == key);
            let first = fields.next();
            ensure!(fields.next().is_none(), "duplicate browser parameter");
            if let Some((_, value)) = first
                && !value.is_empty()
            {
                return Ok(Some(value.into_owned()));
            }
            let mut values = request.headers().get_all(header).iter();
            let value = values.next().map(|v| v.to_str()).transpose()?;
            ensure!(values.next().is_none(), "duplicate browser header");
            Ok(value.filter(|s| !s.is_empty()).map(str::to_owned))
        };
        let network = field("proxy", "x-playwright-proxy")?
            .as_deref()
            .map(crate::browser::client::forward::Rules::parse)
            .transpose()?;
        let mut inspect = false;
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            if key == "connect" {
                ensure!(
                    !inspect && options.mode == PlaywrightServerMode::Extension && value == "first",
                    "connect=first requires an extension server"
                );
                inspect = true;
            }
            ensure!(
                key != "debug-controller",
                "unexpected debug controller parameters"
            );
        }
        let name = field("browser", "x-playwright-browser")?;
        let mut launch = options
            .browsers
            .iter()
            .find(|b| b.browser.family() == name.as_deref().unwrap_or("chromium"))
            .context("browser family unavailable")?
            .clone();
        // Playwright clients send the entire launch configuration, even
        // when the server ignores local process switches. Select fields
        // before deserialization. Never interpret remote paths or env.
        let mut settings = RemoteLaunchOptions::default();
        if let Some(raw) = field("launch-options", "x-playwright-launch-options")? {
            ensure!(raw.len() <= 16 << 10, "launch options exceed 16 KiB");
            let mut value: Value = serde_json::from_str(&raw)?;
            value
                .as_object_mut()
                .context("expected browser launch options")?
                .retain(|key, _| {
                    matches!(
                        key.as_str(),
                        "headless" | "channel" | "timeout" | "slowMo" | "proxy"
                    )
                });
            settings = serde_json::from_value(value)?;
            settings.validate(launch.browser)?;
        }
        if let Some(channel) = settings.channel {
            if launch.browser == Engine::Chromium && launch.executable.is_none() {
                launch.browser = channel;
            } else {
                ensure!(
                    launch.browser == channel,
                    "requested channel differs from the host selection"
                );
            }
        }
        if let Some(headless) = settings.headless {
            launch.headed = !headless;
        }
        if let Some(ms) = settings.timeout.filter(|v| *v > 0) {
            let budget = launch.timeout.unwrap_or(30_000);
            launch.timeout = Some(if budget == 0 { ms } else { ms.min(budget) });
        }
        if launch.proxy.is_none() {
            ensure!(
                settings.proxy.is_none() || options.mode == PlaywrightServerMode::Default,
                "a reused browser requires a host-configured proxy"
            );
            launch.proxy = settings.proxy;
        }
        ensure!(
            network.is_none()
                || (options.mode == PlaywrightServerMode::Default
                    && options.grid.is_none()
                    && launch.proxy.is_none()),
            "exposeNetwork requires a dedicated local browser without a launch proxy"
        );
        let slow_mo = settings
            .slow_mo
            .map(|v| Duration::from_secs_f64(v / 1000.0))
            .unwrap_or(options.slow_mo);
        Ok(Some(Self {
            inspect,
            network,
            launch,
            slow_mo,
        }))
    }
}

async fn connect(
    incoming: Incoming,
    options: Arc<PlaywrightServerOptions>,
    mut shutdown: watch::Receiver<()>,
    extension: Option<Arc<Extension>>,
) -> Result<()> {
    let Incoming::Web(stream, authority, path, allowed) = incoming else {
        unreachable!("run-server accepts only WebSocket connections")
    };
    let (socket, start) = tokio::select! {
        _ = shutdown.changed() => return Ok(()),
        result = handshake(stream, &authority, &allowed, |req| Start::parse(req, &path, &options)) => result?,
    };
    let Some(mut start) = start else {
        let pool = extension.context("extension endpoint closed")?;
        return tokio::select! {
            _=shutdown.changed()=> Ok(()),
            result=Box::pin(controller::serve(socket, &pool, &options))=>result,
        };
    };
    let (_published, visible) = watch::channel(HashSet::new());
    if let Some(pool) = extension {
        let _worker = if start.inspect {
            None
        } else {
            Some(tokio::select! {
                _ = shutdown.changed() => return Ok(()),
                guard = pool.worker.lock()=>guard,
            })
        };
        let (guest, access) = tokio::select! {
            _ = shutdown.changed() => return Ok(()),
            result = Box::pin(pool.checkout(start, &options)) => result?,
        };
        return Box::pin(Channel::serve(guest, socket, shutdown, visible, access)).await;
    }
    let mut access = Access::default();
    if let Some(rules) = start.network {
        let (proxy, forward) = crate::browser::server::forward::Forward::open(rules).await?;
        start.launch.proxy = Some(proxy);
        access.forward = Some(forward);
    }
    let browser = tokio::select! {
        _ = shutdown.changed() => return Ok(()),
        result = Box::pin(options.launch(start.launch)) => result?,
    };
    browser.set_slow_mo(start.slow_mo);
    let result = Box::pin(Channel::serve(
        browser.guest_view(false),
        socket,
        shutdown,
        visible,
        access,
    ))
    .await;
    // Keep process ownership entirely outside the channel. A transport
    // error is just as final for this browser as an explicit close.
    let closed = Box::pin(browser.close()).await;
    result.and(closed)
}
