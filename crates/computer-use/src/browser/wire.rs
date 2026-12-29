//! One reader owns the transport for its entire lifetime. A renderer may
//! send events while a command is suspended (in particular on a dialog or
//! intercepted request). Neither the caller nor the JS interpreter has to
//! poll the connection to let that renderer make progress.
use super::events::{Effect, State};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{mpsc, oneshot, watch},
    time::timeout,
};
use tokio_tungstenite::{WebSocketStream, tungstenite::Message};
use uuid::Uuid;

type Response = oneshot::Sender<Result<Value>>;
type Command = (Value, Option<Response>, Option<Uuid>);

enum Work {
    One(Command),
    Cleanup(Vec<Effect>),
    Wake,
}

/// A duplex stream of browser protocol objects. Each connection owns
/// its stream and one reader processes both responses and unsolicited
/// events. Implementations must preserve ordering and bound buffering.
///
/// The reader races incoming frames against outgoing work. Cancelling
/// a pending receive must leave the next frame intact. Return `Ok(None)`
/// for EOF. Dropping the stream must release resources even on a failed
/// handshake or cancellation, when no final close can be sent.
pub trait Transport: Send + 'static {
    /// Read one complete JSON object, keeping any partial frame in the stream.
    fn receive(&mut self) -> impl Future<Output = Result<Option<Value>>> + Send;
    /// Queue one command. The peer can acknowledge it after the next flush.
    fn send(&mut self, command: Value) -> impl Future<Output = Result<()>> + Send;
    /// Make all queued commands available to the peer.
    fn flush(&mut self) -> impl Future<Output = Result<()>> + Send;
    /// Detach this client without terminating the external application.
    fn close(&mut self) -> impl Future<Output = ()> + Send;
}

impl<T> Transport for WebSocketStream<T>
where
    T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    async fn receive(&mut self) -> Result<Option<Value>> {
        while let Some(frame) = self.next().await {
            match frame? {
                Message::Text(text) => {
                    return Ok(Some(
                        serde_json::from_str(&text).context("invalid browser message")?,
                    ));
                }
                Message::Close(_) => break,
                Message::Ping(_) => SinkExt::flush(self).await?,
                _ => {}
            }
        }
        Ok(None)
    }
    async fn send(&mut self, command: Value) -> Result<()> {
        let bytes = serde_json::to_string(&command)?;
        if bytes.len() > 64 << 20 {
            bail!("browser command exceeds 64 MiB")
        }
        self.feed(Message::Text(bytes.into())).await?;
        Ok(())
    }
    async fn flush(&mut self) -> Result<()> {
        Ok(SinkExt::flush(self).await?)
    }
    async fn close(&mut self) {
        let _ = WebSocketStream::close(self, None).await;
    }
}

#[derive(Clone)]
pub(super) struct Wire {
    tx: mpsc::Sender<Work>,
    state: Arc<Mutex<State>>,
    changed: watch::Receiver<u64>,
}

// Native HTTPS requests can outlive a renderer. The context holds
// only a weak return path, so dropping the browser always stops the pump.
#[derive(Clone)]
pub(super) struct WeakWire {
    tx: mpsc::WeakSender<Work>,
    state: std::sync::Weak<Mutex<State>>,
    changed: watch::Receiver<u64>,
}

impl WeakWire {
    pub fn upgrade(&self) -> Option<Wire> {
        Some(Wire {
            tx: self.tx.upgrade()?,
            state: self.state.upgrade()?,
            changed: self.changed.clone(),
        })
    }
}

fn message(session: &str, method: &str, mut params: Value) -> Value {
    // These declarations are our transport wrappers and locator helpers.
    // Give them a distinct name in developer tools. A page's own eval()
    // still receives its original source URL or no URL at all.
    if method == "Runtime.callFunctionOn"
        && let Value::String(function) = &mut params["functionDeclaration"]
    {
        function.push_str("\n//# sourceURL=");
        function.push_str(super::coverage::HELPER_URL);
        function.push('\n');
    }
    protocol_message(session, method, params)
}

