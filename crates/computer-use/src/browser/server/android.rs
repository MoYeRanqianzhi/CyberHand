//! An Android endpoint owns exactly one approved device. The device
//! protocol multiplexes independent browser contexts and fixture
//! streams. Each context uses the regular browser channel with its own
//! object table, inputs, routes and cancellation handles.
use super::{
    ServerOptions,
    channel::{Channel, reference, response, types},
    operations,
    transport::Socket,
};
use crate::browser::{
    Browser,
    actions::text,
    android::{
        AndroidAction, AndroidDevice, AndroidLaunch, AndroidSelector, AndroidSocket, AndroidWebView,
    },
    wire::Transport,
};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{
    StreamExt,
    future::{AbortHandle, Abortable, BoxFuture},
    stream::FuturesUnordered,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{mpsc, watch},
    task::{JoinHandle, JoinSet},
    time::{sleep, timeout},
};
use uuid::Uuid;

/// A single-client loopback WebSocket. Dropping the owner revokes the
/// listener and the device. Disconnecting a remote client permits a
/// subsequent client to connect without taking ownership of the device.
pub struct AndroidServer {
    endpoint: String,
    device: Arc<AndroidDevice>,
    task: JoinHandle<Result<()>>,
}
impl AndroidServer {
    /// Publish the host's device grant. The endpoint conveys all the
    /// granted privileges, including any explicitly approved commands.
    pub async fn launch(device: AndroidDevice, options: ServerOptions) -> Result<Self> {
        let device = Arc::new(device);
        let (mut listener, endpoint) = Socket::open(&options, false).await?;
        let active = device.clone();
        let task = tokio::spawn(async move {
            tokio::select! {
                biased;
                _=active.wait_closed()=>Ok(()),
                result=async{
                    loop{
                        let stream=listener.android().await?;
                        let _=Box::pin(serve(active.clone(),stream)).await;
                    }
                }=>result,
            }
        });
        Ok(Self {
            endpoint,
            device,
            task,
        })
    }
    /// Open a client under the exact same grant. The server enforces
    /// package-level UI checks and non-destructive browser startup.
    pub fn connect(
        &self,
        timeout: Duration,
        slow_mo: Duration,
    ) -> impl Future<Output = Result<crate::browser::android::PlaywrightAndroidDevice>> + use<>
    {
        let endpoint = self.endpoint.clone();
        let grant = self.device.grant.clone();
        async move {
            crate::browser::android::PlaywrightAndroidDevice::local(
                &endpoint, grant, timeout, slow_mo,
            )
            .await
        }
    }

    pub fn ws_endpoint(&self) -> &str {
        &self.endpoint
    }
    pub fn connected(&self) -> bool {
        !self.device.is_closed() && !self.task.is_finished()
    }
    pub async fn close(mut self) -> Result<()> {
        self.device.close();
        (&mut self.task).await?
    }
}

impl Drop for AndroidServer {
    fn drop(&mut self) {
        self.device.close();
        self.task.abort();
    }
}

pub(super) struct ContextOwner {
    pub guid: String,
    pub id: Value,
    pub options: Value,
}

fn event(guid: &str, method: &str, params: Value) -> Value {
    json!({"guid":guid,"method":method,"params":params})
}
fn publish(queue: &mut Vec<Value>, owner: &str, kind: &str, init: Value) -> String {
    let guid = format!("{kind}@{}", Uuid::new_v4().simple());
    queue.push(event(
        owner,
        "__create__",
        json!({"guid":guid,"type":kind,"initializer":init}),
    ));
    guid
}

type Views = BTreeMap<String, AndroidWebView>;
fn update(views: &mut Views, live: Vec<AndroidWebView>, owner: &str, out: &mut Vec<Value>) {
    views.retain(|key, v| {
        if live.contains(v) {
            return true;
        }
        out.push(event(owner, "webViewRemoved", json!({"socketName":key})));
        false
    });
    for v in live {
        if views.contains_key(&v.socket_name) {
            continue;
        }
        out.push(event(
            owner,
            "webViewAdded",
            json!({"webView":{"socketName":v.socket_name,"pid":v.pid,"pkg":v.pkg}}),
        ));
        views.insert(v.socket_name.clone(), v);
    }
}

