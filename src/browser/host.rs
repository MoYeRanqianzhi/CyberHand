//! A Harness creates a new async runtime for each request. Keep browser
//! transports on their own event loop so a continued conversation can
//! reuse its tabs, without sharing them with a different editor instance.
use super::{Access, Controller, Pool};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch},
    task::{JoinSet, LocalSet},
    time::sleep_until,
};
use uuid::Uuid;

enum Job {
    Review {
        owner: Controller,
        session: String,
        id: String,
        cancel: watch::Receiver<bool>,
    },
    Stop {
        owner: Controller,
        session: String,
        id: String,
    },
    Call {
        owner: Controller,
        home: PathBuf,
        request: Value,
        upload: Option<tempfile::TempDir>,
        reply: oneshot::Sender<Result<Value>>,
        permit: OwnedSemaphorePermit,
    },
    Release {
        owner: Controller,
        run: Option<Uuid>,
        close: bool,
        done: Option<oneshot::Sender<()>>,
    },
}

struct Service {
    id: Uuid,
    sender: Mutex<Option<mpsc::UnboundedSender<Job>>>,
    slots: Arc<Semaphore>,
    directory: Directory,
}

/// Public scheduling information only. URLs, titles, profile locations
/// and debugger addresses never enter the task palette or remote status.
#[derive(Clone, serde::Serialize)]
pub struct BrowserTask {
    pub id: String,
    pub controller: String,
    pub session: String,
    pub product: String,
    pub attached: bool,
    pub preset: Option<String>,
    pub persistent: bool,
    pub debug: Value,
    pub review: &'static str,
}

struct Live {
    review: Option<watch::Sender<bool>>,
    info: BrowserTask,
    debugger: super::debug::Debugger,
    owner: Controller,
    stop: watch::Sender<bool>,
}

#[derive(Default, Clone)]
pub(super) struct Directory(Arc<Mutex<BTreeMap<String, Live>>>);
pub(super) struct Registration {
    directory: Directory,
    id: String,
    pub stopped: watch::Receiver<bool>,
}

impl Directory {
    /// Snapshot exact live instances before taking any asynchronous slot
    /// locks. The same signal that interrupts a Harness operation also
    /// interrupts a direct command waiting on an unresponsive renderer.
    pub(super) fn owned_sessions(
        &self,
        owner: &Controller,
        session: Option<&str>,
        stop: bool,
    ) -> Vec<(String, String)> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, live)| {
                if live.owner.key != owner.key
                    || live.info.attached
                    || session.is_some_and(|name| name != live.info.session)
                    || live.debugger.status()["manual"] == true
                {
                    return None;
                }
                if stop {
                    live.stop.send_replace(true);
                }
                Some((live.info.session.clone(), id.clone()))
            })
            .collect()
    }

    pub(super) fn release_stop(&self, id: &str) {
        if let Some(entry) = self.0.lock().unwrap().get(id) {
            entry.stop.send_replace(false);
        }
    }

    pub fn register(
        &self,
        owner: &Controller,
        session: &str,
        browser: &super::session::Session,
        attached: bool,
        profile: &super::profile::Profile,
        debugger: super::debug::Debugger,
    ) -> Registration {
        let info = BrowserTask {
            id: browser.id().to_owned(),
            controller: owner.label.clone(),
            session: session.into(),
            product: browser.product().into(),
            attached,
            preset: profile.name.clone(),
            persistent: profile.launch.profile.is_some(),
            debug: Value::Null,
            review: "closed",
        };
        let id = info.id.clone();
        let (stop, stopped) = watch::channel(false);
        self.0.lock().unwrap().insert(
            id.clone(),
            Live {
                review: None,
                info,
                debugger,
                owner: owner.clone(),
                stop,
            },
        );
        Registration {
            directory: self.clone(),
            id,
            stopped,
        }
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.directory.0.lock().unwrap().remove(&self.id);
    }
}

/// One local, lazily started browser controller per interactive application.
/// Clones share this controller. Creating another value, even for the same
/// home and journal, always creates an independent namespace.
#[derive(Clone)]
pub struct Browsers(Arc<Service>);

