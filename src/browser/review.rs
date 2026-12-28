//! An explicit local review window. The browser displaying this UI owns
//! no debugger credentials. The only live authority behind its private
//! link is a single controller and, when requested, one exact instance.
//! A frozen review grants neither input nor access to additional pages.
use super::{Browser, Controller, Instance, Launch, Pool, Slot, session_name};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use cyberhand_computer_use::{
    annotation::{Edit, Kind, annotate_png},
    browser::ReviewFrame,
};
use futures_util::{StreamExt, stream::FuturesUnordered};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header,
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    convert::Infallible,
    rc::{Rc, Weak},
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{Notify, watch},
    time::{Instant, sleep_until, timeout},
};
use uuid::Uuid;

const IDLE: Duration = Duration::from_secs(30 * 60);
const HANDOFF: Duration = Duration::from_secs(10);

// A direct command can hold the session lock throughout a long press.
// Publish only a weak cancellation handle until its future is dropped.
// Check the live document without waiting behind that same command.
// Suspended script actions drop this handle when yielding the lock.
pub(super) struct ActiveInput {
    browser: String,
    tab: String,
    document: Box<dyn Fn() -> Result<String>>,
    stop: Notify,
}

impl ActiveInput {
    pub(super) fn begin(slot: &Slot, browser: &super::Session, tab: &str) -> Result<Rc<Self>> {
        let document: Box<dyn Fn() -> Result<String>> = match browser {
            super::Session::Native(b) => Box::new(b.page(Some(tab))?.observe_document()),
            super::Session::Playwright(b) => Box::new(b.page(Some(tab))?.observe_document()),
        };
        let input = Rc::new(Self {
            browser: browser.id().to_owned(),
            tab: tab.to_owned(),
            document,
            stop: Notify::new(),
        });
        slot.input.replace(Rc::downgrade(&input));
        Ok(input)
    }

    pub(super) async fn interrupted(input: Option<&Self>) {
        match input {
            Some(input) => input.stop.notified().await,
            None => std::future::pending().await,
        }
    }
}

/// An input lease belongs to a specific viewer window and tab. Closing a
/// window or losing its connection releases every held key and button.
pub(super) struct Control {
    debugger: super::debug::Debugger,
    window: Weak<()>,
    viewer: Uuid,
    tab: String,
    until: Instant,
}

impl Drop for Control {
    fn drop(&mut self) {
        self.debugger.manual(false);
    }
}

impl Instance {
    fn release_control(&mut self) {
        if let Some(c) = self.control.take() {
            self.browser.release_input(&c.tab);
        }
    }

    pub(super) fn human_control(&mut self) -> bool {
        if self.control.as_ref().is_some_and(|c| {
            c.window.strong_count() == 0
                || c.until <= Instant::now()
                || self.browser.check_tab(&c.tab).is_err()
        }) {
            self.release_control();
        }
        self.control.is_some()
    }
}

// A daemon can host multiple independent reviews. The registry never
// stores links and a stop request cannot cross the owner's boundary.
#[derive(Default, Clone)]
pub(super) struct Panels {
    running: Rc<RefCell<BTreeMap<Uuid, Running>>>,
    pub changed: Rc<Notify>,
}
struct Running {
    owner: String,
    stop: watch::Sender<bool>,
}
struct Registration {
    registry: Panels,
    id: Uuid,
}
impl Drop for Registration {
    fn drop(&mut self) {
        self.registry.running.borrow_mut().remove(&self.id);
        self.registry.changed.notify_one();
    }
}

impl Panels {
    pub fn empty(&self) -> bool {
        self.running.borrow().is_empty()
    }
    pub async fn stop(&self, owner: &Controller, p: &Value) -> Result<Value> {
        let target = p
            .get("reviewId")
            .map(|id| {
                Uuid::parse_str(id.as_str().context("invalid review ID")?)
                    .context("invalid review ID")
            })
            .transpose()?;
        let list = self
            .running
            .borrow()
            .iter()
            .filter(|(id, r)| r.owner == owner.key && target.is_none_or(|t| t == **id))
            .map(|(_, r)| r.stop.clone())
            .collect::<Vec<_>>();
        for tx in &list {
            let _ = tx.send(true);
        }
        for tx in &list {
            tx.closed().await;
        }
        Ok(json!({"result":{"stopped":list.len()}}))
    }