fn selector(mut p: Value, depth: usize) -> Result<AndroidSelector> {
    ensure!(depth < 16, "Android selector too deep");
    let object = p.as_object_mut().context("expected Android selector")?;
    for key in ["clazz", "pkg", "res", "text", "desc"] {
        if let Some(term) = object.get_mut(key) {
            *term = json!({"regex":term.as_str().context("expected Android regular expression")?});
        }
    }
    for key in ["hasChild", "hasDescendant"] {
        if let Some(child) = object.get_mut(key) {
            let condition = selector(child["androidSelector"].take(), depth + 1)?;
            *child = json!({"selector":condition,"maxDepth":child.get("maxDepth")});
        }
    }
    Ok(serde_json::from_value(p)?)
}

enum Outcome {
    Data(Value),
    Views(Value, Vec<AndroidWebView>),
    Stream(AndroidSocket),
    Browser(Box<Browser>, Value),
}

async fn operate(
    device: Arc<AndroidDevice>,
    method: &str,
    mut params: Value,
    view: Option<AndroidWebView>,
) -> Result<Outcome> {
    let decode = |p: &Value| -> Result<Vec<u8>> { Ok(STANDARD.decode(text(p, "file")?)?) };
    match method {
        "screenshot" => {
            return Ok(Outcome::Data(
                json!({"binary":STANDARD.encode(device.screenshot().await?)}),
            ));
        }
        "shell" => {
            let bytes = device.shell(text(&params, "command")?).await?;
            return Ok(Outcome::Views(
                json!({"result":STANDARD.encode(bytes)}),
                device.web_views().await?,
            ));
        }
        "open" => {
            return Ok(Outcome::Stream(
                device.open(text(&params, "command")?).await?,
            ));
        }
        "push" => {
            let mode = params
                .get("mode")
                .map(|v| serde_json::from_value(v.clone()))
                .transpose()?
                .unwrap_or(0o644);
            device
                .push(&decode(&params)?, text(&params, "path")?, mode)
                .await?;
        }
        "installApk" => {
            let args = params
                .get("args")
                .map(|v| serde_json::from_value::<Vec<String>>(v.clone()))
                .transpose()?;
            // A Playwright client can include the final size switch.
            // This endpoint supplies both that switch and the byte count.
            let args = args.as_deref().map(|a| match a.split_last() {
                Some((last, rest)) if last == "-S" => rest,
                _ => a,
            });
            device.install_apk(&decode(&params)?, args).await?;
        }
        "connectToWebView" => {
            let browser = device
                .connect_to_web_view(&view.context("Android WebView closed")?)
                .await?;
            return Ok(Outcome::Browser(Box::new(browser), json!({})));
        }
        "launchBrowser" => {
            let map = params.as_object_mut().context("expected browser options")?;
            let mut launch = json!({});
            for field in ["pkg", "args", "proxy"] {
                if let Some(v) = map.remove(field) {
                    launch[field] = v
                }
            }
            let launch: AndroidLaunch = serde_json::from_value(launch)?;
            if let Some(video) = map.get_mut("recordVideo") {
                video
                    .as_object_mut()
                    .context("invalid Android recording options")?
                    .remove("dir");
            }
            ensure!(
                map.get("storageState").is_none_or(Value::is_object),
                "expected storage state data"
            );
            if let Some(entries) = params.get("selectorEngines") {
                super::selector::validate(
                    entries.as_array().context("expected selector engines")?,
                    None,
                )?;
            }
            let mut settings = params.clone();
            if let Some(headers) = params.get("extraHTTPHeaders") {
                settings["extraHTTPHeaders"] = operations::headers(headers)?;
            }
            for key in ["clientCertificates", "storageState", "httpCredentials"] {
                params.as_object_mut().unwrap().remove(key);
            }
            let mut browser = Box::pin(device.launch_browser(launch)).await?;
            Box::pin(browser.configure_context(None, &settings, true)).await?;
            return Ok(Outcome::Browser(Box::new(browser), params));
        }
        _ => {
            let fields = params
                .as_object_mut()
                .context("expected Android parameters")?;
            let target = fields
                .remove("androidSelector")
                .map(|s| selector(s, 0))
                .transpose()?;
            if matches!(method, "wait" | "info") {
                let target = target.as_ref().context("expected Android selector")?;
                let gone = params["state"] == "gone";
                loop {
                    let info = device.info(target).await?;
                    if method == "info" && info.is_some() {
                        return Ok(Outcome::Data(json!({"info":info})));
                    }
                    if method == "wait" && gone != info.is_some() {
                        break;
                    }
                    sleep(Duration::from_millis(100)).await;
                }
            } else {
                ensure!(
                    method.starts_with("input") == target.is_none(),
                    "expected an Android widget or a coordinate input"
                );
                if method == "inputSwipe" {
                    let segment = fields
                        .get_mut("segments")
                        .and_then(Value::as_array_mut)
                        .filter(|v| v.len() >= 2)
                        .context("expected Android swipe path")?;
                    let from = segment.remove(0);
                    fields.insert("from".into(), from);
                }
                fields.insert(
                    "kind".into(),
                    json!(if method == "inputPress" {
                        "press"
                    } else {
                        method
                    }),
                );
                let action: AndroidAction = serde_json::from_value(params)?;
                while !device.act(target.as_ref(), action.clone()).await? {
                    sleep(Duration::from_millis(100)).await;
                }
            }
        }
    }
    Ok(Outcome::Data(Value::Null))
}