impl Default for Browsers {
    fn default() -> Self {
        Self(Arc::new(Service {
            id: Uuid::new_v4(),
            sender: Mutex::default(),
            slots: Arc::new(Semaphore::new(64)),
            directory: Directory::default(),
        }))
    }
}

impl Browsers {
    /// A short public label suitable for displaying beside the application.
    /// It is neither an address nor an authorization token.
    pub fn label(&self) -> String {
        format!("Harness {}", &self.0.id.simple().to_string()[..8])
    }
    pub fn tasks(&self) -> Vec<BrowserTask> {
        self.0
            .directory
            .0
            .lock()
            .unwrap()
            .values()
            .map(|live| {
                let mut task = live.info.clone();
                task.debug = live.debugger.status();
                task
            })
            .collect()
    }

    /// The editor cannot await the script it is trying to release. Both
    /// the live browser and the exact pause must still match its selection.
    pub fn resume(&self, id: &str, pause: &str, step: bool) -> bool {
        let directory = self.0.directory.0.lock().unwrap();
        directory.get(id).is_some_and(|live| {
            !*live.stop.borrow()
                && live
                    .debugger
                    .control("resume", &json!({"pauseId":pause,"step":step}))
                    .is_ok()
        })
    }

    /// Open at most one private, headed viewer for this exact browser.
    /// Tasks publish the window state, never the private control link.
    pub fn review(&self, id: &str, open: bool) -> bool {
        let job = {
            let mut directory = self.0.directory.0.lock().unwrap();
            let Some(live) = directory.get_mut(id) else {
                return false;
            };
            if *live.stop.borrow() {
                return false;
            }
            if let Some(close) = &live.review {
                if !open {
                    live.info.review = "closing";
                    close.send_replace(true);
                }
                return !open || !*close.borrow();
            }
            if !open {
                return false;
            }
            let (close, cancel) = watch::channel(false);
            live.review = Some(close);
            live.info.review = "opening";
            Job::Review {
                owner: live.owner.clone(),
                session: live.info.session.clone(),
                id: id.to_owned(),
                cancel,
            }
        };
        if self.submit(job).is_ok() {
            return true;
        }
        self.0.directory.review_finished(id, true);
        false
    }

    /// Request cancellation without waiting on a slow web page. Both the
    /// stop signal and the eventual close are pinned to this instance ID.
    pub fn stop(&self, id: &str) -> bool {
        let job = {
            let live = self.0.directory.0.lock().unwrap();
            let Some(entry) = live.get(id) else {
                return false;
            };
            if entry.stop.send_replace(true) {
                return true;
            }
            Job::Stop {
                owner: entry.owner.clone(),
                session: entry.info.session.clone(),
                id: id.to_owned(),
            }
        };
        self.submit(job).is_ok()
    }

    pub(crate) fn client(&self, home: &Path, id: &str, child: bool) -> Client {
        let kind = if child { "agent" } else { "chat" };
        let owner = Controller::new(
            &format!("{} {kind}", self.label()),
            &format!("{}\0{}\0{id}", self.0.id, home.display()),
        );
        Client(Arc::new(Lease {
            service: self.clone(),
            owner,
            home: home.to_owned(),
            ephemeral: child,
        }))
    }

    // Control messages do not consume the work budget. Even if every
    // renderer is busy, a stop must be able to retire its own targets.
    fn submit(&self, job: Job) -> Result<()> {
        let mut sender = self.0.sender.lock().unwrap();
        if sender.as_ref().is_none_or(|s| s.is_closed()) {
            if matches!(job, Job::Release { .. }) {
                return Ok(());
            }
            let (tx, rx) = mpsc::unbounded_channel();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let service = Arc::downgrade(&self.0);
            std::thread::Builder::new()
                .name("cyberhand-browser".into())
                .stack_size(8 << 20)
                .spawn(move || {
                    runtime.block_on(LocalSet::new().run_until(serve(service, rx)));
                })?;
            *sender = Some(tx);
        }
        sender
            .as_ref()
            .unwrap()
            .send(job)
            .map_err(|_| anyhow::anyhow!("browser controller stopped"))
    }
}

