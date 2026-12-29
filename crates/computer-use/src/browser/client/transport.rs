//! The peer owns the browser. Disconnect by dropping the transport, never
//! by invoking Browser.close on its process. One reader consumes events
//! even while a caller is waiting for a navigation or a callback.
use super::{
    ConnectOptions,
    forward::{Forward, Rules},
    state::State,
};
use crate::browser::{cdp, server::Pipe, wire::Transport};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::timeout,
};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{client::IntoClientRequest, protocol::WebSocketConfig},
};
use uuid::Uuid;

// A successful allocation may arrive after the caller was cancelled,
// or sit unread in the oneshot at the time of cancellation. Carry a
// reserved release with the result until the caller actually takes it.
struct Reply {
    assertion: bool,
    tx: oneshot::Sender<Result<(Value, Option<Box<Allocation>>)>>,
    allocation: Option<Box<Allocation>>,
}
struct Allocation {
    owner: String,
    kind: &'static str,
    order: u64,
    dispose: &'static str,
    cleanup: Release,
    socket: Option<(String, super::android::Inbox)>,
}

impl Allocation {
    fn arm(&mut self, state: &State, response: &Value) {
        let Ok(parent) = state.guid(&self.owner, self.kind) else {
            return;
        };
        if matches!(self.dispose, "stopTracing" | "stopRecording") {
            self.cleanup
                .arm(self.owner.clone(), self.kind, self.dispose, json!({}));
        } else if self.dispose == "delete" {
            if let Ok(artifact) = state.target(response, "artifact", "Artifact")
                && artifact.parent == parent
                && artifact.order > self.order
            {
                self.cleanup
                    .arm(artifact.id.clone(), "Artifact", "delete", json!({}));
            }
        } else if self.kind == "AndroidDevice" {
            if let Ok(socket) = state.target(response, "socket", "AndroidSocket")
                && socket.order > self.order
                && socket.parent == parent
            {
                self.cleanup
                    .arm(socket.id.clone(), "AndroidSocket", "close", json!({}));
                self.socket = state
                    .android
                    .sockets
                    .get(&socket.id)
                    .map(|inbox| (socket.id.clone(), inbox.clone()));
            }
        } else if self.kind == "Playwright" {
            if let Ok(api) = state.target(response, "request", "APIRequestContext")
                && api.order > self.order
                && (api.parent == parent || api.parent.is_empty())
            {
                self.cleanup
                    .arm(api.id.clone(), "APIRequestContext", "dispose", json!({}));
            }
        } else if self.kind == "Page" {
            if let Some(uid) = response["uid"].as_u64() {
                self.cleanup.arm(
                    self.owner.clone(),
                    "Page",
                    "unregisterLocatorHandler",
                    json!({"uid":uid}),
                );
            }
        } else if let Ok(session) = state.target(response, "session", "CDPSession")
            && session.parent == parent
            && session.order > self.order
        {
            self.cleanup
                .arm(session.id.clone(), "CDPSession", "detach", json!({}));
        }
    }
}
impl Reply {
    fn send(mut self, state: &Mutex<State>, result: Result<Value>) {
        let response = result.map(|value| {
            if let Some(allocation) = self.allocation.as_mut() {
                allocation.arm(&state.lock().unwrap(), &value);
            }
            (value, self.allocation)
        });
        let _ = self.tx.send(response);
    }
}

enum Work {
    Call {
        id: String,
        message: Value,
        reply: Reply,
    },
    Cancel {
        id: String,
        guid: String,
    },
    Dispose(Vec<(String, String)>),
    Release {
        id: String,
        kind: &'static str,
        method: &'static str,
        params: Value,
    },
    Network(Box<Forward>),
    Writers(Vec<String>),
    Flush(oneshot::Sender<()>),
}

// Reserve cleanup before an operation acquires a remote resource.
// Once armed, dropping the Future enqueues release synchronously,
// including when a caller cancels a response body read.
pub(super) struct Release {
    permit: Option<mpsc::OwnedPermit<Work>>,
    action: Option<Work>,
}
impl Release {
    pub fn writers(&mut self, mut ids: Vec<String>) {
        ids.reverse();
        self.action = Some(Work::Writers(ids));
    }
    pub fn writer_closed(&mut self) {
        if let Some(Work::Writers(ids)) = &mut self.action {
            ids.pop();
        }
    }
    pub fn arm(&mut self, id: String, kind: &'static str, method: &'static str, params: Value) {
        self.action = Some(Work::Release {
            id,
            kind,
            method,
            params,
        });
    }