// The parent is the sole writer to the WebSocket. Child channels send
// their normal create/dispose messages through this bounded queue, so
// an object can only route requests back to its originating channel.
type Output = mpsc::Sender<(Uuid, Value)>;
struct Relay {
    key: Uuid,
    output: Output,
    input: mpsc::Receiver<Value>,
}
impl Transport for Relay {
    async fn receive(&mut self) -> Result<Option<Value>> {
        Ok(self.input.recv().await)
    }
    async fn send(&mut self, value: Value) -> Result<()> {
        self.output
            .send((self.key, value))
            .await
            .context("Android client closed")
    }
    async fn flush(&mut self) -> Result<()> {
        Ok(())
    }
    async fn close(&mut self) {}
}

async fn browser_child(mut browser: Browser, owner: ContextOwner, relay: Relay) -> Result<()> {
    let native = browser.context_id(None)?;
    browser.contexts.insert(String::new(), native.clone());
    browser.guest = true;
    let (_shutdown, closing) = watch::channel(());
    let (_published, visible) = watch::channel(HashSet::from([native]));
    Box::pin(Channel::serve(
        browser,
        relay,
        closing,
        visible,
        super::channel::Access {
            device: Some(owner),
            ..Default::default()
        },
    ))
    .await
}

async fn socket_child(mut socket: AndroidSocket, guid: String, mut relay: Relay) -> Result<()> {
    loop {
        tokio::select! {
            input=relay.input.recv()=>{
                let Some(message)=input else{break};
                if message["method"]=="__abort__"{continue}
                let close=message["method"]=="close";
                let operation=async{
                    if close{return Ok(Value::Null)}
                    ensure!(message["method"]=="write","unknown Android socket method");
                    let data=STANDARD.decode(text(&message["params"],"data")?)?;
                    timeout(Duration::from_secs(30),socket.write(&data)).await??;
                    Ok(Value::Null)
                }.await;
                relay.send(response(message["id"].clone(),operation)).await?;
                if close{break}
            }
            data=socket.read()=>{
                let data=data?;
                if data.is_empty(){break}
                relay.send(event(&guid,"data",json!({"data":STANDARD.encode(data)}))).await?;
            }
        }
    }
    Ok(())
}

struct Children {
    senders: HashMap<Uuid, mpsc::Sender<Value>>,
    objects: HashMap<String, Uuid>,
    inflight: HashMap<Value, Uuid>,
    roots: HashMap<Uuid, String>,
    tasks: JoinSet<()>,
    output: Output,
}