    pub async fn start(
        &self,
        pool: &Pool,
        owner: &Controller,
        p: &Value,
    ) -> Result<(Panel, Value)> {
        ensure!(self.running.borrow().len() < 16, "too many local reviews");
        let port = p
            .get("port")
            .map(|v| {
                v.as_u64()
                    .and_then(|n| u16::try_from(n).ok())
                    .context("expected port 0..65535")
            })
            .transpose()?
            .unwrap_or(0);
        if let Some(host) = p.get("host") {
            ensure!(
                host == "127.0.0.1" || host == "localhost",
                "the review server listens only on loopback"
            );
        }
        let annotate = p["annotate"] == true;
        let pinned = annotate
            || p.get("session").is_some()
            || p.get("browserId").is_some()
            || p.get("tab").is_some();
        let name = session_name(p)?;
        let mut launch = Launch {
            headed: true,
            ..Default::default()
        };
        let mut pinned_id = None;
        let mut frozen = None;
        let slots = pool
            .0
            .borrow()
            .iter()
            .filter(|((key, n), _)| key == &owner.key && (!pinned || n == name))
            .map(|(_, v)| v.clone())
            .collect::<Vec<_>>();
        ensure!(
            !slots.is_empty(),
            "no session for this controller. Open one first"
        );
        for slot in slots {
            let state = if pinned {
                slot.state.lock().await
            } else if let Ok(s) = slot.state.try_lock() {
                s
            } else {
                continue;
            };
            let Some(instance) = state.as_ref() else {
                continue;
            };
            // Newly launched UI windows never inherit credentials, proxy,
            // extensions, browser flags or a persistent user profile.
            launch.browser = instance.profile.launch.browser;
            launch.executable = instance.profile.launch.executable.clone();
            if pinned {
                ensure!(
                    p.get("browserId")
                        .is_none_or(|id| id == instance.browser.id()),
                    "wrong or expired browser instance"
                );
                pinned_id = Some(instance.browser.id().to_owned());
            }
            if annotate {
                let tab = p["tab"].as_str().unwrap_or(instance.browser.selected());
                let frame = timeout(
                    Duration::from_secs(8),
                    Box::pin(instance.browser.review_frame(tab, true)),
                )
                .await
                .context("review capture timed out")??;
                let label = json!({"session":name,"controller":instance.label,"browserId":instance.browser.id(),"tab":tab,"url":instance.browser.url(tab).await?});
                ensure!(
                    instance.browser.document_id(tab)? == frame.document,
                    "document changed during review capture"
                );
                frozen = Some(Frozen {
                    slot: slot.clone(),
                    label,
                    frame,
                });
            }
            break;
        }
        ensure!(!pinned || pinned_id.is_some(), "browser session closed");
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
        let host = listener.local_addr()?.to_string();
        let secret = Uuid::new_v4().simple().to_string();
        let url = format!("http://{host}/#{secret}");
        let browser = if p["noOpen"] == true || p.get("port").is_some() {
            None
        } else {
            Some(
                Box::pin(Browser::launch(launch))
                    .await
                    .context("opening isolated review window")?,
            )
        };
        let id = Uuid::new_v4();
        let (stop, rx) = watch::channel(false);
        let registration = Registration {
            registry: self.clone(),
            id,
        };
        let mut running = self.running.borrow_mut();
        ensure!(running.len() < 16, "too many local reviews");
        running.insert(
            id,
            Running {
                owner: owner.key.clone(),
                stop,
            },
        );
        let mut summary = json!({"reviewId":id.to_string(),"url":url,"controller":owner.label,"annotate":annotate});
        if let Some(key) = &pinned_id {
            summary["browserId"] = json!(key)
        }
        let panel = Panel {
            opened: None,
            _registration: registration,
            listener,
            url,
            browser,
            stop: rx,
            timeout: p
                .get("timeout")
                .map(|ms| {
                    ms.as_u64()
                        .filter(|v| *v <= 86_400_000)
                        .context("expected review timeout up to one day")
                })
                .transpose()?
                .filter(|n| *n != 0)
                .map(Duration::from_millis),
            site: Site {
                pool: pool.clone(),
                window: Rc::new(()),
                owner: owner.clone(),
                host,
                auth: format!("Bearer {secret}"),
                pinned_id,
                inspector: p["inspector"] == true,
                frozen,
                idle: Cell::new(Instant::now() + IDLE),
                lease: Cell::new(None),
                finished: RefCell::new(None),
            },
        };
        Ok((panel, summary))
    }
}