    pub fn disarm(&mut self) {
        self.action = None;
    }
}
impl Drop for Release {
    fn drop(&mut self) {
        if let (Some(permit), Some(action)) = (self.permit.take(), self.action.take()) {
            permit.send(action);
        }
    }
}

// Reserve cleanup capacity before borrowing the element. This keeps
// cancellation independent of queue pressure and the caller's runtime.
// A replacement object with the same wire GUID must never be disposed.
pub(super) struct Temporary<'a> {
    permit: Option<mpsc::Permit<'a, Work>>,
    handles: Vec<(String, String)>,
}

impl Temporary<'_> {
    pub fn track(&mut self, id: String, guid: String) {
        self.handles.push((id, guid));
    }
}

impl Drop for Temporary<'_> {
    fn drop(&mut self) {
        if !self.handles.is_empty()
            && let Some(permit) = self.permit.take()
        {
            permit.send(Work::Dispose(std::mem::take(&mut self.handles)));
        }
    }
}

// A call reserves the space for its own cancellation before entering
// the queue. Dropping a future never needs an executor or an async lock,
// even if the writer has stopped reading because of backpressure.
struct Cancel<'a> {
    permit: Option<mpsc::Permit<'a, Work>>,
    id: String,
    guid: &'a str,
}
impl Drop for Cancel<'_> {
    fn drop(&mut self) {
        if let Some(permit) = self.permit.take() {
            permit.send(Work::Cancel {
                id: std::mem::take(&mut self.id),
                guid: self.guid.into(),
            });
        }
    }
}

#[derive(Clone)]
pub(in crate::browser) struct Rpc {
    commands: mpsc::Sender<Work>,
    data: Arc<Mutex<State>>,
    changed: watch::Receiver<()>,
    stop: Option<watch::Sender<()>>,
    // Set only on the view owned by a suspended script operation.
    // Concurrent operations must not inherit each other's source line.
    pub(super) site: Option<Value>,
}

impl Rpc {
    pub(super) async fn websocket(
        endpoint: &str,
        o: &ConnectOptions,
        target: &str,
    ) -> Result<impl Transport> {
        Ok(Self::websocket_info(endpoint, o, target).await?.0)
    }

    // A local SDK also exposes the response headers of this upgrade.
    // Validation and all privileged handshake fields are shared with
    // the embedded client.
    pub(in crate::browser) async fn websocket_info(
        endpoint: &str,
        o: &ConnectOptions,
        target: &str,
    ) -> Result<(impl Transport + use<>, hyper::HeaderMap)> {
        let network = o.expose_network.as_deref().filter(|s| !s.is_empty());
        ensure!(
            endpoint.starts_with("ws://") || endpoint.starts_with("wss://"),
            "expected a Playwright WebSocket endpoint"
        );
        let url = url::Url::parse(endpoint)?;
        cdp::validate(&url)?;
        let proxy_identity = o
            .launch_options
            .as_ref()
            .and_then(|v| v.proxy.as_ref())
            .is_some_and(|p| p.username.is_some());
        if (o.allow_client_certificates
            || network.is_some()
            || target == "android"
            || proxy_identity)
            && url.scheme() != "wss"
        {
            // Resolve no name here. Only numeric loopback addresses
            // can be granted privileged access over cleartext WS.
            ensure!(
                match url.host() {
                    Some(url::Host::Ipv4(addr)) => addr.is_loopback(),
                    Some(url::Host::Ipv6(addr)) => addr.is_loopback(),
                    _ => false,
                },
                if network.is_some() {
                    "exposeNetwork requires WSS or a loopback IP"
                } else if proxy_identity {
                    "remote proxy credentials require WSS or a loopback IP"
                } else if target == "android" {
                    "Android requires WSS or a loopback IP"
                } else {
                    "client certificates require WSS, a loopback IP or a local pipe"
                }
            );
        }
        let mut request = url.as_str().into_client_request()?;
        let headers = cdp::headers(&o.headers)?;
        ensure!(
            !headers
                .keys()
                .any(|k| k.as_str().starts_with("x-playwright-") || k == "user-agent"),
            "reserved Playwright control header"
        );
        let out = request.headers_mut();
        out.extend(headers);
        out.insert("x-playwright-browser", target.parse()?);
        if let Some(launch) = &o.launch_options {
            ensure!(
                target != "android" && !url.query_pairs().any(|(key, _)| key == "launch-options"),
                "launchOptions require a browser endpoint without launch-options"
            );
            let mut value = hyper::header::HeaderValue::from_str(&launch.header(o.browser)?)?;
            value.set_sensitive(true);
            out.insert("x-playwright-launch-options", value);
        }
        if let Some(pattern) = network {
            ensure!(
                !url.query_pairs().any(|(key, _)| key == "proxy"),
                "exposeNetwork conflicts with endpoint proxy settings"
            );
            out.insert("x-playwright-proxy", pattern.parse()?);
        }
        // The matching major and minor protocol version lets official
        // servers reject a mismatch before granting browser access.
        out.insert(
            "user-agent",
            format!(
                "Playwright/{} CyberHand/{}",
                crate::browser::PLAYWRIGHT_VERSION,
                env!("CARGO_PKG_VERSION")
            )
            .parse()?,
        );
        let config = WebSocketConfig::default()
            .max_message_size(Some(64 << 20))
            .max_frame_size(Some(64 << 20));
        let (stream, response) = connect_async_with_config(request, Some(config), true)
            .await
            .map_err(|e| match e {
                tokio_tungstenite::tungstenite::Error::Http(r) => {
                    anyhow::anyhow!("browser handshake returned HTTP {}", r.status())
                }
                _ => anyhow::anyhow!("Playwright WebSocket connection failed"),
            })?;
        Ok((stream, response.into_parts().0.headers))
    }