struct Lease {
    service: Browsers,
    owner: Controller,
    home: PathBuf,
    ephemeral: bool,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self.service.submit(Job::Release {
            owner: self.owner.clone(),
            run: None,
            close: self.ephemeral,
            done: None,
        });
    }
}

#[derive(Clone)]
pub(crate) struct Client(Arc<Lease>);
impl Client {
    pub fn workflow(&self, id: &Uuid) -> Self {
        let owner = Controller::new(
            &format!("{} workflow", self.0.owner.label),
            &format!("{}\0{id}", self.0.owner.key),
        );
        Self(Arc::new(Lease {
            service: self.0.service.clone(),
            owner,
            home: self.0.home.clone(),
            ephemeral: true,
        }))
    }
    pub async fn release(&self, close: bool) {
        self.finish(None, close).await;
    }
    pub async fn release_script(&self, run: Uuid) {
        self.finish(Some(run), false).await;
    }
    async fn finish(&self, run: Option<Uuid>, close: bool) {
        let (done, wait) = oneshot::channel();
        let _ = self.0.service.submit(Job::Release {
            owner: self.0.owner.clone(),
            run,
            close,
            done: Some(done),
        });
        let _ = wait.await;
    }
    pub async fn call(&self, request: Value, upload: Option<tempfile::TempDir>) -> Result<Value> {
        let permit = self
            .0
            .service
            .0
            .slots
            .clone()
            .try_acquire_owned()
            .context("browser controller busy")?;
        let (reply, rx) = oneshot::channel();
        self.0.service.submit(Job::Call {
            owner: self.0.owner.clone(),
            home: self.0.home.clone(),
            request,
            upload,
            reply,
            permit,
        })?;
        rx.await.context("browser operation interrupted")?
    }
}

impl Directory {
    fn review_finished(&self, id: &str, failed: bool) {
        if let Some(live) = self.0.lock().unwrap().get_mut(id) {
            live.review = None;
            live.info.review = if failed { "failed" } else { "closed" };
        }
    }