struct Frozen {
    // Retain this slot while awaiting feedback so that idle reaping
    // cannot replace it. An explicit close still revokes this review.
    slot: Slot,
    label: Value,
    frame: ReviewFrame,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mark {
    #[serde(rename = "type")]
    kind: Kind,
    points: Vec<[i32; 2]>,
    color: Option<String>,
    text: Option<String>,
}
impl Mark {
    fn edit(self) -> Result<Edit> {
        ensure!(
            matches!(
                self.kind,
                Kind::Arrow | Kind::Line | Kind::Rect | Kind::Path | Kind::Ellipse | Kind::Text
            ),
            "unsupported mark"
        );
        let mut e = Edit::new(self.kind);
        e.points = self.points;
        e.color = self.color;
        e.text = self.text;
        if self.kind == Kind::Text {
            e.size = Some(18)
        } else {
            e.width = Some(3)
        }
        Ok(e)
    }
}

impl Frozen {
    async fn check(&self) -> Result<()> {
        let guard = self.slot.state.lock().await;
        let live = guard.as_ref().context("reviewed session was closed")?;
        ensure!(
            self.label["browserId"] == live.browser.id() && live.browser.connected(),
            "reviewed browser was replaced"
        );
        live.browser.check_tab(field(&self.label, "tab")?)?;
        Ok(())
    }
    async fn render(&self, p: &Value) -> Result<Value> {
        self.check().await?;
        let list = p["annotations"]
            .as_array()
            .context("expected annotations")?;
        ensure!(list.len() <= 128, "at most 128 annotations");
        let notes = p["notes"].as_str().unwrap_or("");
        ensure!(notes.len() <= 8192, "review notes exceed 8 KiB");
        let edits = list
            .iter()
            .map(|v| serde_json::from_value::<Mark>(v.clone())?.edit())
            .collect::<Result<Vec<_>>>()?;
        let original = STANDARD.decode(&self.frame.base64)?;
        let data = tokio::task::spawn_blocking(move || {
            annotate_png(&original, edits).map(|bytes| STANDARD.encode(bytes))
        })
        .await??;
        self.check().await?;
        let mut row = self.label.clone();
        row["result"] = json!({"mime":"image/png","snapshot":self.frame.snapshot,"annotations":list,"notes":notes});
        row["result"]["base64"] = Value::String(data);
        Ok(row)
    }
}

pub(super) struct Panel {
    opened: Option<tokio::sync::oneshot::Sender<()>>,
    _registration: Registration,
    listener: TcpListener,
    browser: Option<Browser>,
    url: String,
    stop: watch::Receiver<bool>,
    timeout: Option<Duration>,
    site: Site,
}
struct Site {
    pool: Pool,
    window: Rc<()>,
    owner: Controller,
    host: String,
    auth: String,
    pinned_id: Option<String>,
    inspector: bool,
    frozen: Option<Frozen>,
    idle: Cell<Instant>,
    lease: Cell<Option<Instant>>,
    finished: RefCell<Option<Result<Value>>>,
}

impl Panel {
    /// The host can request a graceful close without learning the link.
    /// A window is ready only after its own page has loaded.
    pub fn monitor(&mut self, opened: tokio::sync::oneshot::Sender<()>) -> watch::Sender<bool> {
        self.opened = Some(opened);
        self.stop_handle()
    }
    pub fn stop_handle(&self) -> watch::Sender<bool> {
        self._registration.registry.running.borrow()[&self._registration.id]
            .stop
            .clone()
    }
    // Poll HTTP and initial navigation together. The viewer itself is
    // a disposable browser outside every target's controller namespace.
    pub async fn run(mut self) -> Result<Value> {
        let outcome = {
            let viewing = async {
                if let Some(browser) = &self.browser {
                    let page = browser.page(None)?;
                    timeout(Duration::from_secs(15), page.goto(&self.url)).await??;
                    if let Some(opened) = self.opened.take() {
                        let _ = opened.send(());
                    }
                    page.wait_closed().await;
                    if self.site.frozen.is_some() {
                        bail!("review window closed before submission")
                    }
                    return Ok(json!({"result":{"closed":true}}));
                }
                std::future::pending().await
            };
            tokio::select! {
                _=self.stop.changed()=>if self.site.frozen.is_some(){Err(anyhow::anyhow!("review cancelled"))}else{Ok(json!({"result":{"stopped":true}}))},
                _=async{if let Some(limit)=self.timeout{tokio::time::sleep(limit).await}else{std::future::pending::<()>().await}}=>Err(anyhow::anyhow!("review timed out")),
                result=Box::pin(viewing)=>result,
                result=Box::pin(self.site.serve(&self.listener))=>result,
            }
        };
        self.site.release(true);
        drop(self.listener);
        if let Some(browser) = self.browser.take() {
            let _ = Box::pin(browser.close()).await;
        }
        outcome
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        self.release(true);
    }
}
type ResponseBody = Response<Full<Bytes>>;

fn response(code: StatusCode, content_type: &str, data: impl Into<Bytes>) -> ResponseBody {
    Response::builder().status(code)
        .header(header::CONTENT_TYPE,content_type)
        .header(header::CACHE_CONTROL,"no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS,"nosniff")
        .header(header::REFERRER_POLICY,"no-referrer")
        .header(header::X_FRAME_OPTIONS,"DENY")
        .header("cross-origin-resource-policy","same-origin")
        .header("cross-origin-opener-policy","same-origin")
        .header(header::CONTENT_SECURITY_POLICY,"default-src 'none'; script-src 'self'; style-src 'self'; img-src data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'")
        .body(Full::new(data.into())).unwrap()
}

fn field<'a>(p: &'a Value, name: &str) -> Result<&'a str> {
    p[name].as_str().with_context(|| format!("missing {name}"))
}

