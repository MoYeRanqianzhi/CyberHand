//! A Playwright channel endpoint is an explicit grant of browser control.
//! Launch grants new, isolated contexts. Binding an existing browser also
//! publishes its current contexts. Neither gives a peer the process handle,
//! host filesystem or another peer's private contexts.
mod android;
pub use android::AndroidServer;
mod api;
mod artifact;
mod binding;
mod cdp;
mod channel;
pub(super) mod debugger;
mod driver;
mod electron;
pub use driver::{
    DriverSignals, LaunchSignals, run_playwright_driver, run_playwright_driver_with_android,
};
mod events;
pub(super) mod expect;
mod forward;
pub(super) use forward::Guard;
mod handlers;
mod network;
mod operations;
mod recorder;
pub(super) use recorder::{ContextRecording, Inspector, parse_locator, replay_options};
pub use recorder::{
    RecordedProgram, RecorderContextOptions, RecorderLaunchOptions, RecorderLocation, RecorderMode,
    RecorderOptions, RecorderOutput,
};
mod recording;
mod relay;
mod reuse;
mod room;
mod route;
mod screencast;
mod selector;
pub(super) use selector::{read_portable, read_steps};
pub(super) mod serialized;
mod socket;
#[cfg(test)]
mod tests;
mod transport;
mod upload;
pub(super) use transport::Pipe;
pub use transport::demand::{PlaywrightServer, PlaywrightServerMode, PlaywrightServerOptions};

use super::{Browser, Launch};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{sync::watch, task::JoinHandle, time::timeout};
use uuid::Uuid;

/// By default a launched server uses a random loopback WebSocket. A bound
/// browser uses a local pipe unless a host, port or WebSocket path is given.
/// The endpoint grants full control of the published pages. Keep it private.
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct ServerOptions {
    pub host: Option<String>,
    pub port: Option<u16>,
    pub ws_path: Option<String>,
    /// Exact Host values accepted by a reverse proxy. When omitted
    /// clients must address the advertised loopback authority.
    pub allowed_hosts: Vec<String>,
    /// Descriptive labels held by the owner. No directory is opened and
    /// no endpoint is written to a system-wide discovery registry.
    pub workspace_dir: Option<String>,
    pub metadata: Option<Value>,
}

/// Owns the browser process and the isolated endpoint. Closing a client
/// connection never consumes this owner. Dropping the owner retires both.
pub struct BrowserServer {
    browser: Browser,
    endpoint: String,
}

impl BrowserServer {
    /// Launch a separate process. Each client starts with no contexts.
    pub async fn launch(options: Launch, server: ServerOptions) -> Result<Self> {
        let browser = Box::pin(Browser::launch_for_server(options)).await?;
        Self::publish(browser, server).await
    }

    /// Publish an isolated endpoint backed by an owned Grid allocation.
    /// Each connection can only create and control its own contexts.
    pub async fn launch_grid(
        grid: super::SeleniumGrid,
        options: Launch,
        server: ServerOptions,
    ) -> Result<Self> {
        let browser = Box::pin(Browser::launch_grid(grid, options)).await?;
        Self::publish(browser, server).await
    }

    async fn publish(mut browser: Browser, server: ServerOptions) -> Result<Self> {
        let endpoint = match browser.bind_isolated(server).await {
            Ok(endpoint) => endpoint,
            Err(error) => {
                let _ = Box::pin(browser.close()).await;
                return Err(error);
            }
        };
        Ok(Self { browser, endpoint })
    }
    pub fn ws_endpoint(&self) -> &str {
        &self.endpoint
    }
    /// Apply the same action delay to every guest of this process.
    pub fn set_slow_mo(&self, delay: Duration) {
        self.browser.set_slow_mo(delay);
    }
    pub fn process_id(&self) -> Option<u32> {
        self.browser.process_id()
    }
    pub fn connected(&self) -> bool {
        self.browser.connected() && self.browser.is_bound()
    }
    /// Resolves on process exit or loss of the native transport.
    pub async fn wait_closed(&self) {
        let _ = self.browser.wire.wait::<()>(|_| None).await;
    }
    pub async fn close(self) -> Result<()> {
        self.browser.close().await
    }
    pub async fn kill(self) -> Result<()> {
        self.browser.kill_owned().await
    }
}

pub(super) struct Listener {
    title: String,
    options: ServerOptions,
    stop: watch::Sender<()>,
    published: watch::Sender<HashSet<String>>,
    activity: Activity,
    task: JoinHandle<Result<()>>,
}

impl Listener {
    pub(super) fn retire(&self, native: &str) {
        // The original grant is tied to a native context, never the
        // reusable name a host assigns to the next one.
        self.published.send_if_modified(|ids| ids.remove(native));
    }
}

type Published = watch::Receiver<HashSet<String>>;

// Starting a listener is a synchronous handoff. The local SDK can host
// another channel, but that channel receives no driver capabilities.
fn serve_bound(
    socket: transport::Socket,
    template: Browser,
    shutdown: watch::Receiver<()>,
    visible: Published,
    activity: Activity,
) -> JoinHandle<Result<()>> {
    tokio::spawn(socket.serve(template, shutdown, visible, activity))
}