impl Children {
    fn new(output: Output) -> Self {
        Self {
            senders: Default::default(),
            objects: Default::default(),
            inflight: Default::default(),
            roots: Default::default(),
            tasks: JoinSet::new(),
            output,
        }
    }
    fn relay(&mut self) -> Relay {
        let (tx, input) = mpsc::channel(32);
        let key = Uuid::new_v4();
        self.senders.insert(key, tx);
        Relay {
            key,
            input,
            output: self.output.clone(),
        }
    }
    fn start(&mut self, key: Uuid, work: impl Future<Output = Result<()>> + Send + 'static) {
        let output = self.output.clone();
        self.tasks.spawn(async move {
            let _ = work.await;
            let _ = output.send((key, Value::Null)).await;
        });
    }
    fn deliver(&mut self, message: Value) -> Result<()> {
        let abort = message["method"] == "__abort__";
        let key = if abort {
            self.inflight.get(&message["params"]["id"])
        } else {
            self.objects.get(text(&message, "guid")?)
        };
        let key = *key.context("object is closed or belongs to another connection")?;
        let id = message["id"].clone();
        self.senders[&key]
            .try_send(message)
            .context("Android context unavailable or busy")?;
        if !abort {
            self.inflight.insert(id, key);
        }
        Ok(())
    }
    fn forward(&mut self, key: Uuid, message: Value, out: &mut Vec<Value>) -> Result<()> {
        if message.is_null() {
            if let Some(guid) = self.roots.remove(&key) {
                out.push(event(&guid, "close", json!({})));
                out.push(event(&guid, "__dispose__", json!({"reason":"scopeClosed"})));
            }
            self.senders.remove(&key);
            self.objects.retain(|_, owner| *owner != key);
            self.inflight.retain(|id, owner| {
                if *owner != key {
                    return true;
                }
                out.push(response(
                    id.clone(),
                    Err(anyhow::anyhow!("Android context closed")),
                ));
                false
            });
            return Ok(());
        }
        if let Some(id) = message.get("id") {
            self.inflight.remove(id);
        }
        match message["method"].as_str() {
            Some("__create__") => {
                let guid = text(&message["params"], "guid")?.to_owned();
                ensure!(self.objects.len() < 16384, "too many Android objects");
                self.objects.insert(guid.clone(), key);
                if message["params"]["type"] == "BrowserContext" {
                    self.roots.insert(key, guid);
                }
            }
            Some("__dispose__") => {
                let guid = text(&message, "guid")?;
                self.objects.remove(guid);
                if self.roots.get(&key).is_some_and(|v| v == guid) {
                    self.roots.remove(&key);
                }
            }
            _ => {}
        }
        out.push(message);
        Ok(())
    }
}