// An explicit CDP command already contains the caller's source text,
// including any debugger naming directive. Transport it verbatim.
fn protocol_message(session: &str, method: &str, params: Value) -> Value {
    let mut command = json!({"method":method,"params":params});
    if !session.is_empty() {
        command["sessionId"] = json!(session);
    }
    command
}

// Creating a native resource has two owners in succession. If a future
// is dropped before the protocol returns the identity, the reader must
// return it. After delivery the receiver itself owns that obligation.
#[derive(Clone, Copy)]
struct Allocation {
    field: &'static str,
    release: &'static str,
}

impl Allocation {
    fn for_method(method: &str) -> Option<Self> {
        let (field, release) = match method {
            "Target.attachToBrowserTarget" => ("sessionId", "Target.detachFromTarget"),
            "Target.createBrowserContext" => ("browserContextId", "Target.disposeBrowserContext"),
            "Target.createTarget" => ("targetId", "Target.closeTarget"),
            _ => return None,
        };
        Some(Self { field, release })
    }
    fn params(self, result: &Value) -> Option<Value> {
        let id = result[self.field].as_str()?;
        Some(json!({(self.field):id}))
    }
}

struct AllocationReply<'a> {
    wire: &'a Wire,
    rx: oneshot::Receiver<Result<Value>>,
    allocation: Allocation,
}

impl Drop for AllocationReply<'_> {
    fn drop(&mut self) {
        self.rx.close();
        if let Ok(Ok(value)) = self.rx.try_recv()
            && let Some(params) = self.allocation.params(&value)
        {
            self.wire.release("", self.allocation.release, params);
        }
    }
}