    pub async fn open(endpoint: &str, o: &ConnectOptions) -> Result<Self> {
        let network = o.expose_network.as_deref().filter(|s| !s.is_empty());
        if endpoint.starts_with("ws://") || endpoint.starts_with("wss://") {
            return Ok(Self::start(
                Self::websocket(endpoint, o, o.browser.family()).await?,
            ));
        }
        ensure!(
            network.is_none(),
            "exposeNetwork requires a WebSocket endpoint"
        );
        ensure!(
            o.headers.is_empty() && o.launch_options.is_none(),
            "a browser pipe has no upgrade headers or launch options"
        );
        Ok(Self::start(Self::pipe(endpoint).await?))
    }

    pub(in crate::browser) async fn pipe(endpoint: &str) -> Result<impl Transport + use<>> {
        #[cfg(windows)]
        {
            use tokio::net::windows::named_pipe::ClientOptions;
            let path = endpoint
                .strip_prefix(r"\\.\pipe\")
                .context("expected a browser WebSocket or local named pipe")?;
            ensure!(
                !path.is_empty() && !path.contains(['/', '\\', '\0']),
                "invalid browser pipe name"
            );
            // The default client security QoS grants identification only.
            let pipe = ClientOptions::new()
                .open(endpoint)
                .context("cannot open browser pipe")?;
            Ok(Pipe::new(pipe))
        }
        #[cfg(target_os = "linux")]
        {
            ensure!(
                std::path::Path::new(endpoint).is_absolute(),
                "expected a browser WebSocket or local Unix socket"
            );
            let stream = tokio::net::UnixStream::connect(endpoint)
                .await
                .context("cannot open browser socket")?;
            Ok(Pipe::new(stream))
        }
    }

    pub(super) fn start(mut stream: impl Transport) -> Self {
        let (commands, mut rx) = mpsc::channel(128);
        let (notify, changed) = watch::channel(());
        let (stop, mut shutdown) = watch::channel(());
        let data = Arc::new(Mutex::new(State::default()));
        let state = data.clone();
        tokio::spawn(async move {
            let result = tokio::select! {
                biased;
                _=shutdown.changed()=>Ok(()),
                result=drive(&mut stream,&mut rx,&state,&notify)=>result,
            };
            {
                // Disconnect can arrive without individual disposals.
                // Remove private files even if the host retains its view.
                let mut data = state.lock().unwrap();
                data.downloads.clear();
                data.casts = Default::default();
                if let Err(error) = result {
                    data.error = Some(error.to_string())
                }
            }
            drop(rx);
            drop(notify);
            let _ = timeout(Duration::from_millis(500), stream.close()).await;
        });
        Self {
            commands,
            data,
            changed,
            stop: Some(stop),
            site: None,
        }
    }

    pub(super) fn state<T>(&self, op: impl FnOnce(&mut State) -> T) -> T {
        op(&mut self.data.lock().unwrap())
    }
    pub fn connected(&self) -> bool {
        !self.commands.is_closed()
    }
    pub(super) async fn temporary(&self) -> Result<Temporary<'_>> {
        Ok(Temporary {
            permit: Some(self.commands.reserve().await.map_err(|_| self.error())?),
            handles: vec![],
        })
    }
    // An independent client can outlive many short operations. Keep
    // capacity for cancellation and replies even if it is never disposed
    // explicitly. Do not wait for a slot held by the same interpreter.
    pub(super) fn client_release(&self) -> Result<Release> {
        ensure!(
            self.commands.capacity() > 32,
            "too many live Playwright clients"
        );
        let permit = self
            .commands
            .clone()
            .try_reserve_owned()
            .context("Playwright cleanup queue full")?;
        Ok(Release {
            permit: Some(permit),
            action: None,
        })
    }
    // A retained request handle can send commands but must not extend
    // the life of a dropped browser connection.
    pub fn child(&self) -> Self {
        Self {
            stop: None,
            ..self.clone()
        }
    }
    pub(super) async fn reserve_release(&self) -> Result<Release> {
        let permit = self
            .commands
            .clone()
            .reserve_owned()
            .await
            .map_err(|_| self.error())?;
        Ok(Release {
            permit: Some(permit),
            action: None,
        })
    }
    pub async fn enable_network(&self, playwright: &str, rules: Rules) -> Result<()> {
        let network = self.state(|state| Forward::new(state, playwright, rules))?;
        self.commands
            .send(Work::Network(Box::new(network)))
            .await
            .map_err(|_| self.error())
    }
    pub async fn flush(&self) {
        let (done, wait) = oneshot::channel();
        let _ = timeout(Duration::from_secs(1), async {
            if self.commands.send(Work::Flush(done)).await.is_ok() {
                let _ = wait.await;
            }
        })
        .await;
    }
    pub async fn disconnected(&self) {
        self.commands.closed().await
    }
    pub fn stop(&self) {
        if let Some(stop) = &self.stop {
            stop.send_replace(());
        }
    }
    pub async fn close(&self) {
        self.stop();
        self.disconnected().await
    }
    fn error(&self) -> anyhow::Error {
        self.state(|s| {
            anyhow::anyhow!(
                "{}",
                s.error.as_deref().unwrap_or("Playwright connection closed")
            )
        })
    }
    pub(super) async fn wait<T>(
        &self,
        mut test: impl FnMut(&mut State) -> Result<Option<T>>,
    ) -> Result<T> {
        let mut changed = self.changed.clone();
        loop {
            changed.borrow_and_update();
            if let Some(result) = self.state(&mut test)? {
                return Ok(result);
            }
            changed.changed().await.map_err(|_| self.error())?
        }
    }