async fn serve(device: Arc<AndroidDevice>, mut stream: impl Transport) -> Result<()> {
    let first = timeout(Duration::from_secs(5), stream.receive())
        .await??
        .context("no Android initializer")?;
    ensure!(
        first["guid"] == "" && first["method"] == "initialize",
        "invalid Android initializer"
    );
    let mut out = Vec::new();
    let mut init = types(|kind, fields| publish(&mut out, "", kind, fields));
    let guid = publish(
        &mut out,
        text(&init["android"], "guid")?,
        "AndroidDevice",
        json!({"serial":device.serial(),"model":device.model()}),
    );
    let mut views = Views::new();
    update(&mut views, device.web_views().await?, &guid, &mut out);
    init["preConnectedAndroidDevice"] = reference(&guid);
    let sdk = publish(&mut out, "", "Playwright", init);
    out.push(response(
        first["id"].clone(),
        Ok(json!({"playwright":reference(&sdk)})),
    ));
    let (tx, mut messages) = mpsc::channel(64);
    let mut children = Children::new(tx);
    let mut active = HashMap::<Value, AbortHandle>::new();
    let mut pending = FuturesUnordered::<BoxFuture<'static, (Value, Result<Outcome>)>>::new();
    let mut closing = false;
    loop {
        if !out.is_empty() {
            timeout(Duration::from_secs(10), async {
                for msg in out.drain(..) {
                    stream.send(msg).await?
                }
                stream.flush().await
            })
            .await??;
        }
        if closing {
            stream.close().await;
            return Ok(());
        }
        tokio::select! {
            Some((key,message))=messages.recv()=>children.forward(key,message,&mut out)?,
            _=children.tasks.join_next(),if !children.tasks.is_empty()=>{},
            Some((id,result))=pending.next(),if !pending.is_empty()=>{
                active.remove(&id);
                let value=match result{
                    Ok(Outcome::Data(value))=>Ok(value),
                    Ok(Outcome::Views(value,live))=>{
                        update(&mut views,live,&guid,&mut out);
                        Ok(value)
                    }
                    Ok(Outcome::Stream(socket))=>{
                        let relay=children.relay();
                        let socket_id=publish(&mut out,&guid,"AndroidSocket",json!({}));
                        children.objects.insert(socket_id.clone(),relay.key);
                        children.roots.insert(relay.key,socket_id.clone());
                        children.start(relay.key,socket_child(socket,socket_id.clone(),relay));
                        Ok(json!({"socket":reference(&socket_id)}))
                    }
                    Ok(Outcome::Browser(browser,options))=>{
                        let relay=children.relay();
                        children.inflight.insert(id.clone(),relay.key);
                        let owner=ContextOwner{id,guid:guid.clone(),options};
                        children.start(relay.key,browser_child(*browser,owner,relay));
                        continue
                    }
                    Err(error)=>Err(error),
                };
                out.push(response(id,value));
            }
            input=stream.receive()=>{
                let Some(message)=input? else{return Ok(())};
                let method=text(&message,"method")?;
                if method=="__waitInfo__"{continue}
                if method=="__abort__"{
                    if let Some(handle)=active.get(&message["params"]["id"]){handle.abort()}
                    else{let _=children.deliver(message);}
                    continue
                }
                let id=message["id"].clone();
                ensure!((id.as_u64().is_some_and(|i|i>0)||id.as_str().is_some_and(|s|!s.is_empty()&&s.len()<=128))
                    && !active.contains_key(&id) && !children.inflight.contains_key(&id),"invalid Android command ID");
                if active.len()+children.inflight.len()>=64{
                    out.push(response(id,Err(anyhow::anyhow!("too many pending Android requests"))));
                    continue
                }
                if message["guid"]!=guid{
                    if let Err(error)=children.deliver(message){out.push(response(id,Err(error)))}
                    continue
                }
                if method=="close"{
                    out.push(response(id,Ok(Value::Null)));
                    out.push(event(&guid,"close",json!({})));
                    closing=true;
                    continue
                }
                if matches!(method,"launchBrowser"|"connectToWebView"|"open") && children.senders.len()+active.len()>=16{
                    out.push(response(id,Err(anyhow::anyhow!("close an Android stream or context first"))));
                    continue
                }
                let (stop,cancel)=AbortHandle::new_pair();
                active.insert(id.clone(),stop);
                let method=method.to_owned();
                let params=message.get("params").cloned().unwrap_or_else(||json!({}));
                let view=params["socketName"].as_str().and_then(|k|views.get(k)).cloned();
                let device=device.clone();
                let ms=message["metadata"]["timeout"].as_f64().filter(|v|*v>0.0).unwrap_or(300000.0).ceil().clamp(1.0,300000.0) as u64;
                pending.push(Box::pin(async move{
                    let work=Box::pin(operate(device,&method,params,view));
                    let result=match timeout(Duration::from_millis(ms),Abortable::new(work,cancel)).await{
                        Err(_)=>Err(anyhow::anyhow!("Android {method} timed out")),
                        Ok(Err(_))=>Err(anyhow::anyhow!("operation aborted")),
                        Ok(Ok(reply))=>reply,
                    };
                    (id,result)
                }));
            }
        }
    }
}