// An embedding host may reap idle sessions on its own timer. Connections
// keep a session alive without sending synthetic commands or heartbeats.
#[derive(Clone)]
struct Activity(Arc<Mutex<(usize, Instant)>>);

struct Visit(Activity);
impl Activity {
    fn enter(self) -> Visit {
        self.0.lock().unwrap().0 += 1;
        Visit(self)
    }
}

impl Drop for Visit {
    fn drop(&mut self) {
        let mut state = self.0.0.lock().unwrap();
        state.0 -= 1;
        state.1 = Instant::now();
    }
}

impl Browser {
    /// Return only an owned child ID. Attached user browsers have none.
    pub fn process_id(&self) -> Option<u32> {
        self.process.as_ref()?.leader.id()
    }
    /// Immediately retire an owned child, waiting for process termination.
    /// A browser attached via CDP or an extension is never eligible.
    pub async fn kill_owned(mut self) -> Result<()> {
        self.unbind().await?;
        // Grid owns the native process. Its session release is the
        // only termination authority granted by that allocation.
        if let Some(lease) = self.grid.take() {
            return lease.release().await;
        }
        let process = self
            .process
            .as_mut()
            .context("this connection does not own a browser process")?;
        timeout(Duration::from_secs(10), process.leader.kill())
            .await
            .context("browser did not exit")?
    }
    /// Share the current profile and named contexts over a local endpoint.
    /// Closing a published context revokes it for existing and future
    /// clients. A new context stays private even when its name is reused.
    /// New contexts opened by a client remain private to that connection.
    /// The title is for identification, never a path or an access token.
    pub async fn bind(&mut self, title: &str, options: ServerOptions) -> Result<String> {
        ensure!(!self.guest, "a guest cannot republish a browser");
        self.listen(title.into(), options, true, None).await
    }
    /// Publish only new isolated contexts, leaving existing pages private.
    pub async fn bind_isolated(&mut self, options: ServerOptions) -> Result<String> {
        ensure!(
            self.owned(),
            "an isolated server requires a launched browser"
        );
        self.listen(String::new(), options, false, None).await
    }
    /// Return owner-supplied labels without exposing the endpoint.
    pub fn server_info(&self) -> Option<(&str, &ServerOptions)> {
        self.server
            .as_ref()
            .filter(|s| !s.task.is_finished())
            .map(|s| (s.title.as_str(), &s.options))
    }
    pub fn is_bound(&self) -> bool {
        self.server_info().is_some()
    }

    /// Report current clients and the start of the last idle period.
    /// The timestamp is current while at least one client is connected.
    pub fn server_activity(&self) -> Option<(usize, Instant)> {
        let listener = self.server.as_ref()?;
        let (count, last) = *listener.activity.0.lock().unwrap();
        Some((count, if count == 0 { last } else { Instant::now() }))
    }
    async fn listen(
        &mut self,
        title: String,
        options: ServerOptions,
        shared: bool,
        excluded: Option<&str>,
    ) -> Result<String> {
        ensure!(
            !shared || !title.trim().is_empty() && title.len() <= 512,
            "provide a browser server title"
        );
        ensure!(
            self.server.is_none() && self.connected(),
            "browser is already bound or disconnected"
        );
        ensure!(
            options
                .metadata
                .as_ref()
                .is_none_or(|v| v.is_object() && v.to_string().len() <= 64 * 1024),
            "expected server metadata object up to 64 KiB"
        );
        let (socket, endpoint) = transport::Socket::open(&options, shared).await?;
        let mut template = self.guest_view(shared);
        // A checkout may be reset for a later test without changing its
        // native partition ID. It cannot outlive its original owner.
        if let Some(key) = excluded
            && let Some(native) = template.contexts.remove(key)
        {
            template.download_dirs.remove(&native);
            if !template
                .tabs()
                .iter()
                .any(|tab| tab.id == template.selected)
            {
                template.selected.clear()
            }
        }
        let (stop, shutdown) = watch::channel(());
        let (published, visible) = watch::channel(template.contexts.values().cloned().collect());
        let activity = Activity(Arc::new(Mutex::new((0, Instant::now()))));
        let task = serve_bound(socket, template, shutdown, visible, activity.clone());
        self.server = Some(Listener {
            title,
            options,
            stop,
            published,
            activity,
            task,
        });
        Ok(endpoint)
    }
    /// Disconnect clients and stop accepting new ones. Does not close
    /// any pre-existing browser, context or page.
    pub async fn unbind(&mut self) -> Result<()> {
        if let Some(mut server) = self.server.take() {
            server.stop.send_replace(());
            (&mut server.task)
                .await
                .context("browser listener stopped unexpectedly")??;
        }
        Ok(())
    }
    // A connection can select only its own contexts plus those explicitly
    // published by the owner. Never copy a local inspector into a guest.
    fn guest_view(&self, shared: bool) -> Self {
        let mut template = self.view();
        template.inspectors.clear();
        template.guest = true;
        if shared {
            if let Ok(id) = self.context_id(None) {
                template.contexts.insert(String::new(), id);
            }
        } else {
            template.selected.clear();
            template.contexts.clear();
            template.download_dirs.clear();
        }
        template
    }
    fn peer(&self) -> Self {
        let mut view = self.view();
        view.id = Uuid::new_v4().to_string();
        view
    }
}