    pub async fn call(
        &self,
        guid: &str,
        method: &str,
        params: Value,
        limit: Duration,
    ) -> Result<Value> {
        let (value, mut allocation) = self.request(guid, method, params, limit).await?;
        if let Some(allocation) = allocation.as_mut() {
            allocation.cleanup.disarm()
        }
        Ok(value)
    }

    // A peer may push data and retire the stream immediately after the
    // open reply. Carry its queue with the reply until the host takes it.
    pub(super) async fn android_socket(
        &self,
        guid: &str,
        command: &str,
    ) -> Result<(String, super::android::Inbox, Release)> {
        let (_, allocation) = self
            .request(guid, "open", json!({"command":command}), super::DEFAULT)
            .await?;
        let allocation = allocation.context("expected Android socket allocation")?;
        let (id, inbox) = allocation.socket.context("missing Android socket")?;
        Ok((id, inbox, allocation.cleanup))
    }

    async fn request(
        &self,
        guid: &str,
        method: &str,
        params: Value,
        limit: Duration,
    ) -> Result<(Value, Option<Box<Allocation>>)> {
        let assertion = matches!(method, "expect" | "expectScreenshot");
        let operation = async {
            // These registration methods return the only identifier
            // capable of releasing the new resource. Let the reader
            // finish them after cancellation instead of throwing the
            // late reply away with an ordinary __abort__.
            let owner_kind = match method {
                "registerLocatorHandler" => Some(("Page", "unregisterLocatorHandler")),
                "newRequest" => Some(("Playwright", "dispose")),
                "open" if self.state(|s| s.object(guid, "AndroidDevice").is_ok()) => {
                    Some(("AndroidDevice", "close"))
                }
                "newCDPSession" => Some(("BrowserContext", "detach")),
                "newBrowserCDPSession" => Some(("Browser", "detach")),
                "startRecording" => Some(("BrowserContext", "stopRecording")),
                "startTracing" => Some(("Browser", "stopTracing")),
                "stopTracing" => Some(("Browser", "delete")),
                _ => None,
            };
            let mut permits = self
                .commands
                .reserve_many(if owner_kind.is_some() { 1 } else { 2 })
                .await
                .map_err(|_| self.error())?;
            let (tx, rx) = oneshot::channel();
            let allocation = if let Some((kind, dispose)) = owner_kind {
                let (owner, order) = self.state(|s| -> Result<_> {
                    Ok((s.object(guid, kind)?.id.clone(), s.sequence))
                })?;
                // Never wait on another slot while holding a send permit.
                let permit = self
                    .commands
                    .clone()
                    .try_reserve_owned()
                    .context("Playwright cleanup queue full")?;
                Some(Box::new(Allocation {
                    owner,
                    kind,
                    order,
                    dispose,
                    socket: None,
                    cleanup: Release {
                        permit: Some(permit),
                        action: None,
                    },
                }))
            } else {
                None
            };
            let reply = Reply {
                tx,
                allocation,
                assertion,
            };
            let id = Uuid::new_v4().simple().to_string();
            let mut metadata = json!({"timeout":limit.as_millis().min(u32::MAX as u128)});
            if let Some(site) = &self.site {
                if site.is_null() {
                    metadata["internal"] = json!(true);
                } else {
                    metadata["location"] = site.clone();
                }
            }
            let message =
                json!({"id":id,"guid":guid,"method":method,"params":params,"metadata":metadata});
            permits.next().unwrap().send(Work::Call {
                id: id.clone(),
                message,
                reply,
            });
            let mut guard = Cancel {
                permit: permits.next(),
                id,
                guid,
            };
            let result = rx.await.map_err(|_| self.error())?;
            guard.permit = None;
            result
        };
        if limit.is_zero() {
            operation.await
        } else {
            // The target owns the assertion deadline. Give its last
            // observation and diagnostic reply time to cross the wire.
            let wire_limit = if assertion {
                limit.saturating_add(Duration::from_secs(3))
            } else {
                limit
            };
            timeout(wire_limit, operation)
                .await
                .with_context(|| format!("Playwright {method} timed out"))?
        }
    }
}

