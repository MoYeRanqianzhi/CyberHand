//! A channel owns a capability table. Native target IDs, context names
//! and script identities never come from the client's command parameters.
//! Only control-plane changes mutate the owner's view. Page operations run
//! concurrently, so a dialog, route or a second promise can unblock them.
use super::{api, network, operations, serialized, socket};
use crate::browser::{ApiResponse, Browser, ScriptCommands, Tab, actions::text, wire::Transport};
use anyhow::{Context, Result, ensure};
use futures_util::{
    StreamExt,
    future::{AbortHandle, Abortable, BoxFuture},
    stream::FuturesUnordered,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::{sync::watch, time::timeout};
use uuid::Uuid;

// A handle from another connection is indistinguishable from a
// retired one. The client treats this error as success for repeat
// close calls while still rejecting ordinary operations on the handle.
const CLOSED_OBJECT: &str = "object is closed or belongs to another connection";

#[derive(Clone, Default)]
pub(super) struct Scope {
    pub context: String,
    pub tab: String,
    pub frame: Option<String>,
    pub worker: Option<String>,
}
#[derive(Clone)]
pub(super) struct Object {
    pub kind: &'static str,
    pub parent: String,
    pub scope: Scope,
    pub data: Value,
}

// Extra capabilities come from the listener that accepted the transport.
// A client cannot opt into them through an initialize request.
#[derive(Default)]
pub(super) struct Access {
    pub device: Option<super::android::ContextOwner>,
    pub driver: Option<super::driver::LaunchReply>,
    pub process_owner: Option<tokio::sync::oneshot::Sender<()>>,
    pub member: Option<super::room::Member>,
    pub forward: Option<Box<super::forward::Forward>>,
}

pub(super) struct Channel {
    pub browser: Browser,
    pub run: Uuid,
    pub objects: HashMap<String, Object>,
    pub(super) private: HashSet<String>,
    deferred: HashSet<String>,
    pub(super) reusable: Option<super::reuse::Reusable>,
    subscriptions: HashSet<(String, String)>,
    pub(super) requests: api::Store,
    pub(super) streams: super::artifact::Streams,
    pub(super) archives: super::artifact::Archives,
    pub(super) movies: HashMap<String, crate::browser::RecordedVideo>,
    pub(super) frames: super::screencast::Frames,
    pub(super) handlers: super::handlers::Store,
    pub(super) debug: super::debugger::Store,
    pub(super) recorder: super::recorder::Store,
    pub(super) recordings: super::recording::Store,
    pub(super) uploads: HashMap<String, super::upload::Upload>,
    pub(super) traffic: network::Traffic,
    pub(super) socket_rules: HashMap<String, socket::Rule>,
    pub(super) cursor: u64,
    pub(super) lifecycle_sequence: Option<u64>,
    pub(super) idle_deadline: Option<tokio::time::Instant>,
    outgoing: Vec<Value>,
    closing: bool,
    device_child: bool,
    process_owner: Option<tokio::sync::oneshot::Sender<()>>,
    persistent: bool,
    pub(super) member: Option<super::room::Member>,
    forward: Option<Box<super::forward::Forward>>,
}

pub(super) fn reference(guid: &str) -> Value {
    json!({"guid":guid})
}

pub(super) fn response(id: Value, result: Result<Value>) -> Value {
    match result {
        // A void write/close has no result field. The official
        // WritableStream forwards a truthy value as a stream error.
        Ok(Value::Null) => json!({"id":id}),
        Ok(value) => json!({"id":id,"result":value}),
        Err(error) => {
            let message = format!("{error:#}");
            let name = if message == CLOSED_OBJECT {
                "TargetClosedError"
            } else if message.contains("timed out") || error.is::<tokio::time::error::Elapsed>() {
                "TimeoutError"
            } else if message == "operation aborted" {
                "AbortError"
            } else {
                "Error"
            };
            json!({"id":id,"error":{"error":{"name":name,"message":message}}})
        }
    }
}

// Both pre-launched endpoints expose the same SDK roots. The selected
// browser or device is published separately by its connection owner.
pub(super) fn types(mut create: impl FnMut(&'static str, Value) -> String) -> Value {
    let mut init = json!({});
    for name in ["chromium", "firefox", "webkit"] {
        init[name] = reference(&create(
            "BrowserType",
            json!({"name":name,"executablePath":""}),
        ));
    }
    for (key, kind) in [("android", "Android"), ("electron", "Electron")] {
        init[key] = reference(&create(kind, json!({})));
    }
    init
}

struct Done {
    id: Value,
    guid: String,
    method: String,
    result: Result<Outcome>,
}
type Pending = FuturesUnordered<BoxFuture<'static, Done>>;

// Cancellation carries the client's reason separately from the wakeup
// so a waiting assertion can keep its most recent observation.
struct Active {
    handle: AbortHandle,
    reason: Arc<OnceLock<String>>,
    context: String,
}

impl Channel {
    pub async fn serve(
        browser: Browser,
        mut stream: impl Transport,
        mut shutdown: watch::Receiver<()>,
        visible: super::Published,
        access: Access,
    ) -> Result<()> {
        let cursor = browser.event_cursor();
        let mut peer = Self {
            browser,
            run: Uuid::new_v4(),
            objects: HashMap::new(),
            private: HashSet::new(),
            deferred: Default::default(),
            reusable: None,
            subscriptions: HashSet::new(),
            requests: api::Store::default(),
            streams: Default::default(),
            archives: Default::default(),
            movies: Default::default(),
            frames: Default::default(),
            handlers: Default::default(),
            debug: Default::default(),
            recorder: Default::default(),
            recordings: Default::default(),
            uploads: HashMap::new(),
            traffic: network::Traffic::default(),
            socket_rules: HashMap::new(),
            cursor,
            lifecycle_sequence: None,
            idle_deadline: None,
            outgoing: Vec::new(),
            closing: false,
            device_child: access.device.is_some(),
            process_owner: access.process_owner,
            persistent: access.driver.as_ref().is_some_and(|d| d.persistent),
            member: access.member,
            forward: access.forward,
        };
        peer.browser.wire.state(|s| s.sessions.connect(peer.run));
        if let Some(owner) = access.driver {
            // The driver has already initialized Playwright and the three
            // BrowserTypes. Publish only this launch under its issuing type.
            peer.recordings.files = Some(owner.files);
            peer.deferred = owner.deferred;
            if peer.browser.electron.is_some() {
                let result = peer.publish_electron(&owner.parent, owner.options)?;
                peer.reply(owner.id, Ok(result));
            } else {
                let guid = peer.publish_browser(&owner.parent);
                peer.publish_existing(&guid, &owner.options)?;
                let mut result = json!({"browser":reference(&guid)});
                if let Ok(context) = peer.context("") {
                    result[if owner.persistent {
                        "context"
                    } else {
                        "defaultContext"
                    }] = reference(&context);
                }
                peer.reply(owner.id, Ok(result));
            }
        }
        if let Some(owner) = access.device {
            // An Android context is owned directly by the remote
            // device. Publish only its pages, never a Browser object
            // through which the peer could create other contexts.
            let context = peer.publish_context(&owner.guid, "", owner.options);
            for tab in peer.browser.tabs() {
                peer.publish_page(&tab)?;
            }
            for worker in peer.browser.service_workers(Some(""))? {
                peer.publish_service_worker(&worker.id, &worker.context, &worker.url);
            }
            peer.reply(owner.id, Ok(json!({"context":reference(&context)})));
        }
        let result = tokio::select! {
            _=shutdown.changed()=>Ok(()),
            result=Box::pin(peer.interact(&mut stream,visible))=>result,
        };
        // Drop all pending futures before releasing this peer's renderer
        // objects. A connection never performs global wire cleanup.
        peer.forward = None;
        // A local SDK can lend its current pages. End every borrowed
        // connection before dismantling the SDK's private contexts.
        let published = Box::pin(peer.browser.unbind()).await;
        peer.browser.release_input();
        ScriptCommands::default().release(&peer.browser, Some(peer.run));
        let _ = timeout(Duration::from_millis(300), stream.close()).await;
        if let Some(member) = &peer.member {
            member.disconnect(&peer.browser, &mut peer.private);
        }
        // All private contexts have independent native IDs. Limit the
        // entire disconnect to one close budget, even for a full peer.
        futures_util::future::join_all(std::mem::take(&mut peer.private).into_iter().map(|name| {
            let mut browser = peer.browser.view();
            async move {
                if let Some(id) = browser.contexts.get(&name).cloned() {
                    let closed = timeout(
                        Duration::from_secs(3),
                        Box::pin(browser.close_context(&name)),
                    )
                    .await;
                    if !matches!(closed, Ok(Ok(()))) {
                        browser.wire.release(
                            "",
                            "Target.disposeBrowserContext",
                            json!({"browserContextId":id}),
                        );
                    }
                }
            }
        }))
        .await;
        result.and(published)
    }

    pub(super) fn revoke(&mut self, visible: &HashSet<String>) {
        let mut closed = vec![];
        self.browser.contexts.retain(|name, id| {
            if self.private.contains(name) || visible.contains(id) {
                return true;
            }
            closed.push((name.clone(), id.clone()));
            false
        });
        for (name, id) in closed {
            self.browser.download_dirs.remove(&id);
            if let Ok(guid) = self.context(&name) {
                self.close_targets(&name);
                self.emit(&guid, "close", json!({}));
                self.dispose(&guid);
            }
        }
    }

    async fn finish_command(
        &mut self,
        done: Done,
        active: &mut HashMap<Value, Active>,
    ) -> Result<()> {
        active.remove(&done.id);
        self.events().await?;
        let value = done
            .result
            .and_then(|result| self.complete(&done.guid, &done.method, result));
        self.reply(done.id, value);
        Ok(())
    }

    // Abort and drop each old operation before a new generation can
    // acquire the native partition. Polling only the cancelled futures
    // could leave a finished command from another context unacknowledged.
    async fn stop_reused(
        &mut self,
        active: &mut HashMap<Value, Active>,
        pending: &mut Pending,
        reason: &str,
    ) -> Result<()> {
        let Some(name) = self.reusable_name().map(String::from) else {
            return Ok(());
        };
        for job in active.values().filter(|job| job.context == name) {
            let _ = job.reason.set(reason.chars().take(1024).collect());
            job.handle.abort()
        }
        while active.values().any(|job| job.context == name) {
            let done = pending.next().await.context("missing context operation")?;
            self.finish_command(done, active).await?;
        }
        Ok(())
    }

    async fn interact(
        &mut self,
        stream: &mut impl Transport,
        mut visible: super::Published,
    ) -> Result<()> {
        let wire = self.browser.wire.clone();
        self.revoke(&visible.borrow_and_update());
        let mut updates = self.member.as_ref().and_then(|m| m.updates());
        let mut resumes = self.member.as_ref().map(|m| m.resumes());
        if let Some(sub) = &mut updates {
            sub.apply(self)?;
        }
        let mut active: HashMap<Value, Active> = HashMap::new();
        let mut pending = Pending::new();
        let main = self.browser.electron.as_ref().and_then(|app| {
            let guid = self.find("ElectronApplication", |_| true)?;
            Some((app.node.clone(), guid))
        });
        let mut main_cursor = main
            .as_ref()
            .map_or(0, |(node, _)| node.state(|s| s.sequence));
        loop {
            if !self.deferred.is_empty() {
                self.publish_attached()?;
            }
            self.events().await?;
            self.bindings().await?;
            self.routes().await?;
            self.frame_events()?;
            self.inspector_debug();
            if let Some(member) = &mut self.member {
                member.report_pause(self.debug.paused());
            }
            self.flush(stream).await?;
            if self.closing {
                return Ok(());
            }
            let cursor = self.cursor;
            let observed = self.lifecycle_sequence;
            let idle = self.idle_deadline;
            let resumed = !self.debug.resumed.is_empty();
            tokio::select! {
                event=async {
                    main.as_ref().unwrap().0.wait(|s|(s.sequence>main_cursor).then_some(())).await
                }, if main.is_some()=>{
                    if event.is_err(){return Ok(())}
                    let app=&main.as_ref().unwrap().1;
                    let capture=self.subscriptions.contains(&(app.clone(),"console".into()));
                    main_cursor=self.electron_console(app,main_cursor,capture)?;
                },
                _=async { resumes.as_mut().unwrap().changed().await }, if resumes.is_some()=>{
                    let all=*resumes.as_mut().unwrap().borrow_and_update();
                    self.resume_all(all);
                },
                _=async { updates.as_mut().unwrap().changed().await }, if updates.is_some() => {
                    updates.as_mut().unwrap().apply(self)?;
                },
                packet=super::forward::Forward::next(&mut self.forward)=>{
                    let (method,params)=packet?;
                    let guid=self.forward.as_ref().unwrap().guid.clone();
                    self.emit(&guid,method,params);
                }
                result=visible.changed()=>{
                    if result.is_err(){return Ok(())}
                    self.revoke(&visible.borrow_and_update());
                },
                _=async {tokio::time::sleep_until(idle.unwrap()).await}, if idle.is_some()=>{},
                _=wire.wait(|s|(observed!=Some(s.lifecycle_sequence) || s.journal.advanced(cursor) || Self::attachment_changed(&self.deferred, s) || s.calls.waiting(self.run) || s.sessions.ready(self.run) ||
                    s.targets.iter().any(|t|t.routes.waiting(self.run)||t.frame_waiting(self.run))).then_some(()))=>{if !self.browser.connected(){return Ok(())}},
                _=self.handlers.ready.notified()=>self.locator_events(),
                _=self.recorder.ready.notified()=>self.record_actions(),
                Some(control)=self.recorder.controls.receiver.recv(), if !resumed=>Box::pin(self.inspector_control(control)).await,
                Some(check)=self.debug.points.recv()=>self.debug_point(check),
                Some(done)=pending.next(),if !pending.is_empty()=>{
                    self.finish_command(done,&mut active).await?;
                },
                incoming=async{
                    if resumed {Ok(self.debug.resumed.pop_front())}
                    else if self.objects.is_empty(){timeout(Duration::from_secs(5),stream.receive()).await?}else{stream.receive().await}
                }=>{
                    let Some(mut request)=incoming? else{return Ok(())};
                    let method=text(&request,"method")?;
                    if method=="__waitInfo__"{continue}
                    if method=="__abort__"{
                        if let Some(job)=active.get(&request["params"]["id"]){
                            if let Some(reason)=request["params"]["reason"].as_str(){
                                let _=job.reason.set(reason.chars().take(1024).collect());
                            }
                            job.handle.abort()
                        }else if self.debug.stopped_request(&request["params"]["id"]){
                            self.reply(request["params"]["id"].clone(),Err(anyhow::anyhow!("operation aborted")));
                        }
                        continue
                    }
                    // Recent clients prefix command numbers with a random
                    // connection ID. Preserve both representations exactly.
                    let id=request["id"].clone();
                    let guid=text(&request,"guid")?;
                    let normal=id.as_u64().is_some_and(|i|i>0)||id.as_str().is_some_and(|s|!s.is_empty()&&s.len()<=128);
                    // Official clients reserve negative IDs for network
                    // traffic. A full queue of page commands must never
                    // block the replies needed to finish those commands.
                    if let Some(forward)=self.forward.as_mut().filter(|f|!f.guid.is_empty() && f.guid==guid) {
                        ensure!((normal||id.as_i64().is_some_and(|v|v<0))&&!active.contains_key(&id)&&!self.debug.stopped_request(&id),"invalid forwarding id");
                        let reply=forward.reply(method,&request["params"]).map(|_|Value::Null);
                        self.reply(id,reply);
                        continue
                    }
                    ensure!(normal&&!active.contains_key(&id)&&!self.debug.stopped_request(&id),"invalid channel command id");
                    let mut params=request.get("params").cloned().unwrap_or_else(||json!({}));
                    ensure!(params.is_object(),"expected channel parameters");
                    if let Some(ms)=request["metadata"]["timeout"].as_f64(){
                        // The SDK transmits zero for a call without a deadline.
                        // Cancellation and disconnection still drop its work.
                        if !(0.0..=9_007_199_254_740_991.0).contains(&ms) {
                            self.reply(id,Err(anyhow::anyhow!("invalid command timeout")));
                            continue
                        }
                        params["timeout"]=json!(ms.ceil() as u64);
                    }
                    if matches!(method,"disconnectFromReusedContext"|"newContextForReuse") &&
                        self.objects.get(guid).is_some_and(|o|o.kind=="Browser"){
                        let reason=params["reason"].as_str().unwrap_or("Context reused");
                        Box::pin(self.stop_reused(&mut active,&mut pending,reason)).await?;
                    }
                    // A fully occupied session must always be able to
                    // resume its pending input. A resumed request already
                    // owns its slot and must not consume a second step.
                    if !resumed && !self.objects.get(guid).is_some_and(|o|o.kind=="Debugger") {
                        if active.len()+self.debug.parked()>=64 || self.objects.len()>8192 {
                            self.reply(id,Err(anyhow::anyhow!("browser connection has too many pending operations or objects")));
                            continue
                        }
                        match self.debug_start(&mut request) {
                            Ok(true)=>continue,
                            Err(e)=>{self.reply(id,Err(e));continue},
                            Ok(false)=>{}
                        }
                    }
                    let guid=text(&request,"guid")?;
                    let method=text(&request,"method")?;
                    match Box::pin(self.request(&id,guid,method,&params)).await {
                        Ok(Command::Reply(value))=>self.reply(id,Ok(value)),
                        Err(error)=>self.reply(id,Err(error)),
                        Ok(command)=>{
                            let (handle,registration)=AbortHandle::new_pair();
                            let reason=Arc::new(OnceLock::new());
                            let context=self.objects.get(guid).map(|o|o.scope.context.clone()).unwrap_or_default();
                            active.insert(id.clone(),Active{handle,reason:reason.clone(),context});
                            let guid=guid.to_owned();
                            let method=method.to_owned();
                            pending.push(Box::pin(async move{
                                let result=match command{
                                    Command::Work(work)=>Abortable::new(work,registration).await.unwrap_or_else(|_|Err(anyhow::anyhow!("operation aborted"))),
                                    Command::Expect(check)=>Box::pin(check.run(registration,&reason)).await.map(Outcome::Value),
                                    Command::Reply(_)=>unreachable!(),
                                };
                                Done{id,guid,method,result}
                            }));
                        }
                    }
                }
            }
        }
    }

    async fn flush(&mut self, stream: &mut impl Transport) -> Result<()> {
        if self.outgoing.is_empty() {
            return Ok(());
        }
        timeout(Duration::from_secs(10), async {
            for message in self.outgoing.drain(..) {
                stream.send(message).await?
            }
            stream.flush().await
        })
        .await?
    }
    pub(super) fn reply(&mut self, id: Value, result: Result<Value>) {
        self.debug_end(&id, &result);
        if let Err(error) = &result
            && let Some(failure) = error.downcast_ref::<super::expect::Failure>()
        {
            self.outgoing.push(failure.reply(id));
            return;
        }
        self.outgoing.push(response(id, result));
    }
    pub fn emit(&mut self, guid: &str, method: &str, params: Value) {
        self.outgoing
            .push(json!({"guid":guid,"method":method,"params":params}));
    }
    pub fn create(
        &mut self,
        parent: &str,
        kind: &'static str,
        scope: &Scope,
        initializer: Value,
        data: Value,
    ) -> String {
        // Reused browser identity survives a worker handoff. Every other
        // identifier, including each new page handle, stays channel-local.
        let guid = if kind == "Browser" && self.member.is_some() {
            format!("Browser@{}", self.browser.id())
        } else {
            format!("{kind}@{}", Uuid::new_v4().simple())
        };
        self.emit(
            parent,
            "__create__",
            json!({"type":kind,"guid":guid,"initializer":initializer}),
        );
        if kind == "Frame" {
            self.lifecycle_sequence = None;
        }
        self.objects.insert(
            guid.clone(),
            Object {
                kind,
                parent: parent.into(),
                scope: scope.clone(),
                data,
            },
        );
        guid
    }
    pub(super) fn adopt(&mut self, parent: &str, child: &str) {
        self.objects.get_mut(child).unwrap().parent = parent.into();
        self.emit(parent, "__adopt__", reference(child));
    }
    fn forget(&mut self, guid: &str) {
        self.socket_rules.remove(guid);
        if let Some(object) = self.objects.remove(guid) {
            match object.kind {
                "BrowserContext" => {
                    self.forget_debugger(&object);
                    self.forget_recorder(&object.scope.context);
                    self.browser
                        .wire
                        .state(|s| s.sessions.revoke(self.run, &object.scope.context));
                }
                "Page" => {
                    self.forget_debugger(&object);
                    self.recorder_page_closed(&object.scope.context, &object.scope.tab);
                    self.handlers.forget(&object.scope.tab);
                    self.frames.forget(guid)
                }
                "WritableStream" => {
                    self.uploads.remove(guid);
                }
                "Stream" => {
                    self.streams.remove(guid);
                }
                "Artifact" => {
                    self.archives.remove(guid);
                    self.movies.remove(guid);
                }
                "Tracing" => self.recordings.forget(guid, &object.parent),
                "APIRequestContext" => self.requests.dispose(guid),
                "Request" => self.traffic.remove(&object),
                _ => {}
            }
        }
        self.subscriptions.retain(|(id, _)| id != guid);
        let children: Vec<_> = self
            .objects
            .iter()
            .filter(|(_, o)| o.parent == guid)
            .map(|(id, _)| id.clone())
            .collect();
        for child in children {
            self.forget(&child)
        }
    }
    pub fn dispose(&mut self, guid: &str) {
        self.retire_cdp(guid);
        self.emit(guid, "__dispose__", json!({}));
        self.forget(guid);
    }
    pub fn find(&self, kind: &str, filter: impl Fn(&Object) -> bool) -> Option<String> {
        self.objects
            .iter()
            .find(|(_, o)| o.kind == kind && filter(o))
            .map(|(id, _)| id.clone())
    }
    pub fn context(&self, name: &str) -> Result<String> {
        self.find("BrowserContext", |o| o.scope.context == name)
            .context("context is closed")
    }
    pub fn page(&self, tab: &str) -> Result<String> {
        self.find("Page", |o| o.scope.tab == tab)
            .context("page is closed")
    }
    pub fn frame(&self, scope: &Scope) -> Result<String> {
        self.find("Frame", |o| {
            o.scope.tab == scope.tab && o.scope.frame == scope.frame
        })
        .context("frame is detached")
    }
    pub fn worker_subscription(&self, scope: &Scope, data: &Value, event: &str) -> Option<String> {
        let worker = data["workerId"].as_str()?;
        let id = self.find("Worker", |o| {
            o.scope.context == scope.context
                && o.scope.tab == scope.tab
                && o.scope.worker.as_deref() == Some(worker)
        })?;
        self.subscriptions
            .contains(&(id.clone(), event.into()))
            .then_some(id)
    }

    pub fn subscribed(&self, scope: &Scope, event: &str) -> bool {
        self.subscriptions.iter().any(|(id, e)| {
            e == event
                && self.objects.get(id).is_some_and(|o| {
                    o.kind != "Worker"
                        && o.scope.context == scope.context
                        && (o.scope.tab.is_empty() || o.scope.tab == scope.tab
                            // The peer also forwards service worker logs
                            // to listening pages inside the script scope.
                            || (event=="console" && scope.tab.is_empty() && scope.worker.is_some()))
                })
        })
    }

    fn initialize(&mut self) -> Result<Value> {
        ensure!(self.objects.is_empty(), "connection is already initialized");
        let root = Scope::default();
        let mut init = types(|kind, options| self.create("", kind, &root, options, Value::Null));
        if self.forward.is_some() {
            let guid = self.create("", "SocksSupport", &root, json!({}), Value::Null);
            init["socksSupport"] = reference(&guid);
            self.forward.as_mut().unwrap().guid = guid;
        }
        let browser = self.publish_browser("");
        init["preLaunchedBrowser"] = reference(&browser);
        let playwright = self.create("", "Playwright", &root, init, Value::Null);
        self.publish_existing(&browser, &json!({}))?;
        Ok(json!({"playwright":reference(&playwright)}))
    }

    fn publish_browser(&mut self, parent: &str) -> String {
        let family = self.browser.engine().family();
        let version = self
            .browser
            .product()
            .split_once('/')
            .map_or(self.browser.product(), |(_, v)| v);
        // Playwright's standard initializer does not promise isolated
        // reuse. Advertise the per-connection slot explicitly so guests
        // never reset a different connection's browser-wide checkout.
        self.create(
            parent,
            "Browser",
            &Scope::default(),
            json!({"name":family,"browserName":family,"version":version,
            "userAgent":self.browser.user_agent(),"contextReuseScope":"connection"}),
            Value::Null,
        )
    }

    // Initialization replies update the wire without generating page
    // events. Wake on a completed or detached initial target, then retire
    // the ID before publishing it, so the idle connection stays asleep.
    fn attachment_changed(deferred: &HashSet<String>, s: &crate::browser::events::State) -> bool {
        !deferred.is_empty()
            && s.targets
                .iter()
                .filter(|t| t.initializing != 0 && deferred.contains(&t.info.id))
                .count()
                != deferred.len()
    }

    fn publish_attached(&mut self) -> Result<()> {
        let ready = self.browser.wire.state(|s| {
            let mut ready = Vec::new();
            self.deferred.retain(|id| {
                let Some(t) = s.targets.iter().find(|t| t.info.id == *id) else {
                    return false;
                };
                if t.initializing != 0 {
                    return true;
                }
                ready.push(t.info.clone());
                false
            });
            ready
        });
        for tab in ready {
            if self.browser.context_name(&tab.id).is_some() {
                self.publish_page(&tab)?;
            }
        }
        Ok(())
    }

    fn publish_existing(&mut self, browser: &str, options: &Value) -> Result<()> {
        for name in self.browser.contexts.keys().cloned().collect::<Vec<_>>() {
            self.publish_context(
                browser,
                &name,
                if name.is_empty() {
                    options.clone()
                } else {
                    json!({})
                },
            );
        }
        for tab in self.browser.tabs() {
            if !self.deferred.contains(&tab.id) {
                self.publish_page(&tab)?;
            }
        }
        for name in self.browser.contexts.keys().cloned().collect::<Vec<_>>() {
            for worker in self.browser.service_workers(Some(&name))? {
                self.publish_service_worker(&worker.id, &worker.context, &worker.url);
            }
        }
        Ok(())
    }

    pub(super) fn publish_context(&mut self, parent: &str, name: &str, options: Value) -> String {
        if !self.private.contains(name) {
            self.browser.wire.state(|s| {
                s.sessions
                    .publish(self.run, name, &self.browser.contexts[name])
            });
        }
        let scope = Scope {
            context: name.into(),
            ..Default::default()
        };
        let trace = self.create(parent, "Tracing", &scope, json!({}), Value::Null);
        let debug = self.create(parent, "Debugger", &scope, json!({}), Value::Null);
        self.debug.publish(name, &debug);
        self.emit(&debug, "pausedStateChanged", json!({}));
        let api_trace = self.create(parent, "Tracing", &scope, json!({}), Value::Null);
        let api = self.create(
            parent,
            "APIRequestContext",
            &scope,
            json!({"tracing":reference(&api_trace)}),
            Value::Null,
        );
        self.adopt(&api, &api_trace);
        let init = json!({"debugger":reference(&debug),"requestContext":reference(&api),"tracing":reference(&trace),"options":options});
        let guid = self.create(parent, "BrowserContext", &scope, init, options);
        for child in [trace, debug, api] {
            self.adopt(&guid, &child)
        }
        if !self.device_child && self.browser.electron.is_none() {
            self.emit(parent, "context", json!({"context":reference(&guid)}));
        }
        guid
    }
    pub(super) fn publish_page(&mut self, tab: &Tab) -> Result<String> {
        if let Ok(guid) = self.page(&tab.id) {
            return Ok(guid);
        }
        let name = self
            .browser
            .contexts
            .iter()
            .find(|(_, id)| **id == tab.context)
            .context("tab outside allowed contexts")?
            .0
            .clone();
        let ctx = self.context(&name)?;
        let scope = Scope {
            context: name,
            tab: tab.id.clone(),
            ..Default::default()
        };
        let page = self.browser.page(Some(&tab.id))?;
        let frames = page.frames();
        let (loaded, ready, viewport) =
            page.attached(|t| (t.load.loaded, t.load.ready, t.settings.viewport.clone()))?;
        let mut states = vec!["commit"];
        if ready {
            states.push("domcontentloaded")
        }
        if loaded {
            states.push("load")
        }
        let main = self.create(
            &ctx,
            "Frame",
            &scope,
            json!({"url":tab.url,"name":"","loadStates":states}),
            json!({"url":tab.url,"states":states}),
        );
        let mut init = json!({"mainFrame":reference(&main),"isClosed":false});
        // Only this connection's private contexts can grant video handles.
        // A guest sharing a tab cannot delete its host's automatic movie.
        if self.private.contains(&scope.context)
            && let Some(movie) = self.browser.recorded_video(&scope.tab)
        {
            let parent = self.objects[&ctx].parent.clone();
            init["video"] = self.publish_movie(&parent, &scope, movie, false);
        }
        if viewport["width"].is_number() {
            init["viewportSize"] = json!({"width":viewport["width"],"height":viewport["height"]})
        }
        if let Some(opener) = tab.opener.as_ref().and_then(|id| self.page(id).ok()) {
            init["opener"] = reference(&opener)
        }
        let guid = self.create(&ctx, "Page", &scope, init, Value::Null);
        self.adopt(&guid, &main);
        self.emit(&ctx, "page", json!({"page":reference(&guid)}));
        if let Some(opener) = tab.opener.as_ref() {
            self.record_signal(&scope.context, opener, "popup", Some(&tab.id));
        }
        for frame in frames.iter().filter(|f| f.parent_id.is_some()) {
            self.publish_frame(
                &guid,
                &scope,
                &frame.id,
                frame.parent_id.as_deref(),
                &frame.url,
                &frame.name,
            )?;
        }
        Ok(guid)
    }

    pub(super) async fn new_context(
        &mut self,
        parent: &str,
        params: &Value,
        existing: Option<String>,
        restore_tab: bool,
    ) -> Result<Value> {
        ensure!(
            existing.is_some() || self.private.len() < 32,
            "too many contexts on this connection"
        );
        let proxy = params
            .get("proxy")
            .cloned()
            .map(serde_json::from_value)
            .transpose()?;
        // Never use an output directory or a state file chosen by a
        // remote peer. Artifacts are streamed back over the same channel.
        let mut options = params.clone();
        if let Some(entries) = options.get("selectorEngines") {
            super::selector::validate(
                entries.as_array().context("expected selector engines")?,
                None,
            )?;
        }
        let map = options.as_object_mut().unwrap();
        for field in ["proxy", "storageState", "timeout"] {
            map.remove(field);
        }
        if self.recordings.files.is_none()
            && let Some(video) = map.get_mut("recordVideo")
        {
            video
                .as_object_mut()
                .context("expected recording options")?
                .remove("dir");
        }
        if options.get("viewport").is_none() && options["noDefaultViewport"] != true {
            options["viewport"] = json!({"width":1280,"height":720});
        }
        let mut settings = options.clone();
        // The protocol publishes context options to observers. Only
        // private setup consumes the TLS identity, never the initializer.
        options
            .as_object_mut()
            .unwrap()
            .remove("clientCertificates");
        if let Some(state) = params.get("storageState") {
            ensure!(state.is_object(), "expected storage state data");
            settings["storageState"] = state.clone();
        }
        if let Some(headers) = params.get("extraHTTPHeaders") {
            settings["extraHTTPHeaders"] = operations::headers(headers)?;
        }
        let name = if let Some(previous) = existing {
            previous
        } else {
            let name = Uuid::new_v4().to_string();
            Box::pin(self.browser.new_context_with_proxy(&name, proxy)).await?;
            self.private.insert(name.clone());
            name
        };
        // Storage initialization can create a short-lived target before
        // publishing the context object. Its owner is already known.
        self.browser.wire.state(|s| {
            s.sessions
                .publish(self.run, &name, &self.browser.contexts[&name])
        });
        let configured = async {
            Box::pin(self.browser.configure_context(Some(&name), &settings, true)).await?;
            if let Some(member) = &self.member {
                member.publish(
                    &self.browser,
                    &name,
                    params.get("clientCertificates").is_none()
                        && params.get("recordVideo").is_none(),
                )?;
            }
            if restore_tab {
                let id = Box::pin(self.browser.new_page(Some(&name))).await?;
                Ok::<_, anyhow::Error>(Some(
                    self.browser
                        .tabs()
                        .into_iter()
                        .find(|t| t.id == id)
                        .context("replacement page closed")?,
                ))
            } else {
                Ok(None)
            }
        }
        .await;
        let tab = match configured {
            Ok(tab) => tab,
            Err(e) => {
                self.browser
                    .wire
                    .state(|s| s.sessions.revoke(self.run, &name));
                // Configuration can partially mutate a previously
                // parked partition. It is no longer a reuse candidate,
                // even when closing it fails and teardown must retry.
                if self.reusable_name() == Some(&name) {
                    self.reusable = None;
                }
                if Box::pin(self.browser.close_context(&name)).await.is_ok() {
                    self.private.remove(&name);
                    if let Some(member) = &self.member {
                        member.retire(&name);
                    }
                }
                return Err(e);
            }
        };
        let ctx = self.publish_context(parent, &name, options);
        if let Some(tab) = tab {
            self.publish_page(&tab)?;
        }
        Ok(json!({"context":reference(&ctx)}))
    }
    // Explicit close, revocation and reuse can all remove a context
    // before target detachments arrive. Notify the peer while both
    // the parent and its independently owned workers are still live.
    pub(super) fn close_targets(&mut self, name: &str) {
        let targets: Vec<_> = self
            .objects
            .iter()
            .filter(|(_, o)| {
                o.scope.context == name
                    && (o.kind == "Page" || (o.kind == "Worker" && o.scope.tab.is_empty()))
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in targets {
            self.emit(&id, "close", json!({}));
            self.dispose(&id)
        }
    }
    async fn request(
        &mut self,
        id: &Value,
        guid: &str,
        method: &str,
        params: &Value,
    ) -> Result<Command> {
        if guid.is_empty() && method == "initialize" {
            return Ok(Command::Reply(self.initialize()?));
        }
        let object = self.objects.get(guid).context(CLOSED_OBJECT)?.clone();
        let scope = &object.scope;
        if self.browser.electron.is_some()
            && method != "updateSubscription"
            && (object.kind == "ElectronApplication"
                || (object.kind == "JSHandle" && scope.tab.is_empty() && scope.worker.is_none()))
        {
            return self.electron_request(&object, method, params);
        }
        let result = match (object.kind, method) {
            ("Debugger", _) => self.debug_control(&object.scope.context, method, params)?,
            ("BrowserContext", "pause") => Value::Null,
            ("BrowserContext", "startRecording" | "stopRecording" | "showRecorder") => {
                Box::pin(self.record_command(&object, method, params)).await?
            }
            ("Browser", "startServer") => {
                // Only the trusted local driver owns this browser. A
                // guest can never use its endpoint to publish another.
                ensure!(
                    self.recordings.files.is_some(),
                    "only a local SDK owner can publish a browser"
                );
                let title = text(params, "title")?;
                let mut options = json!({});
                operations::copy(params, &mut options, "host port workspaceDir metadata");
                let excluded = self.reusable_name().map(str::to_owned);
                let endpoint = Box::pin(self.browser.listen(
                    title.to_owned(),
                    serde_json::from_value(options)?,
                    true,
                    excluded.as_deref(),
                ))
                .await?;
                json!({"endpoint":endpoint})
            }
            ("Browser", "stopServer") => {
                ensure!(
                    self.recordings.files.is_some(),
                    "only a local SDK owner can unpublish a browser"
                );
                Box::pin(self.browser.unbind()).await?;
                Value::Null
            }
            ("Browser", "close" | "killForTests") => {
                if method == "killForTests" {
                    // A process kill skips profile flushing. Persistent
                    // profiles must always follow the normal close path.
                    ensure!(
                        !self.persistent,
                        "a persistent browser requires graceful close"
                    );
                    self.process_owner
                        .take()
                        .context("only the launching local SDK can terminate a test browser")?
                        .send(())
                        .map_err(|_| anyhow::anyhow!("browser owner closed"))?;
                }
                self.emit(guid, "close", json!({}));
                self.closing = true;
                Value::Null
            }
            ("Browser", "newBrowserCDPSession") | ("BrowserContext", "newCDPSession") => {
                Box::pin(self.new_cdp(guid, &object, params)).await?
            }
            ("CDPSession", _) => return self.cdp_request(&object, method, params),
            ("Browser", "startTracing" | "stopTracing") => {
                return self.chromium_tracing(method, params);
            }
            ("Browser", "newContext") => {
                Box::pin(self.new_context(guid, params, None, false)).await?
            }
            ("Browser", "newContextForReuse") => Box::pin(self.checkout(guid, params)).await?,
            ("Browser", "disconnectFromReusedContext") => {
                Box::pin(self.disconnect_reusable(false)).await?;
                Value::Null
            }
            ("Frame", "expect") => return super::expect::prepare(self, &object, params),
            (
                "Page",
                "registerLocatorHandler"
                | "unregisterLocatorHandler"
                | "resolveLocatorHandlerNoReply",
            ) => self.locator_handler(scope, method, params)?,
            ("Page", "setDockTile") => {
                // The icon is application-wide despite being addressed
                // through a page. Only Chromium implements this command.
                if !self.browser.engine().inspector() {
                    ensure!(
                        self.process_owner.is_some(),
                        "only the launching local SDK can change the browser icon"
                    );
                    let image = text(params, "image")?;
                    ensure!(image.len() <= 4 << 20, "dock icon exceeds 4 MiB");
                    self.browser
                        .page(Some(&scope.tab))?
                        .call("Browser.setDockTile", json!({"image":image}))
                        .await?;
                }
                Value::Null
            }
            ("Page", "expectScreenshot") => {
                return super::expect::screenshot(self, &object, params);
            }
            ("Page", "screencastStart" | "screencastStop") => {
                return self.cast(&object, method == "screencastStart", params);
            }
            ("Page", "screencastFrameAck") => {
                self.acknowledge(guid, params)?;
                Value::Null
            }
            ("Playwright", "newRequest") => Box::pin(self.new_request(guid, params)).await?,
            ("APIRequestContext", _) => return self.api_command(guid, &object, method, params),
            ("Artifact", _) => return self.artifact_command(guid, &object, method, params),
            ("Tracing", _) => return self.recording(guid, &object, method, params),
            ("Stream", _) => return self.stream_command(guid, method, params),
            ("BrowserContext", "createTempFiles") => self.temp_files(guid, scope, params)?,
            ("WritableStream", _) => return self.writable(guid, method, params),
            ("Request" | "Response", _) => return self.network_command(&object, method),
            ("BindingCall", _) => return self.answer_binding(&object, method, params),
            ("Route", _) => return self.answer_route(&object, method, params),
            ("BrowserContext" | "Page", "setWebSocketInterceptionPatterns") => {
                Box::pin(self.socket_interception(guid, &object, params)).await?
            }
            ("WebSocketRoute", _) => {
                Box::pin(self.socket_command(guid, &object, method, params)).await?
            }
            ("BrowserContext" | "Page", "setNetworkInterceptionPatterns") => {
                Box::pin(self.interception(&object, params)).await?
            }
            ("BrowserContext", "newPage") => {
                ensure!(
                    self.browser.tabs().len() < 128,
                    "too many pages on this connection"
                );
                let name = (!scope.context.is_empty()).then_some(scope.context.as_str());
                let background = crate::browser::actions::background(&params)?;
                let id = Box::pin(self.browser.create_page(name, background)).await?;
                let tab = self
                    .browser
                    .tabs()
                    .into_iter()
                    .find(|t| t.id == id)
                    .context("new tab closed")?;
                let page = self.publish_page(&tab)?;
                json!({"page":reference(&page)})
            }
            ("BrowserContext", "close")
                if self.device_child || (self.persistent && scope.context.is_empty()) =>
            {
                self.close_targets("");
                self.emit(guid, "close", json!({}));
                self.dispose(guid);
                self.closing = true;
                Value::Null
            }
            ("BrowserContext", "close") => {
                ensure!(
                    self.private.contains(&scope.context)
                        || self
                            .member
                            .as_ref()
                            .is_some_and(|m| m.can_close(&scope.context)),
                    "only the owner can close a published context"
                );
                Box::pin(self.browser.close_context(&scope.context)).await?;
                if self.reusable_name() == Some(scope.context.as_str()) {
                    self.reusable = None;
                }
                self.private.remove(&scope.context);
                if let Some(member) = &self.member {
                    member.retire(&scope.context);
                }
                self.close_targets(&scope.context);
                self.emit(guid, "close", json!({}));
                self.dispose(guid);
                Value::Null
            }
            ("Page", "close") => {
                Box::pin(self.browser.close_page(&scope.tab)).await?;
                self.emit(guid, "close", json!({}));
                self.dispose(guid);
                Value::Null
            }
            (
                "BrowserContext" | "Page" | "Worker" | "ElectronApplication",
                "updateSubscription",
            ) => {
                let event = text(params, "event")?;
                ensure!(
                    event.len() <= 64 && self.subscriptions.len() < 8192,
                    "invalid subscription"
                );
                if object.kind == "Page"
                    && event == "webmcpToolsUpdated"
                    && params["enabled"] == true
                    && !self.browser.engine().inspector()
                {
                    let page = self.browser.page(Some(&scope.tab))?;
                    Box::pin(page.enable_webmcp()).await?;
                }
                let key = (guid.to_owned(), event.into());
                if params["enabled"] == true {
                    self.subscriptions.insert(key);
                } else {
                    self.subscriptions.remove(&key);
                }
                Value::Null
            }
            ("BrowserContext", "setTestIdAttributeName") => {
                self.objects.get_mut(guid).unwrap().data["testIdAttributeName"] =
                    params["testIdAttributeName"].clone();
                Value::Null
            }
            ("BrowserContext", "registerSelectorEngine") => {
                let list = self
                    .objects
                    .get_mut(guid)
                    .unwrap()
                    .data
                    .as_object_mut()
                    .unwrap()
                    .entry("selectorEngines")
                    .or_insert_with(|| json!([]))
                    .as_array_mut()
                    .context("selector engines")?;
                super::selector::validate(list, Some(&params["selectorEngine"]))?;
                list.push(params["selectorEngine"].clone());
                Value::Null
            }
            ("ElementHandle", "ownerFrame") => json!({"frame":reference(&self.frame(scope)?)}),
            _ => {
                let work =
                    operations::prepare(self, &object, method, params, self.debug.input(id))?;
                return Ok(Command::operation(work));
            }
        };
        Ok(Command::Reply(result))
    }

    pub(super) fn handle(&mut self, scope: &Scope, row: &Value) -> Result<Value> {
        let id = text(row, "id")?;
        // Entering an iframe in a selector changes the execution world.
        // Conversely frameElement returns an element in the parent.
        // Only the native lookup knows the final frame of the handle.
        let mut resolved = scope.clone();
        if scope.worker.is_none()
            && let Some(frame) = row.get("frameId")
        {
            resolved.frame = frame.as_str().map(String::from);
        }
        let scope = &resolved;
        let (kind, preview) = if row["element"] == true {
            ("ElementHandle", "JSHandle@node".to_owned())
        } else if !row["preview"].is_null() {
            ("JSHandle", format!("JSHandle:{}", row["preview"]))
        } else {
            (
                "JSHandle",
                format!("JSHandle@{}", row["type"].as_str().unwrap_or("object")),
            )
        };
        let parent =
            if scope.tab.is_empty() && scope.worker.is_none() && self.browser.electron.is_some() {
                self.find("ElectronApplication", |_| true)
                    .context("application closed")?
            } else if let Some(worker) = &scope.worker {
                self.find("Worker", |o| o.scope.worker.as_ref() == Some(worker))
                    .context("worker closed")?
            } else {
                self.frame(scope)?
            };
        Ok(reference(&self.create(
            &parent,
            kind,
            scope,
            json!({"preview":preview}),
            json!({"id":id}),
        )))
    }
    fn complete(&mut self, guid: &str, method: &str, outcome: Outcome) -> Result<Value> {
        // The native close event can dispose a dialog or its entire
        // page before the command that triggered it is acknowledged.
        if method == "detach" {
            self.close_cdp(guid);
            return Ok(Value::Null);
        }
        if matches!(method, "accept" | "dismiss" | "runBeforeUnload") {
            return Ok(Value::Null);
        }
        let object = self.objects.get(guid).context(CLOSED_OBJECT)?.clone();
        let scope = &object.scope;
        if object.kind == "Tracing" {
            // A completed API capture should not keep serializing
            // subsequent requests through an idle journal. A pending
            // request already holding the Arc still owns that journal.
            self.recordings.retire_api(&object.parent);
        }
        let mut result = match outcome {
            Outcome::Stream(file) => {
                let value = self.publish_stream(guid, scope, file)?;
                // The official screencast API owns a single save and
                // drops its artifact after this stream. A context video
                // or a general-purpose reader can be reopened later.
                if method == "saveAsStream" && object.data["explicit"] == true {
                    let stream = text(&value["stream"], "guid")?;
                    self.objects.get_mut(stream).unwrap().data = json!({"singleSave":true});
                }
                return Ok(value);
            }
            Outcome::Archive(data) => return self.publish_archive(guid, scope, data),
            Outcome::Movie(movie) => {
                let parent = self.objects[&object.parent].parent.clone();
                return Ok(json!({"artifact":self.publish_movie(&parent,scope,movie,true)}));
            }
            Outcome::Value(result) => result,
            Outcome::Fetched(response) => return self.requests.publish(guid, *response),
        };
        if object.kind == "Tracing" {
            return Ok(result);
        }
        if object.kind == "Stream"
            && method == "read"
            && result["binary"] == ""
            && object.data["singleSave"] == true
        {
            self.objects.get_mut(guid).unwrap().data["complete"] = json!(true);
        }
        if object.kind == "Artifact" {
            if method == "delete" || (method == "saveAs" && object.data["explicit"] == true) {
                self.dispose(guid);
            }
            return Ok(result);
        }
        Ok(match method {
            "send" if object.kind == "CDPSession" => json!({"result":result}),
            "startTracing" if object.kind == "Browser" => Value::Null,
            "webmcpTools" => json!({"tools":result["tools"]}),
            "webmcpCallTool" => json!({"result":serialized::argument(&result["output"])}),
            "expect" if object.kind == "Frame" => Value::Null,
            "screencastShowOverlay" => json!({"id":result}),
            "write" | "close" if object.kind == "WritableStream" => Value::Null,
            "read" if object.kind == "Stream" => result,
            "goto" | "reload" | "goBack" | "goForward" | "response" => {
                self.navigation_response(scope, &result)?
            }
            "requests" => self.page_requests(scope, &result)?,
            "startJSCoverage" | "startCSSCoverage" => Value::Null,
            "stopJSCoverage" | "stopCSSCoverage" => json!({"entries":result}),
            "rawRequestHeaders" | "rawResponseHeaders" | "securityDetails" | "serverAddr"
            | "httpVersion" | "sizes" | "body" => result,
            "evaluateExpression" | "evalOnSelector" | "evalOnSelectorAll" | "jsonValue" => {
                json!({"value":serialized::encode(&result)?})
            }
            // Optional fields still have a response object when the
            // element, attribute or storage key is absent. Actions
            // returning void omit the result field altogether.
            "waitForFunction" | "waitForSelector" | "querySelector" | "getAttribute"
            | "textContent" | "boundingBox" | "webStorageGetItem"
                if result.is_null() =>
            {
                json!({})
            }
            "evaluateExpressionHandle" | "getProperty" | "waitForFunction" | "browserWindow" => {
                json!({"handle":self.handle(scope,&result)?})
            }
            "frameElement" | "addScriptTag" | "addStyleTag" | "querySelector"
            | "waitForSelector"
                if !result.is_null() =>
            {
                json!({"element":self.handle(scope,&result)?})
            }
            "querySelectorAll" => {
                let mut elements = vec![];
                for row in result.as_array().context("expected elements")? {
                    elements.push(self.handle(scope, row)?)
                }
                json!({"elements":elements})
            }
            "getPropertyList" => {
                let mut props = vec![];
                for row in result.as_array().context("expected properties")? {
                    props.push(json!({"name":row[0],"value":self.handle(scope,&row[1])?}))
                }
                json!({"properties":props})
            }
            "dispose"
            | "resolve"
            | "reject"
            | "abort"
            | "continue"
            | "fulfill"
            | "redirectNavigationRequest" => {
                self.dispose(guid);
                Value::Null
            }
            "contentFrame" => {
                let frame = Scope {
                    frame: result.as_str().map(String::from),
                    ..scope.clone()
                };
                if frame.frame.is_some() {
                    json!({"frame":reference(&self.frame(&frame)?)})
                } else {
                    json!({})
                }
            }
            "addInitScript" | "exposeBinding" => {
                let id = self.create(guid, "Disposable", scope, json!({}), result);
                json!({"disposable":reference(&id)})
            }
            "screenshot" => json!({"binary":result["base64"].take()}),
            "expectScreenshot" => result,
            "pickLocator" => {
                json!({"selector":crate::browser::client::portable_selector(&result)?})
            }
            "resolveSelector" => {
                json!({"resolvedSelector":crate::browser::client::portable_selector(&result)?})
            }
            "pdf" => json!({"pdf":result["base64"].take()}),
            "credentialsCreate" => json!({"credential":result}),
            "credentialsGet" => json!({"credentials":result}),
            "consoleMessages" => {
                json!({"messages":result.as_array().context("expected messages")?.iter().map(|d|self.console_message(guid,scope,d)).collect::<Vec<_>>()})
            }
            "pageErrors" => {
                json!({"errors":result.as_array().context("expected errors")?.iter().map(|d|super::events::error(guid,d)["error"].take()).collect::<Vec<_>>()})
            }
            "webStorageItems" => json!({"items":result}),
            "webStorageGetItem" if !result.is_null() => json!({"value":result}),
            "ariaSnapshot" | "ariaSnapshotJSON" => json!({"snapshot":result}),
            "storageState" | "cookies" => return cookie_result(method, result),
            "selectOption" => json!({"values":result}),
            "title" | "content" | "isChecked" | "isDisabled" | "isEnabled" | "isHidden"
            | "isVisible" | "isEditable" | "queryCount" | "getAttribute" | "textContent"
            | "innerHTML" | "innerText" | "inputValue" | "boundingBox"
                if !result.is_null() =>
            {
                json!({"value":result})
            }
            "screencastStart" => json!({}),
            _ if matches!(
                object.kind,
                "Frame" | "ElementHandle" | "Page" | "BrowserContext" | "APIRequestContext"
            ) =>
            {
                Value::Null
            }
            _ => json!({}),
        })
    }
}

pub(super) enum Outcome {
    Value(Value),
    Movie(crate::browser::RecordedVideo),
    Archive(Vec<u8>),
    Stream(std::fs::File),
    Fetched(Box<ApiResponse>),
}

pub(super) enum Command {
    Reply(Value),
    Work(BoxFuture<'static, Result<Outcome>>),
    Expect(Box<super::expect::Check>),
}

impl Command {
    pub(super) fn operation(work: BoxFuture<'static, Result<Value>>) -> Self {
        Self::Work(Box::pin(async move { work.await.map(Outcome::Value) }))
    }
}

// Chromium leaves an unspecified SameSite out and represents partition
// keys as objects. Both cookie responses use the channel's stricter
// shape, including state exported without a live page.
// The local jar stores only the fields supplied by the caller. The SDK
// requires all NetworkCookie fields, including the session expiry sentinel.
pub(super) fn cookie_result(method: &str, mut result: Value) -> Result<Value> {
    let cookies = if method == "storageState" {
        &mut result["cookies"]
    } else {
        &mut result
    };
    for cookie in cookies.as_array_mut().context("expected cookie array")? {
        if cookie["expires"].is_null() {
            cookie["expires"] = json!(-1)
        }
        if cookie["httpOnly"].is_null() {
            cookie["httpOnly"] = json!(false)
        }
        if cookie["secure"].is_null() {
            cookie["secure"] = json!(false)
        }
        if cookie["sameSite"].is_null() {
            cookie["sameSite"] = json!("Lax")
        }
        if cookie["partitionKey"].is_object() {
            let mut partition = cookie["partitionKey"].take();
            cookie["partitionKey"] = partition["topLevelSite"].take();
            if let Some(cross) = partition.get("hasCrossSiteAncestor") {
                cookie["_crHasCrossSiteAncestor"] = cross.clone()
            }
        }
    }
    Ok(if method == "storageState" {
        result
    } else {
        json!({"cookies":result})
    })
}