impl Site {
    async fn serve(&self, listener: &TcpListener) -> Result<Value> {
        let mut clients = FuturesUnordered::new();
        loop {
            let next = self
                .lease
                .get()
                .map_or(self.idle.get(), |d| d.min(self.idle.get()));
            tokio::select! {
                socket=listener.accept(),if clients.len()<16=>{
                    let (socket,_)=socket?;
                    clients.push(Box::pin(self.connection(socket)));
                }
                Some(sent)=clients.next(),if !clients.is_empty()=>{
                    if sent && let Some(result)=self.finished.take(){return result;}
                }
                _=sleep_until(next)=>{
                    ensure!(Instant::now()<self.idle.get(),"review idle timeout");
                    self.release(false);
                }
            }
        }
    }

    async fn connection(&self, socket: TcpStream) -> bool {
        // Each response is written in full before ending a one-shot
        // review. A probe or another open tab cannot shorten submission.
        let final_request = Cell::new(false);
        let service = service_fn(|req| async {
            let reply = self.http(req, &final_request).await;
            Ok::<_, Infallible>(reply)
        });
        let _ = timeout(
            Duration::from_secs(20),
            http1::Builder::new()
                .keep_alive(false)
                .max_buf_size(16 * 1024)
                .serve_connection(TokioIo::new(socket), service),
        )
        .await;
        final_request.get()
    }