impl Wire {
    pub fn websocket<T>(socket: WebSocketStream<T>) -> Self
    where
        T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        Self::start(socket)
    }

    pub(super) fn start(socket: impl Transport) -> Self {
        let (tx, rx) = mpsc::channel(64);
        let (update, changed) = watch::channel(0);
        let state = Arc::new(Mutex::new(State::default()));
        let target = state.clone();
        tokio::spawn(async move {
            let result = pump(socket, rx, &target, &update).await;
            target.lock().unwrap().disconnected = Some(match result {
                Err(e) => format!("{e:#}"),
                Ok(()) => "browser disconnected".into(),
            });
        });
        Self { tx, state, changed }
    }

    // Keep the critical section synchronous. Never hold the state while
    // asking a renderer for information needed to complete another event.
    pub fn downgrade(&self) -> WeakWire {
        WeakWire {
            tx: self.tx.downgrade(),
            state: Arc::downgrade(&self.state),
            changed: self.changed.clone(),
        }
    }

    pub fn state<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut self.state.lock().unwrap())
    }

    fn disconnected(&self) -> anyhow::Error {
        anyhow::anyhow!(self.state(|s| {
            s.disconnected
                .clone()
                .unwrap_or_else(|| "browser disconnected".into())
        }))
    }

    // A suspension releases the browser lock so another task can
    // close the page. Observing it must not retain the transport's
    // command sender or keep a dropped browser alive.
    pub fn detached(&self, session: String) -> impl Future<Output = ()> + use<> {
        let mut changes = self.changed.clone();
        let state = Arc::downgrade(&self.state);
        async move {
            loop {
                changes.borrow_and_update();
                if state
                    .upgrade()
                    .is_none_or(|s| s.lock().unwrap().find(&session).is_none())
                {
                    return;
                }
                if changes.changed().await.is_err() {
                    return;
                }
            }
        }
    }

    pub async fn wait<T>(&self, mut check: impl FnMut(&State) -> Option<T>) -> Result<T> {
        let mut changes = self.changed.clone();
        loop {
            if let Some(value) = self.state(|s| check(s)) {
                return Ok(value);
            }
            changes.changed().await.map_err(|_| self.disconnected())?;
        }
    }

    pub fn call<'a>(
        &'a self,
        session: &'a str,
        method: &'a str,
        params: Value,
    ) -> impl Future<Output = Result<Value>> + 'a {
        self.request(message(session, method, params), method, None)
    }

    // A pending predicate, suspended frame or navigation can outlive
    // the ordinary transport watchdog. The owning operation enforces
    // its own deadline and observes closure of the page or world.
    pub(super) async fn wait_call(
        &self,
        session: &str,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        self.exchange(message(session, method, params), method, None)
            .await
    }

    pub(super) async fn protocol_call(
        &self,
        session: &str,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        // A user call may be waiting for a debugger resume or a page
        // promise. Its caller supplies a deadline, including no deadline.
        self.exchange(protocol_message(session, method, params), method, None)
            .await
    }

    // The reader must retain the registration even if the caller stops
    // waiting before the renderer sends its generated script identifier.
    pub async fn install(&self, session: &str, id: Uuid, params: Value) -> Result<()> {
        let reply = self
            .request(
                message(session, super::init::ADD, params),
                super::init::ADD,
                Some(id),
            )
            .await?;
        ensure!(
            reply["identifier"].is_string(),
            "missing initialization script receipt"
        );
        Ok(())
    }

    // The event itself may be arbitrarily far in the future. Its owning
    // page operation controls cancellation and removes the subscription.
    pub async fn listen(
        &self,
        session: &str,
        mut params: Value,
        register: impl FnOnce(&mut State) -> Result<()>,
    ) -> Result<Value> {
        // Queue the installation and publish its cleanup as one state
        // change. Cancellation cannot overtake a full command queue and
        // leave an unowned listener in the page.
        let permit = self.tx.reserve().await.map_err(|_| self.disconnected())?;
        let (reply, rx) = oneshot::channel();
        self.state(|s| -> Result<()> {
            register(s)?;
            if s.engine.inspector() {
                params["_listener"] = json!(true)
            }
            permit.send(Work::One((
                message(session, "Runtime.callFunctionOn", params),
                Some(reply),
                None,
            )));
            Ok(())
        })?;
        rx.await.map_err(|_| self.disconnected())?
    }

    async fn request(&self, command: Value, method: &str, script: Option<Uuid>) -> Result<Value> {
        timeout(
            Duration::from_secs(60),
            self.exchange(command, method, script),
        )
        .await
        .with_context(|| format!("browser did not respond to {method}"))?
    }

    async fn exchange(&self, command: Value, method: &str, script: Option<Uuid>) -> Result<Value> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Work::One((command, Some(reply), script)))
            .await
            .map_err(|_| self.disconnected())?;
        if let Some(allocation) = Allocation::for_method(method) {
            let mut pending = AllocationReply {
                wire: self,
                rx,
                allocation,
            };
            (&mut pending.rx).await
        } else {
            rx.await
        }
        .map_err(|_| self.disconnected())?
        .with_context(|| method.to_owned())
    }

    // Cleanup may run from Drop on a cancelled future. Never issue an
    // operation on the newly selected page in place of its old session.
    pub fn release(&self, session: &str, method: &str, params: Value) {
        self.enqueue(Work::One((message(session, method, params), None, None)));
    }

    // Queue ordered one-way traffic with backpressure. A socket send
    // must not overtake the preceding open, even when the queue fills.
    pub async fn post(&self, (session, method, params): Effect) -> Result<()> {
        self.tx
            .send(Work::One((message(&session, method, params), None, None)))
            .await
            .map_err(|_| self.disconnected())
    }

    // A single script can own more resources than there are queue slots.
    // Post the entire teardown before accepting a subsequent script.
    pub fn release_all(&self, effects: Vec<Effect>) {
        if !effects.is_empty() {
            self.enqueue(Work::Cleanup(effects))
        }
    }
    // A fallback between script owners makes work available without
    // sending a protocol command or receiving another browser event.
    pub fn wake(&self) {
        self.enqueue(Work::Wake)
    }
    fn enqueue(&self, work: Work) {
        if let Err(mpsc::error::TrySendError::Full(work)) = self.tx.try_send(work)
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let tx = self.tx.clone();
            runtime.spawn(async move {
                let _ = tx.send(work).await;
            });
        }
    }
}