    async fn show(
        &self,
        pool: &Pool,
        panels: &super::review::Panels,
        owner: &Controller,
        session: &str,
        id: &str,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<()> {
        let options = json!({"session":session,"browserId":id});
        let (mut panel, _) = tokio::select! {
            biased;
            _=cancel.changed()=>return Ok(()),
            result=Box::pin(panels.start(pool,owner,&options))=>result?,
        };
        let (opened, loaded) = oneshot::channel();
        let close = panel.monitor(opened);
        let monitor = async {
            let loaded = tokio::select! {
                _=cancel.changed()=>return,
                result=loaded=>result.is_ok(),
            };
            if loaded
                && let Some(live) = self.0.lock().unwrap().get_mut(id)
                && live.info.review == "opening"
            {
                live.info.review = "open";
            }
            let _ = cancel.changed().await;
        };
        // Removing the target also drops its sender. New browsers with
        // the old name cannot retain or reuse this viewer's authority.
        let running = panel.run();
        tokio::pin!(running);
        tokio::select! {
            result=&mut running=>result.map(|_|()),
            _=monitor=>{
                close.send_replace(true);
                running.await.map(|_|())
            }
        }
    }
}

async fn serve(service: std::sync::Weak<Service>, mut rx: mpsc::UnboundedReceiver<Job>) {
    let pool = Pool(
        Default::default(),
        service
            .upgrade()
            .map(|s| s.directory.clone())
            .unwrap_or_default(),
        Default::default(),
        None,
        Default::default(),
        Default::default(),
    );
    let mut jobs = JoinSet::new();
    let panels = super::review::Panels::default();
    loop {
        let idle = pool.empty() && jobs.is_empty();
        let deadline = if idle {
            Some(tokio::time::Instant::now() + Duration::from_secs(4))
        } else {
            pool.deadline()
        };
        tokio::select! {
            value=rx.recv()=>{
                let Some(value)=value else{break};
                let pool=pool.clone();
                let panels=panels.clone();
                jobs.spawn_local(async move{
                    match value{
                        Job::Review{owner,session,id,cancel}=>{
                            let directory=&pool.1;
                            let result=Box::pin(directory.show(&pool,&panels,&owner,&session,&id,cancel)).await;
                            directory.review_finished(&id,result.is_err());
                        }
                        Job::Stop{owner,session,id}=>{
                            // Only the operator can issue this pinned stop,
                            // including while the dashboard owns the tab.
                            let _=pool.call(Path::new(""),&owner,Access::Direct,json!({"action":"close","session":session,"browserId":id})).await;
                        }
                        Job::Call{owner,home,request,upload,mut reply,permit}=>{
                            let _slot=permit;
                            let session=super::session_name(&request).map(String::from).ok();
                            // A dropped reply cancels just this script,
                            // even when its last command was read-only.
                            let run=request["_site"]["run"].as_str().or_else(||request["_script"].as_str()).and_then(|key|Uuid::parse_str(key).ok());
                            let result=tokio::select!{
                                biased;
                                _=reply.closed()=>None,
                                result=pool.transfer(&home,&owner,Access::HostTool,request,upload)=>Some(result)
                            };
                            if let Some(result)=result && reply.send(result).is_ok(){return}
                            if let Some(name)=session{pool.release_run(&owner,&name,run).await;}
                        }
                        Job::Release{owner,run,close,done}=>{
                            pool.release_sessions(&owner,run).await;
                            if close{let _=pool.close(&owner).await;}
                            if let Some(done)=done{let _=done.send(());}
                        }
                    }
                });
            }
            _=jobs.join_next(), if !jobs.is_empty()=>pool.reap().await,
            _=async{if let Some(deadline)=deadline{sleep_until(deadline).await}else{std::future::pending::<()>().await}}=>{
                if idle{
                    // Compare the queue and retire its sender under the
                    // same lock as submit. A command is never retried.
                    let Some(s)=service.upgrade() else{break};
                    let mut tx=s.sender.lock().unwrap();
                    if rx.is_empty(){*tx=None;break}
                }else{pool.reap().await;}
            }
        }
    }
    jobs.shutdown().await;
    pool.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    #[ignore = "requires CH_TEST_BROWSER"]
    async fn remote_sessions_stay_scoped_to_the_harness_and_instance() -> Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let local = json!({"executable":std::env::var("CH_TEST_BROWSER")?});
        let settings = home.join("browser.jsonc");
        std::fs::write(&settings, json!({"presets":{"test":local}}).to_string())?;
        let a = Browsers::default();
        let b = Browsers::default();
        let first = a.client(home, "task", false);
        let second = b.client(home, "task", false);
        let run = Uuid::new_v4().to_string();
        let start =
            json!({"action":"launch-server","session":"host","preset":"test","_site":{"run":run}});
        let receipt = first.call(start, None).await?;
        let address = &receipt["result"]["endpoint"];
        let connect = json!({"action":"connect","wsEndpoint":address,"_site":{"run":run}});
        assert!(second.call(connect.clone(), None).await.is_err());
        let mut other_run = connect.clone();
        other_run["_site"]["run"] = json!(Uuid::new_v4().to_string());
        assert!(first.call(other_run, None).await.is_err());
        // Both applications intentionally use the same session and context
        // names. The second has an independent grant from the host.
        std::fs::write(
            &settings,
            json!({"presets":{"peer":{"wsEndpoint":address}}}).to_string(),
        )?;
        let (left, right) = tokio::try_join!(
            first.call(connect, None),
            second.call(json!({"action":"connect","preset":"peer"}), None)
        )?;
        let one = left["browserId"].as_str().unwrap();
        let two = right["browserId"].as_str().unwrap();
        assert_ne!(one, two);
        assert_ne!(left["controller"], right["controller"]);
        assert_eq!(a.tasks().len(), 2);
        assert_eq!(b.tasks()[0].id, two);
        assert!(
            !json!(a.tasks())
                .to_string()
                .contains(address.as_str().unwrap())
        );
        assert!(!a.stop(two) && !b.stop(one));
        for client in [&first, &second] {
            client
                .call(json!({"action":"context-new","name":"shared-name"}), None)
                .await?;
            client.call(json!({"action":"tab-new","context":"shared-name","url":"data:text/html,<title>independent</title>"}),None).await?;
        }
        let stopped = async {
            let call = first.call(
                json!({"action":"click","target":"#absent","timeout":30000}),
                None,
            );
            let stop = async {
                tokio::time::sleep(Duration::from_millis(100)).await;
                assert!(a.stop(one));
            };
            let (result, ()) = tokio::join!(call, stop);
            assert!(result.unwrap_err().to_string().contains("stopped"));
            while a.tasks().iter().any(|task| task.id == one) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(4), stopped).await?;
        assert_eq!(
            second
                .call(json!({"action":"title","browserId":two}), None)
                .await?["result"],
            "independent"
        );
        second.release(true).await;
        first.release(true).await;
        assert!(a.tasks().is_empty() && b.tasks().is_empty());
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires CH_TEST_BROWSER"]
    async fn editor_identity_outlives_a_request_but_never_binds_another_editor() -> Result<()> {
        let root = tempfile::tempdir()?;
        let seed = json!({"cookies":[{"name":"seed","domain":"fixture.invalid","path":"/","value":"initial"}],"origins":[]});
        std::fs::write(root.path().join("seed.json"), seed.to_string())?;
        let settings = json!({"presets":{"small":{"executable":std::env::var("CH_TEST_BROWSER")?,
            "isolated":true,"contextOptions":{"storageState":"seed.json","viewport":{"width":684,"height":480},
            "recordVideo":{"dir":"videos","size":{"width":192,"height":128}}}}}});
        std::fs::write(root.path().join("browser.jsonc"), settings.to_string())?;
        let a = Browsers::default();
        let b = Browsers::default();
        let first = a.client(root.path(), "chat", false);
        let second = b.client(root.path(), "chat", false);
        let start =
            json!({"action":"open","preset":"small","url":"data:text/html,<title>Private</title>"});
        let (one, two) = tokio::try_join!(
            first.call(start.clone(), None),
            second.call(start.clone(), None)
        )?;
        assert_ne!(one["browserId"], two["browserId"]);
        assert_ne!(one["controller"], two["controller"]);
        let path = |row: &Value| json!({"action":"page-video-path","tab":row["tab"]});
        let left = first.call(path(&one), None).await?;
        let right = second.call(path(&two), None).await?;
        assert_ne!(left["result"], right["result"]);
        assert!(second.call(path(&one), None).await.is_err());
        assert!(one["controller"].as_str().unwrap().starts_with(&a.label()));
        assert_eq!(a.tasks()[0].preset.as_deref(), Some("small"));
        assert!(!a.tasks()[0].persistent);
        assert_eq!(a.tasks()[0].review, "closed");
        assert!(!b.review(one["browserId"].as_str().unwrap(), true));
        assert!(!a.review(two["browserId"].as_str().unwrap(), false));
        let shared = json!({"action":"bind","title":"Shared"});
        assert!(first.call(shared, None).await.is_err());
        let bound = first
            .call(json!({"action":"bind","isolated":true}), None)
            .await?;
        let endpoint = bound["result"]["endpoint"].as_str().unwrap();
        assert!(
            !first
                .call(json!({"action":"list"}), None)
                .await?
                .to_string()
                .contains(endpoint)
        );
        assert_eq!(
            second.call(json!({"action":"server-status"}), None).await?["result"]["bound"],
            false
        );
        first.call(json!({"action":"unbind"}), None).await?;
        for client in [&first, &second] {
            assert_eq!(
                client.call(json!({"action":"cookie-list"}), None).await?["result"][0]["value"],
                "initial"
            );
        }
        first.call(json!({"action":"cookie-clear"}), None).await?;
        assert_eq!(
            first.call(json!({"action":"cookie-list"}), None).await?["result"],
            json!([])
        );
        assert_eq!(
            second.call(json!({"action":"cookie-list"}), None).await?["result"][0]["value"],
            "initial"
        );
        assert!(
            second
                .call(json!({"action":"close","browserId":one["browserId"]}), None)
                .await
                .is_err()
        );
        let other = a.client(root.path(), "other", false);
        assert_eq!(
            other
                .call(json!({"action":"list","all":true}), None)
                .await?["sessions"],
            json!([])
        );
        first
            .call(json!({"action":"eval","code":"document.title='A'"}), None)
            .await?;
        drop(first);
        let resumed = a.client(root.path(), "chat", false);
        assert_eq!(
            resumed.call(json!({"action":"title"}), None).await?["result"],
            "A"
        );
        assert_eq!(
            resumed.call(json!({"action":"viewport"}), None).await?["result"]["width"],
            684
        );
        assert_eq!(
            second.call(json!({"action":"title"}), None).await?["result"],
            "Private"
        );
        let paused = async {
            let site = json!({"run":Uuid::new_v4().to_string(),"file":"inline.js","line":12});
            let script = resumed.call(json!({"action":"pause","_site":site}), None);
            let resume = async {
                loop {
                    let task = a.tasks().remove(0);
                    if let Some(id) = task.debug["pauseId"].as_str() {
                        assert_eq!(task.debug["location"], "inline.js:12");
                        assert!(!b.resume(&task.id, id, false));
                        assert!(!a.resume(&task.id, "old", false));
                        // The editor has a direct path to the pause. It
                        // must also respect the viewer's input lease.
                        let debugger = a.0.directory.0.lock().unwrap()[&task.id].debugger.clone();
                        debugger.manual(true);
                        assert_eq!(a.tasks()[0].debug["manual"], true);
                        assert!(!a.resume(&task.id, id, true));
                        debugger.manual(false);
                        assert!(a.resume(&task.id, id, false));
                        assert!(!a.resume(&task.id, id, false));
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            };
            let (response, ()) = tokio::join!(script, resume);
            response.unwrap()
        };
        tokio::time::timeout(Duration::from_secs(3), paused).await?;
        let workflow = resumed.workflow(&Uuid::new_v4());
        let third = workflow.call(start, None).await?;
        assert_ne!(third["browserId"], one["browserId"]);
        assert_eq!(a.tasks().len(), 2);
        assert_eq!(b.tasks().len(), 1);
        assert!(!b.stop(third["browserId"].as_str().unwrap()));
        let wait = workflow.call(json!({"action":"wait-for-timeout","ms":20000}), None);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), wait)
                .await
                .is_err()
        );
        tokio::time::timeout(Duration::from_secs(5), workflow.release(true)).await?;
        assert_eq!(
            workflow.call(json!({"action":"list"}), None).await?["sessions"],
            json!([])
        );
        assert_eq!(
            resumed.call(json!({"action":"title"}), None).await?["result"],
            "A"
        );
        let stopped = async {
            let long = resumed.call(json!({"action":"wait-for-timeout","ms":20000}), None);
            let interrupt = async {
                tokio::time::sleep(Duration::from_millis(100)).await;
                assert!(a.stop(one["browserId"].as_str().unwrap()));
            };
            let (out, ()) = tokio::join!(long, interrupt);
            assert!(out.unwrap_err().to_string().contains("stopped"));
            while !a.tasks().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(3), stopped).await?;
        assert_eq!(
            second.call(json!({"action":"title"}), None).await?["result"],
            "Private"
        );
        tokio::join!(resumed.release(true), second.release(true));
        for row in [left, right] {
            let file = Path::new(row["result"].as_str().unwrap());
            assert_eq!(
                file.parent().unwrap(),
                root.path().join("videos").canonicalize()?
            );
            assert!(std::fs::read(file)?.windows(5).any(|w| w == b"V_VP9"));
        }
        Ok(())
    }
}