async fn drive(
    stream: &mut impl Transport,
    rx: &mut mpsc::Receiver<Work>,
    state: &Mutex<State>,
    notify: &watch::Sender<()>,
) -> Result<()> {
    let mut pending = HashMap::<String, Reply>::new();
    let mut network = None;
    // Stopping an abandoned remote recorder produces a new artifact.
    // Retire only the result of that specific stop on this browser.
    let mut discarded = HashMap::<String, (String, u64)>::new();
    loop {
        tokio::select! {
            outgoing=Forward::next(&mut network)=>{
                timeout(Duration::from_secs(10),async{stream.send(outgoing).await?;stream.flush().await}).await??;
            }
            work=rx.recv()=>{
                let message=match work{
                    None=>break,
                    Some(Work::Network(forward))=>{
                        if forward.live(&state.lock().unwrap()){network=Some(forward)}
                        continue;
                    }
                    Some(Work::Flush(done))=>{
                        let _=done.send(());
                        continue;
                    }
                    Some(Work::Release{id,kind,method,params})=>{
                        let data=state.lock().unwrap();
                        let Ok(guid)=data.guid(&id,kind) else{continue};
                        let key=Uuid::new_v4().simple().to_string();
                        if kind=="Browser" && method=="stopTracing" {
                            ensure!(discarded.len()<32,"too many unacknowledged trace discards");
                            discarded.insert(key.clone(),(id,data.sequence));
                        }
                        json!({"id":key,"guid":guid,"method":method,"params":params,"metadata":{}})
                    }
                    Some(Work::Writers(ids))=>{
                        timeout(Duration::from_secs(5),async{
                            for id in ids{
                                let Ok(guid)=state.lock().unwrap().guid(&id,"WritableStream").map(String::from) else{continue};
                                stream.send(json!({"id":Uuid::new_v4().simple().to_string(),"guid":guid,"method":"close","params":{},"metadata":{}})).await?;
                            }
                            stream.flush().await
                        }).await??;
                        continue
                    }
                    Some(Work::Cancel{id,guid})=>{
                        if pending.remove(&id).is_none(){continue}
                        json!({"method":"__abort__","guid":guid,"params":{"id":id,"reason":"operation cancelled"}})
                    }
                    Some(Work::Dispose(handles))=>{
                        // One reservation covers a query returning many
                        // elements. Reserving one slot per element could
                        // fill the queue before the first one is released.
                        timeout(Duration::from_secs(5),async{
                            for (id,guid) in handles {
                                if !state.lock().unwrap().object(&guid,"ElementHandle")
                                    .is_ok_and(|o| o.id == id && o.owner.is_none()) { continue }
                                stream.send(json!({"id":Uuid::new_v4().simple().to_string(),"guid":guid,"method":"dispose","params":{},"metadata":{}})).await?;
                            }
                            stream.flush().await
                        }).await??;
                        continue
                    }
                    Some(Work::Call{id,message,reply})=>{
                        if reply.tx.is_closed(){continue}
                        if pending.len()>=64{
                            reply.send(state,Err(anyhow::anyhow!("too many pending Playwright operations")));
                            continue
                        }
                        pending.insert(id,reply);
                        message
                    }
                };
                timeout(Duration::from_secs(10),async{stream.send(message).await?;stream.flush().await}).await??;
            }
            incoming=stream.receive()=>{
                let Some(mut message)=incoming? else{break};
                if let Some(id)=message["id"].as_str(){
                    if let Some((parent,order))=discarded.remove(id){
                        let guid={
                            let data=state.lock().unwrap();
                            let Ok(artifact)=data.target(&message["result"],"artifact","Artifact") else{continue};
                            if artifact.order<=order || data.guid(&parent,"Browser").ok()!=Some(artifact.parent.as_str()){continue}
                            data.guid(&artifact.id,"Artifact")?.to_owned()
                        };
                        timeout(Duration::from_secs(5),async{
                            stream.send(json!({"id":Uuid::new_v4().simple().to_string(),"guid":guid,"method":"delete","params":{},"metadata":{}})).await?;
                            stream.flush().await
                        }).await??;
                        continue
                    }
                    // A cancelled request can race with its final response.
                    let Some(reply)=pending.remove(id) else {continue};
                    let result=if reply.assertion && message["errorDetails"].is_object(){
                        // A negative assertion is evaluated by the peer.
                        // A condition failure must never turn a broken
                        // connection or an unknown method into success.
                        let mut row=json!({"passed":false});
                        row["details"]=message["errorDetails"].take();
                        row["log"]=message["log"].take();
                        Ok(row)
                    }else if let Some(error)=message.get("error"){
                        Err(anyhow::anyhow!("{}",error["error"]["message"].as_str().unwrap_or("Playwright request failed")))
                    }else if reply.assertion{
                        let mut row=json!({"passed":true});
                        row["result"]=message["result"].take();
                        Ok(row)
                    }else{Ok(message.get_mut("result").map(Value::take).unwrap_or_else(||json!({})))};
                    reply.send(state,result);
                }else if message["method"].is_string(){
                    if matches!(message["method"].as_str(),Some("socksRequested"|"socksData"|"socksClosed")){
                        if let Some(forward)=network.as_mut()
                            && let Some(response)=forward.incoming(&message)? {
                            timeout(Duration::from_secs(5),async{stream.send(response).await?;stream.flush().await}).await??;
                        }
                        continue;
                    }
                    let effects={
                        let mut data=state.lock().unwrap();
                        let disposal=message["method"]=="__dispose__";
                        if !data.event(message)?{break}
                        if disposal && network.as_ref().is_some_and(|n|!n.live(&data)){network=None;}
                        std::mem::take(&mut data.effects)
                    };
                    notify.send_replace(());
                    if !effects.is_empty(){
                        // A document can navigate or issue a late call even
                        // while the controller is idle. Never await a reply
                        // in the only task that can receive it.
                        timeout(Duration::from_secs(5),async{
                            for (guid,method,params) in effects{
                                stream.send(json!({"id":Uuid::new_v4().simple().to_string(),"guid":guid,"method":method,"params":params,"metadata":{}})).await?;
                            }
                            stream.flush().await
                        }).await??;
                    }
                }else{bail!("invalid Playwright channel message")}
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    // A late binding must settle even without a host waiting for a page
    // event. The rejection must not consume another operation's reply.
    #[tokio::test]
    async fn retired_binding_rejects_late_calls_while_idle() -> Result<()> {
        let (client, server) = duplex(8192);
        let rpc = Rpc::start(Pipe::new(client));
        let mut peer = Pipe::new(server);
        for (parent, kind, guid, init) in [
            ("", "BrowserContext", "ctx", json!({})),
            ("ctx", "Page", "page", json!({})),
            ("page", "Frame", "frame", json!({})),
            (
                "frame",
                "BindingCall",
                "call",
                json!({"name":"retired","frame":{"guid":"frame"},"args":[]}),
            ),
        ] {
            peer.send(json!({"guid":parent,"method":"__create__",
                "params":{"type":kind,"guid":guid,"initializer":init}}))
                .await?;
        }
        peer.send(
            json!({"guid":"page","method":"bindingCall","params":{"binding":{"guid":"call"}}}),
        )
        .await?;
        peer.flush().await?;
        let response = timeout(Duration::from_secs(2), peer.receive())
            .await??
            .unwrap();
        assert_eq!(response["guid"], "call");
        assert_eq!(response["method"], "reject");
        peer.send(json!({"id":response["id"],"result":{}})).await?;
        let check = async {
            let next = peer.receive().await?.unwrap();
            assert_eq!(next["method"], "title");
            peer.send(json!({"id":next["id"],"result":{"value":"ok"}}))
                .await?;
            peer.flush().await
        };
        let (_, title) = tokio::try_join!(
            check,
            rpc.call("frame", "title", json!({}), Duration::from_secs(2))
        )?;
        assert_eq!(title["value"], "ok");
        rpc.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn dropping_a_borrow_disposes_only_the_original_element() -> Result<()> {
        let (client, server) = duplex(8192);
        let rpc = Rpc::start(Pipe::new(client));
        let mut peer = Pipe::new(server);
        let create = json!({"guid":"","method":"__create__",
            "params":{"type":"ElementHandle","guid":"element","initializer":{}}});
        rpc.state(|s| s.event(create.clone()))?;
        let mut first = rpc.temporary().await?;
        first.track(
            rpc.state(|s| s.objects["element"].id.clone()),
            "element".into(),
        );
        rpc.state(|s| s.event(json!({"guid":"element","method":"__dispose__"})))?;
        rpc.state(|s| s.event(create))?;
        drop(first);
        let mut second = rpc.temporary().await?;
        second.track(
            rpc.state(|s| s.objects["element"].id.clone()),
            "element".into(),
        );
        drop(second);
        let respond = async {
            let dispose = peer.receive().await?.unwrap();
            assert_eq!(dispose["method"], "dispose");
            assert_eq!(dispose["guid"], "element");
            let next = peer.receive().await?.unwrap();
            assert_eq!(next["method"], "title");
            peer.send(json!({"id":next["id"],"result":{}})).await?;
            peer.flush().await
        };
        tokio::try_join!(
            respond,
            rpc.call("frame", "title", json!({}), Duration::from_secs(2))
        )?;
        rpc.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn dependent_client_releases_transport_with_its_browser() -> Result<()> {
        let (client, _server) = duplex(8192);
        let rpc = Rpc::start(Pipe::new(client));
        let child = rpc.child();
        let _release = rpc.client_release()?;
        drop(rpc);
        timeout(Duration::from_secs(2), child.disconnected()).await?;
        Ok(())
    }

    // A remote registration may be committed but lack its reply at
    // cancellation time. Only the newly allocated resource is retired.
    #[tokio::test]
    async fn cancelled_registrations_use_their_late_identifiers() -> Result<()> {
        let (client, server) = duplex(8192);
        let rpc = Rpc::start(Pipe::new(client));
        let mut peer = Pipe::new(server);
        for (kind, method, cleanup) in [
            ("Playwright", "newRequest", "dispose"),
            ("Page", "registerLocatorHandler", "unregisterLocatorHandler"),
            ("Browser", "newBrowserCDPSession", "detach"),
            ("BrowserContext", "newCDPSession", "detach"),
        ] {
            peer.send(json!({"guid":"","method":"__create__","params":{"type":kind,"guid":kind,"initializer":{}}})).await?;
            peer.flush().await?;
            rpc.wait(|s| Ok(s.objects.contains_key(kind).then_some(())))
                .await?;
            let task = tokio::spawn({
                let rpc = rpc.clone();
                async move { rpc.call(kind, method, json!({}), Duration::ZERO).await }
            });
            let command = peer.receive().await?.unwrap();
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
            let child = format!("{kind}-client");
            let result = if kind == "Page" {
                json!({"uid":42})
            } else if kind == "Playwright" {
                peer.send(json!({"guid":kind,"method":"__create__","params":{"type":"APIRequestContext","guid":child,"initializer":{}}})).await?;
                json!({"request":{"guid":child}})
            } else {
                peer.send(json!({"guid":kind,"method":"__create__","params":{"type":"CDPSession","guid":child,"initializer":{}}})).await?;
                json!({"session":{"guid":child}})
            };
            peer.send(json!({"id":command["id"],"result":result}))
                .await?;
            peer.flush().await?;
            let released = timeout(Duration::from_secs(2), peer.receive())
                .await??
                .unwrap();
            assert_eq!(released["method"], cleanup);
            if kind == "Page" {
                assert_eq!(released["guid"], kind);
                assert_eq!(released["params"]["uid"], 42);
            } else {
                assert_eq!(released["guid"], child);
            }
        }
        rpc.close().await;
        Ok(())
    }

    // The protocol assigns no recorder handle. A successful start
    // arriving after cancellation still owns a context subscription,
    // but a reused GUID must never stop the new context's subscription.
    #[tokio::test]
    async fn cancelled_input_recording_stops_only_its_original_context() -> Result<()> {
        for reuse in [false, true] {
            let (client, server) = duplex(8192);
            let rpc = Rpc::start(Pipe::new(client));
            let mut peer = Pipe::new(server);
            let create = json!({"guid":"","method":"__create__","params":{"type":"BrowserContext","guid":"ctx","initializer":{}}});
            rpc.state(|s| s.event(create.clone()))?;
            let task = tokio::spawn({
                let rpc = rpc.clone();
                async move {
                    rpc.call("ctx", "startRecording", json!({}), Duration::ZERO)
                        .await
                }
            });
            let start = peer.receive().await?.unwrap();
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
            if reuse {
                peer.send(json!({"guid":"ctx","method":"__dispose__"}))
                    .await?;
                peer.send(create).await?;
            }
            peer.send(json!({"id":start["id"]})).await?;
            peer.flush().await?;
            if !reuse {
                let stop = timeout(Duration::from_secs(2), peer.receive())
                    .await??
                    .unwrap();
                assert_eq!(stop["method"], "stopRecording");
                assert_eq!(stop["guid"], "ctx");
            }
            let check = async {
                let msg = peer.receive().await?.unwrap();
                assert_eq!(msg["method"], "title");
                peer.send(json!({"id":msg["id"],"result":{"value":"ok"}}))
                    .await?;
                peer.flush().await
            };
            tokio::try_join!(
                check,
                rpc.call("frame", "title", json!({}), Duration::from_secs(2))
            )?;
            rpc.close().await;
        }
        Ok(())
    }

    // Neither boundary of a performance recording may leak a trace.
    // After a late start, completion of our own stop also needs cleanup.
    #[tokio::test]
    async fn cancelled_trace_edges_discard_their_own_artifacts() -> Result<()> {
        for method in ["startTracing", "stopTracing"] {
            let (client, server) = duplex(8192);
            let rpc = Rpc::start(Pipe::new(client));
            let mut peer = Pipe::new(server);
            peer.send(json!({"guid":"","method":"__create__","params":{"type":"Browser","guid":"browser","initializer":{}}})).await?;
            peer.flush().await?;
            rpc.wait(|s| Ok(s.objects.contains_key("browser").then_some(())))
                .await?;
            let task = tokio::spawn({
                let rpc = rpc.clone();
                async move { rpc.call("browser", method, json!({}), Duration::ZERO).await }
            });
            let mut command = peer.receive().await?.unwrap();
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
            if method == "startTracing" {
                peer.send(json!({"id":command["id"]})).await?;
                peer.flush().await?;
                command = timeout(Duration::from_secs(2), peer.receive())
                    .await??
                    .unwrap();
                assert_eq!(command["guid"], "browser");
                assert_eq!(command["method"], "stopTracing");
            }
            peer.send(json!({"guid":"browser","method":"__create__","params":{"type":"Artifact","guid":"blob","initializer":{}}})).await?;
            peer.send(json!({"id":command["id"],"result":{"artifact":{"guid":"blob"}}}))
                .await?;
            peer.flush().await?;
            let delete = timeout(Duration::from_secs(2), peer.receive())
                .await??
                .unwrap();
            assert_eq!(delete["guid"], "blob");
            assert_eq!(delete["method"], "delete");
            rpc.close().await;
        }
        Ok(())
    }

    #[tokio::test]
    async fn cancelling_one_command_preserves_other_replies() -> Result<()> {
        let (client, server) = duplex(8192);
        let rpc = Rpc::start(Pipe::new(client));
        let mut peer = Pipe::new(server);
        let task = tokio::spawn({
            let rpc = rpc.clone();
            async move { rpc.call("one", "click", json!({}), Duration::ZERO).await }
        });
        let first = peer.receive().await?.unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        let aborted = peer.receive().await?.unwrap();
        assert_eq!(aborted["method"], "__abort__");
        assert_eq!(aborted["params"]["id"], first["id"]);
        // The original operation can finish just as the cancellation
        // arrives. Its reply must not resolve the next pending command.
        peer.send(json!({"id":first["id"],"result":{"value":0}}))
            .await?;
        let respond = async {
            let next = peer.receive().await?.unwrap();
            peer.send(json!({"id":next["id"],"result":{"value":42}}))
                .await?;
            peer.flush().await
        };
        let (_, result) = tokio::try_join!(
            respond,
            rpc.call("two", "title", json!({}), Duration::from_secs(2))
        )?;
        assert_eq!(result["value"], 42);
        rpc.close().await;
        Ok(())
    }
}