    async fn http(&self, req: Request<Incoming>, finish: &Cell<bool>) -> ResponseBody {
        const TEXT: &str = "text/plain; charset=utf-8";
        let forbidden = || response(StatusCode::FORBIDDEN, TEXT, "Forbidden");
        let headers = req.headers();
        if headers
            .get(header::HOST)
            .is_none_or(|h| h != self.host.as_str())
            || req.uri().authority().is_some()
            || req.uri().query().is_some()
        {
            return forbidden();
        }
        if req.method() == Method::GET {
            return match req.uri().path() {
                "/" => response(
                    StatusCode::OK,
                    "text/html; charset=utf-8",
                    include_str!("review.html"),
                ),
                "/review.js" => response(
                    StatusCode::OK,
                    "text/javascript; charset=utf-8",
                    include_str!("review.js"),
                ),
                "/review.css" => response(
                    StatusCode::OK,
                    "text/css; charset=utf-8",
                    include_str!("review.css"),
                ),
                _ => response(StatusCode::NOT_FOUND, TEXT, "Not found"),
            };
        }
        if req.method() != Method::POST
            || req.uri().path() != "/review"
            || headers
                .get(header::ORIGIN)
                .is_none_or(|v| v != format!("http://{}", self.host).as_str())
            || headers
                .get(header::AUTHORIZATION)
                .is_none_or(|v| v != self.auth.as_str())
            || headers
                .get(header::CONTENT_TYPE)
                .is_none_or(|v| v != "application/json")
        {
            return forbidden();
        }
        let Ok(body) = Limited::new(req.into_body(), 512 << 10).collect().await else {
            return response(StatusCode::PAYLOAD_TOO_LARGE, TEXT, "Invalid request size");
        };
        let Ok(p) = serde_json::from_slice::<Value>(&body.to_bytes()) else {
            return response(StatusCode::BAD_REQUEST, TEXT, "Invalid JSON");
        };
        self.idle.set(Instant::now() + IDLE);
        let result = Box::pin(self.handle(&p, finish)).await;
        let (code, v) = match result {
            Ok(v) => (StatusCode::OK, v),
            Err(e) => (StatusCode::CONFLICT, json!({"error":e.to_string()})),
        };
        response(code, "application/json", serde_json::to_vec(&v).unwrap())
    }

    async fn handle(&self, p: &Value, finish: &Cell<bool>) -> Result<Value> {
        let action = field(p, "action")?;
        ensure!(self.finished.borrow().is_none(), "the review has ended");
        if action == "cancel" {
            self.finished.replace(Some(if self.frozen.is_some() {
                Err(anyhow::anyhow!("review cancelled"))
            } else {
                Ok(json!({"result":{"closed":true}}))
            }));
            finish.set(true);
            return Ok(json!({"closed":true}));
        }
        if let Some(frozen) = &self.frozen {
            match action {
                "list" => {
                    frozen.check().await?;
                    let mut summary = frozen.label.clone();
                    summary["annotate"] = json!(true);
                    summary["mime"] = json!(frozen.frame.mime);
                    summary["base64"] = json!(frozen.frame.base64);
                    return Ok(summary);
                }
                "submit" => {
                    let result = Box::pin(frozen.render(p)).await?;
                    ensure!(self.finished.borrow().is_none(), "the review has ended");
                    self.finished.replace(Some(Ok(result)));
                    finish.set(true);
                    return Ok(json!({"submitted":true}));
                }
                _ => bail!("this review is read only"),
            }
        }
        if action == "list" {
            let mut sessions = Vec::new();
            for ((key, name), slot) in self.pool.0.borrow().iter() {
                if key != &self.owner.key {
                    continue;
                }
                if let Ok(mut guard) = slot.state.try_lock()
                    && let Some(entry) = guard.as_mut()
                    && entry.browser.connected()
                    && self.includes(entry.browser.id())
                {
                    let mut row = entry.describe(name);
                    row["tabs"] = json!(entry.browser.tabs());
                    row["controlled"] = json!(entry.human_control());
                    sessions.push(row);
                }
            }
            return Ok(
                json!({"controller":self.owner.label,"sessions":sessions,"inspector":self.inspector}),
            );
        }
        Box::pin(self.live(p, action)).await
    }