// Assign reply IDs at the same point as unsolicited renderer commands.
// Draining here on both completion and detach keeps the queue moving
// even when every response slot had been used by one closing target.
fn schedule_bodies(
    shared: &mut State,
    bodies: &mut HashMap<u64, super::network::har::ReadBody>,
    commands: &mut Vec<Command>,
    sequence: u64,
) {
    while let Some(read) = shared.hars.next(bodies.len()) {
        let method = if read.post {
            "Network.getRequestPostData"
        } else {
            "Network.getResponseBody"
        };
        let msg = message(&read.session, method, json!({"requestId":read.native}));
        bodies.insert(sequence + commands.len() as u64, read);
        commands.push((msg, None, None));
    }
}

async fn pump(
    mut socket: impl Transport,
    mut rx: mpsc::Receiver<Work>,
    state: &Mutex<State>,
    update: &watch::Sender<u64>,
) -> Result<()> {
    let mut sequence = 0u64;
    let mut pending = HashMap::<u64, Response>::new();
    // Keep the cleanup descriptor even when an abandoned response
    // channel is pruned under load.
    let mut allocations = HashMap::<u64, Allocation>::new();
    let mut scripts = HashMap::<u64, (String, Uuid)>::new();
    let mut sources = HashMap::<u64, super::coverage::Source>::new();
    let mut bodies = HashMap::<u64, super::network::har::ReadBody>::new();
    let mut authenticators = HashMap::<u64, String>::new();
    // Unsolicited attachments do not have a waiting caller. Track
    // initialization replies here so a first navigation can wait for
    // installation without blocking the reader on its own response.
    let mut initializing = HashMap::<u64, (String, &'static str)>::new();
    loop {
        let mut commands = Vec::new();
        tokio::select! {
            command = rx.recv() => match command {
                Some(Work::Wake)=>{
                    update.send_modify(|v| *v=v.wrapping_add(1));
                    continue;
                }
                Some(Work::One(command)) => {
                    // Send the delta first, before even a data: navigation
                    // can discard rule usage in the previous renderer.
                    let msg = &command.0;
                    if matches!(msg["method"].as_str(),Some("Page.navigate"|"Page.reload"|"Page.navigateToHistoryEntry"))
                        && let Some(sid) = msg["sessionId"].as_str()
                    {
                        let mut shared = state.lock().unwrap();
                        shared.recording_navigation(sid, &msg["params"]["frameId"]);
                        if let Some(mut source) = super::coverage::Source::checkpoint(&mut shared, sid) {
                            commands.push((message(sid,source.method,source.params.take()),None,None));
                            sources.insert(sequence,source);
                        }
                    }
                    commands.push(command);
                },
                Some(Work::Cleanup(effects))=>commands.extend(effects.into_iter()
                    .map(|(session,method,params)|(message(&session,method,params),None,None))),
                None => {
                    socket.close().await;
                    return Ok(());
                }
            },
            frame = socket.receive() => {
                let Some(mut data) = frame? else { return Ok(()) };
                if let Some(id) = data["id"].as_u64() {
                    if let Some(read)=bodies.remove(&id){
                        let mut shared=state.lock().unwrap();
                        shared.hars.complete(read,&data);
                        schedule_bodies(&mut shared,&mut bodies,&mut commands,sequence);
                        update.send_modify(|v| *v=v.wrapping_add(1));
                    }
                    if let Some(session)=authenticators.remove(&id){
                        let effects=state.lock().unwrap().credential_reply(&session,&data);
                        commands.extend(effects.into_iter().map(|(sid,method,params)|(message(&sid,method,params),None,None)));
                        update.send_modify(|v| *v=v.wrapping_add(1));
                    }
                    if let Some(source)=sources.remove(&id) {
                        source.complete(&mut state.lock().unwrap(),&mut data);
                        update.send_modify(|v| *v=v.wrapping_add(1));
                        continue;
                    }
                    if let Some((session,key))=scripts.remove(&id)
                        && let Some(native)=data["result"]["identifier"].as_str()
                        && let Some((sid,method,params))=state.lock().unwrap().script_ready(&session,key,native) {
                        commands.push((message(&sid,method,params),None,None));
                    }
                    if let Some((session,method))=initializing.remove(&id) {
                        if let Some(t)=state.lock().unwrap().targets.iter_mut().find(|t|t.session==session){
                            t.initializing-=1;
                            if let Some(err)=data.get("error"){
                                t.initialization_error=Some(format!("{method}: {}",err["message"]));
                            }
                        }
                        update.send_modify(|v| *v=v.wrapping_add(1));
                    }else if let Some(reply) = pending.remove(&id) {
                        let value = if let Some(error) = data.get("error") {
                            Err(anyhow::anyhow!("{}",error["message"].as_str().or_else(|| error.as_str()).unwrap_or("browser command failed")))
                        } else {
                            Ok(data["result"].take())
                        };
                        let allocation=allocations.remove(&id);
                        if let Err(Ok(unclaimed)) = reply.send(value)
                            && let Some(a)=allocation && let Some(params)=a.params(&unclaimed) {
                            commands.push((message("",a.release,params),None,None));
                        }
                    }else if let Some(a)=allocations.remove(&id) && let Some(params)=a.params(&data["result"]){
                        commands.push((message("",a.release,params),None,None));
                    }
                } else {
                    let mut shared=state.lock().unwrap();
                    super::proxy::filter_headers(&mut data);
                    if shared.session_event(&mut data) {
                        update.send_modify(|v| *v=v.wrapping_add(1));
                        continue;
                    }
                    let attaching=data["method"]=="Target.attachedToTarget";
                    let detaching=data["method"]=="Target.detachedFromTarget";
                    let attached=attaching.then(||data["params"]["sessionId"].as_str().unwrap_or_default().to_owned());
                    // Fetch metadata on the original session while the
                    // renderer can still answer. The reader keeps moving.
                    if let Some(mut source)=super::coverage::Source::discover(&mut shared,&data,sources.len()<64){
                        commands.push((message(&source.session,source.method,source.params.take()),None,None));
                        sources.insert(sequence,source);
                    }
                    let effects=shared.event(data);
                    if detaching {
                        let retired=bodies.extract_if(|_,read|shared.find(&read.session).is_none()).collect::<Vec<_>>();
                        for (_,read) in retired{
                            shared.hars.complete(read,&Value::Null);
                        }
                        authenticators.retain(|_,sid|shared.find(sid).is_some());
                        sources.retain(|_,source|shared.find(&source.session).is_some());
                        initializing.retain(|_,(sid,_)|shared.find(sid).is_some());
                        scripts.retain(|_,(sid,_)|shared.find(sid).is_some());
                    }
                    let mut effects:Vec<_>=effects.into_iter().map(|e|(e,None)).collect();
                    if let Some(sid)=attached{
                        let index=effects.iter().position(|((_,method,_),_)|*method=="Runtime.runIfWaitingForDebugger").unwrap_or(effects.len());
                        effects.splice(index..index,shared.inherited_scripts(&sid));
                    }
                    for ((session, method, params),script) in effects {
                        // A fast Chromium navigation can commit before
                        // Page.enable replies. The lifecycle replay then
                        // says "load" without a frameNavigated event, so
                        // a subscribed client still sees about:blank.
                        if attaching && (shared.engine.inspector() || script.is_some() ||
                                // A shared tab may have only a viewing
                                // grant. Network access is optional there.
                                (shared.owned && method=="Network.enable") ||
                                matches!(method,"Page.enable"|"Page.setLifecycleEventsEnabled"|"Runtime.addBinding"|"Fetch.enable"|"Page.startScreencast") ||
                                method.starts_with("Emulation.") || method=="Network.setExtraHTTPHeaders" || method=="Page.setBypassCSP")
                            && let Some(t)=shared.targets.iter_mut().find(|t| t.session==session && t.info.kind=="page"){
                            t.initializing+=1;
                            initializing.insert(sequence+commands.len() as u64,(session.clone(),method));
                        }
                        commands.push((message(&session, method, params), None,script));
                    }
                    schedule_bodies(&mut shared,&mut bodies,&mut commands,sequence);
                    update.send_modify(|v| *v = v.wrapping_add(1));
                }
            }
        }
        if commands.is_empty() {
            continue;
        }
        for (mut command, reply, script) in commands {
            if reply.is_none()
                && command["method"]
                    .as_str()
                    .is_some_and(|name| name.starts_with("WebAuthn."))
            {
                authenticators.insert(sequence, command["sessionId"].as_str().unwrap().to_owned());
            }
            // Never deliver a queued input after its owner was cancelled.
            if let Some(reply) = reply {
                if reply.is_closed() {
                    continue;
                }
                if pending.len() >= 128 {
                    pending.retain(|_, tx| !tx.is_closed());
                    if pending.len() >= 128 {
                        let _ =
                            reply.send(Err(anyhow::anyhow!("too many pending browser requests")));
                        continue;
                    }
                }
                if let Some(a) = command["method"].as_str().and_then(Allocation::for_method) {
                    if allocations.len() >= 128 {
                        let _ = reply
                            .send(Err(anyhow::anyhow!("too many pending browser allocations")));
                        continue;
                    }
                    allocations.insert(sequence, a);
                }
                pending.insert(sequence, reply);
            }
            if let Some(id) = script {
                scripts.insert(
                    sequence,
                    (command["sessionId"].as_str().unwrap().to_owned(), id),
                );
            }
            command["id"] = json!(sequence);
            sequence = sequence
                .checked_add(1)
                .context("browser sequence exhausted")?;
            socket.send(command).await?;
        }
        socket.flush().await?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::tungstenite::protocol::Role;

    #[tokio::test]
    async fn cancelled_attachment_is_retired_on_both_sides_of_the_reply() -> Result<()> {
        let (client, server) = tokio::io::duplex(4096);
        let wire =
            Wire::websocket(WebSocketStream::from_raw_socket(client, Role::Client, None).await);
        let mut peer = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
        for method in [
            "Target.attachToBrowserTarget",
            "Target.createBrowserContext",
            "Target.createTarget",
        ] {
            let allocation = Allocation::for_method(method).unwrap();
            for accepted in [false, true] {
                // Poll once to queue the operation, then deliberately leave
                // the receiver unpolled while its answer crosses the wire.
                let mut opening = Box::pin(wire.call("", method, json!({})));
                assert!(futures_util::poll!(&mut opening).is_pending());
                let command = peer.receive().await?.unwrap();
                assert_eq!(command["method"], method);
                let mut pending = Some(opening);
                if !accepted {
                    drop(pending.take());
                }
                let sid = Uuid::new_v4().to_string();
                let before = wire.state(|s| s.sequence);
                Transport::send(
                    &mut peer,
                    json!({"id":command["id"],"result":{(allocation.field):sid}}),
                )
                .await?;
                if accepted {
                    // A subsequent event acts as a barrier after the reply.
                    Transport::send(&mut peer, json!({"method":"Browser.barrier","params":{}}))
                        .await?;
                }
                Transport::flush(&mut peer).await?;
                if accepted {
                    timeout(
                        Duration::from_secs(2),
                        wire.wait(|s| (s.sequence != before).then_some(())),
                    )
                    .await??;
                    drop(pending.take());
                }
                let cleanup = timeout(Duration::from_secs(2), peer.receive())
                    .await??
                    .unwrap();
                assert_eq!(cleanup["method"], allocation.release);
                assert_eq!(cleanup["params"][allocation.field], sid);
            }
        }
        Ok(())
    }
}
