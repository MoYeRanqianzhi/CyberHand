//! The peer owns the browser. Disconnect by dropping the transport, never
//! by invoking Browser.close on its process. One reader consumes events
//! even while a caller is waiting for a navigation or a callback.
use super::{ConnectOptions, state::State};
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

type Reply = oneshot::Sender<Result<Value>>;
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
pub(super) struct Rpc {
    commands: mpsc::Sender<Work>,
    data: Arc<Mutex<State>>,
    changed: watch::Receiver<()>,
    stop: watch::Sender<()>,
}

impl Rpc {
    pub async fn open(endpoint: &str, o: &ConnectOptions) -> Result<Self> {
        if endpoint.starts_with("ws://") || endpoint.starts_with("wss://") {
            let url = url::Url::parse(endpoint)?;
            cdp::validate(&url)?;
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
            out.insert("x-playwright-browser", o.browser.family().parse()?);
            // The matching major and minor protocol version lets official
            // servers reject a mismatch before granting browser access.
            out.insert(
                "user-agent",
                concat!("Playwright/1.67.0 CyberHand/", env!("CARGO_PKG_VERSION")).parse()?,
            );
            let config = WebSocketConfig::default()
                .max_message_size(Some(64 << 20))
                .max_frame_size(Some(64 << 20));
            let (stream, _) = connect_async_with_config(request, Some(config), true)
                .await
                .map_err(|e| match e {
                    tokio_tungstenite::tungstenite::Error::Http(r) => {
                        anyhow::anyhow!("browser handshake returned HTTP {}", r.status())
                    }
                    _ => anyhow::anyhow!("Playwright WebSocket connection failed"),
                })?;
            return Ok(Self::start(stream));
        }
        ensure!(
            o.headers.is_empty(),
            "a browser pipe has no upgrade headers"
        );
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
            Ok(Self::start(Pipe::new(pipe)))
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
            Ok(Self::start(Pipe::new(stream)))
        }
    }

    fn start(mut stream: impl Transport) -> Self {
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
            stop,
        }
    }

    pub fn state<T>(&self, op: impl FnOnce(&mut State) -> T) -> T {
        op(&mut self.data.lock().unwrap())
    }
    pub fn connected(&self) -> bool {
        !self.commands.is_closed()
    }
    pub async fn temporary(&self) -> Result<Temporary<'_>> {
        Ok(Temporary {
            permit: Some(self.commands.reserve().await.map_err(|_| self.error())?),
            handles: vec![],
        })
    }
    pub async fn reserve_release(&self) -> Result<Release> {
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
    pub async fn close(&self) {
        self.stop.send_replace(());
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
    pub async fn wait<T>(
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
        let operation = async {
            let mut permits = self
                .commands
                .reserve_many(2)
                .await
                .map_err(|_| self.error())?;
            let (reply, rx) = oneshot::channel();
            let id = Uuid::new_v4().simple().to_string();
            let message = json!({"id":id,"guid":guid,"method":method,"params":params,
                "metadata":{"timeout":limit.as_millis().min(u32::MAX as u128)}});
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
            timeout(limit, operation)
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
    loop {
        tokio::select! {
            work=rx.recv()=>{
                let message=match work{
                    None=>break,
                    Some(Work::Flush(done))=>{
                        let _=done.send(());
                        continue;
                    }
                    Some(Work::Release{id,kind,method,params})=>{
                        let Ok(guid)=state.lock().unwrap().guid(&id,kind).map(String::from) else{continue};
                        json!({"id":Uuid::new_v4().simple().to_string(),"guid":guid,"method":method,"params":params,"metadata":{}})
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
                        if reply.is_closed(){continue}
                        if pending.len()>=64{
                            let _=reply.send(Err(anyhow::anyhow!("too many pending Playwright operations")));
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
                    // A cancelled request can race with its final response.
                    let Some(reply)=pending.remove(id) else {continue};
                    let result=if let Some(error)=message.get("error"){
                        Err(anyhow::anyhow!("{}",error["error"]["message"].as_str().unwrap_or("Playwright request failed")))
                    }else{Ok(message.get_mut("result").map(Value::take).unwrap_or_else(||json!({})))};
                    let _=reply.send(result);
                }else if message["method"].is_string(){
                    let effects={
                        let mut data=state.lock().unwrap();
                        if !data.event(message)?{break}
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