    fn includes(&self, id: &str) -> bool {
        self.pinned_id.as_deref().is_none_or(|pinned| id == pinned)
    }

    // A lost browser window must never leave a remote drag behind.
    // A busy slot is checked on its next command or at the next wake.
    fn release(&self, closing: bool) {
        let mut next = None;
        for ((key, _), slot) in self.pool.0.borrow().iter() {
            if key != &self.owner.key {
                continue;
            }
            let Ok(mut guard) = slot.state.try_lock() else {
                next = Some(Instant::now() + Duration::from_millis(250));
                continue;
            };
            let Some(entry) = guard.as_mut() else {
                continue;
            };
            if let Some(control) = &entry.control
                && control.window.ptr_eq(&Rc::downgrade(&self.window))
            {
                if closing || control.until <= Instant::now() {
                    entry.release_control();
                } else {
                    next = Some(next.map_or(control.until, |at| at.min(control.until)))
                }
            }
        }
        self.lease.set(next);
    }

    async fn live(&self, p: &Value, action: &str) -> Result<Value> {
        let name = field(p, "session")?;
        let id = field(p, "browserId")?;
        let tab = field(p, "tab")?;
        ensure!(self.includes(id), "outside the selected browser");
        let slot = self
            .pool
            .0
            .borrow()
            .get(&(self.owner.key.clone(), name.to_owned()))
            .cloned()
            .context("unknown session")?;
        let viewer = Uuid::parse_str(field(p, "viewer")?)?;
        if action == "take"
            && let Some(input) = slot.input.borrow().upgrade()
            && input.browser == id
            && input.tab == tab
        {
            ensure!(
                field(p, "document")? == (input.document)()?,
                "document changed. Wait for the new preview"
            );
            input.stop.notify_one();
        }
        let mut guard = slot.state.lock().await;
        let entry = guard.as_mut().context("session closed")?;
        ensure!(
            id == entry.browser.id() && entry.browser.connected(),
            "browser was closed or replaced"
        );
        let taken = entry.human_control();
        let owned = entry.control.as_ref().is_some_and(|c| {
            c.window.ptr_eq(&Rc::downgrade(&self.window)) && c.viewer == viewer && c.tab == tab
        });
        if action == "release" {
            if owned {
                entry.release_control();
            }
            return Ok(json!({"released":owned}));
        }
        if action == "close" {
            ensure!(!taken || owned, "browser is under another viewer's control");
            let instance = guard.take().unwrap();
            Box::pin(instance.browser.close()).await?;
            drop(guard);
            drop(slot);
            self.pool.reap().await;
            return Ok(json!({"closed":true}));
        }
        entry.browser.check_tab(tab)?;
        if action == "frame" {
            let frame = timeout(
                Duration::from_secs(3),
                Box::pin(entry.browser.review_frame(tab, false)),
            )
            .await
            .context("preview timed out")??;
            if owned && p["active"] == true {
                let until = Instant::now() + HANDOFF;
                entry.control.as_mut().unwrap().until = until;
                self.lease
                    .set(Some(self.lease.get().map_or(until, |d| d.min(until))));
                entry.last = Instant::now();
            }
            let mut row = json!({"mime":frame.mime,"document":frame.document,"controlled":owned});
            row["base64"] = Value::String(frame.base64);
            return Ok(row);
        }
        ensure!(!taken || owned, "browser is under another viewer's control");
        entry.last = Instant::now();
        if matches!(action, "resume" | "step-over" | "pause-next") {
            ensure!(!taken, "release control before resuming");
            let mut args = json!({"tab":tab});
            if action != "pause-next" {
                args["pauseId"] = json!(field(p, "pauseId")?)
            } else {
                ensure!(
                    entry.debugger.status()["paused"] != true,
                    "a script is already paused"
                );
            }
            return entry.debugger.control(action, &args);
        }
        ensure!(
            field(p, "document")? == entry.browser.document_id(tab)?,
            "document changed. Wait for the new preview"
        );
        if action == "take" {
            if !owned {
                // A connected client operates outside the dashboard
                // command queue. Revoke its access before granting the
                // human lease, then check for navigation during teardown.
                if entry.browser.is_bound() {
                    entry.stop_binding().await?;
                }
                // A cooperative operation may already be between
                // pointer down and up. Retire its future first so a
                // later resume cannot finish a gesture after takeover.
                match &entry.browser {
                    super::Session::Native(browser) => entry.scripts.interrupt_input(browser, tab),
                    super::Session::Playwright(browser) => browser.interrupt_input(tab).await?,
                }
                entry.browser.release_input(tab);
                ensure!(
                    field(p, "document")? == entry.browser.document_id(tab)?,
                    "document changed during handoff"
                );
                let until = Instant::now() + HANDOFF;
                entry.debugger.manual(true);
                entry.control = Some(Control {
                    debugger: entry.debugger.clone(),
                    window: Rc::downgrade(&self.window),
                    viewer,
                    tab: tab.to_owned(),
                    until,
                });
                self.lease
                    .set(Some(self.lease.get().map_or(until, |d| d.min(until))));
            }
            return Ok(json!({"controlled":true}));
        }
        ensure!(owned, "click the page to take control first");
        // Rebuild commands from the accepted fields. Never forward a
        // caller's object to the general automation or scripting entry.
        match action {
            "goto" | "go-back" | "go-forward" | "reload" => {
                entry.browser.release_input(tab);
                let mut nav =
                    json!({"action":action,"tab":tab,"timeout":8000,"waitUntil":"commit"});
                if action == "goto" {
                    let url = reqwest::Url::parse(field(p, "url")?)?;
                    ensure!(
                        matches!(url.scheme(), "http" | "https"),
                        "enter an HTTP or HTTPS address"
                    );
                    nav["url"] = json!(url.as_str());
                }
                Box::pin(entry.browser.execute(nav)).await?;
            }
            "press" | "keydown" | "keyup" => {
                entry
                    .browser
                    .execute(json!({"action":action,"tab":tab,"key":field(p,"key")?}))
                    .await?;
            }
            "insert" => {
                entry
                    .browser
                    .execute(json!({"action":"insert-text","tab":tab,"text":field(p,"text")?}))
                    .await?;
            }
            "mousemove" | "mousedown" | "mouseup" | "mousewheel" => {
                let number = |k: &str| {
                    p[k].as_f64()
                        .filter(|v| v.abs() <= 100_000.)
                        .context("invalid pointer coordinate")
                };
                entry.browser.execute(json!({"action":"mousemove","tab":tab,"x":number("x")?,"y":number("y")?,"steps":1})).await?;
                // A hover can itself navigate. A click prepared against the
                // previous preview must not land in the new document.
                ensure!(
                    field(p, "document")? == entry.browser.document_id(tab)?,
                    "document changed during pointer move"
                );
                if action == "mousewheel" {
                    entry.browser.execute(json!({"action":"mousewheel","tab":tab,"dx":number("dx")?,"dy":number("dy")?})).await?;
                }
                if matches!(action, "mousedown" | "mouseup") {
                    entry
                        .browser
                        .execute(
                            json!({"action":action,"tab":tab,"button":field(p,"button")?,
                        "clickCount":p["count"].as_u64().unwrap_or(1).clamp(1,3)}),
                        )
                        .await?;
                }
            }
            _ => bail!("unsupported review action"),
        }
        Ok(json!({"ok":true}))
    }
}
