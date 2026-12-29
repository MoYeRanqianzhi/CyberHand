//! One authenticated local connection per browser command. Closing the
//! pipe cancels the command. Different browser instances are independent,
//! including during a slow navigation or a pending approval in the UI.
use super::{Access, Controller, Pool, review::Panels};
use anyhow::{Context, Result, bail, ensure};
use cyberhand_computer_use::ipc::LocalListener;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    task::{JoinSet, LocalSet},
    time::{Instant, sleep, sleep_until, timeout},
};

pub(crate) mod test;

const CHANNEL: &str = "browser-v1";
const REQUEST: usize = 16 << 20;
const RESPONSE: usize = 96 << 20;

async fn send(pipe: &mut (impl AsyncWrite + Unpin), message: &Value, limit: usize) -> Result<()> {
    let bytes = serde_json::to_vec(message)?;
    ensure!(
        bytes.len() <= limit,
        "browser packet exceeds {} MiB",
        limit >> 20
    );
    pipe.write_u32(bytes.len() as u32).await?;
    pipe.write_all(&bytes).await?;
    pipe.flush().await?;
    Ok(())
}

async fn receive(pipe: &mut (impl AsyncRead + Unpin), limit: usize) -> Result<Value> {
    let size = pipe.read_u32().await? as usize;
    ensure!(size <= limit, "browser packet too large");
    let mut bytes = vec![0; size];
    pipe.read_exact(&mut bytes).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

trait Channel: AsyncRead + AsyncWrite + Unpin {}
impl<T: AsyncRead + AsyncWrite + Unpin> Channel for T {}

async fn connect(home: &Path, p: &Value, allow_test: bool) -> Result<Option<Box<dyn Channel>>> {
    if allow_test && let Some(name) = test::binding(p) {
        let pipe = LocalListener::connect(home, &test::channel(name))
            .await?
            .context("no active test with this debug session")?;
        return Ok(Some(Box::new(pipe)));
    }
    let mut pipe = LocalListener::connect(home, CHANNEL).await?;
    if pipe.is_none() {
        if p["action"] == "list"
            || p["action"] == "close-all"
            || p["action"] == "kill-all"
            || (p["action"] == "show" && p["kill"] == true)
        {
            return Ok(None);
        }
        ensure!(
            matches!(
                p["action"].as_str(),
                Some(
                    "open"
                        | "attach"
                        | "connect"
                        | "launch-server"
                        | "api-new"
                        | "android-connect"
                        | "android-devices"
                        | "android-launch-server"
                )
            ),
            "no running browser session. Use browser open first"
        );
        let mut status = crate::cli::resident::launch(home, true)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut delay = Duration::from_millis(5);
        loop {
            if let Some(active) = LocalListener::connect(home, CHANNEL).await? {
                pipe = Some(active);
                break;
            }
            if let Some(exit) = status()? {
                bail!("browser service exited at startup ({exit})")
            }
            ensure!(
                Instant::now() < deadline,
                "browser service startup timed out"
            );
            sleep(delay).await;
            delay = (delay * 2).min(Duration::from_millis(100));
        }
    }
    Ok(pipe.map(|p| Box::new(p) as Box<dyn Channel>))
}

pub(crate) async fn call(home: &Path, p: Value, owner: &Controller) -> Result<Value> {
    let Some(mut pipe) = connect(home, &p, true).await? else {
        if p["action"] == "show" {
            return Ok(json!({"result":{"stopped":0}}));
        }
        if p["action"] == "kill-all" {
            return Ok(json!({"result":{"dryRun":p["dryRun"] == true,"sessions":[],"killed":0}}));
        }
        return Ok(json!({"sessions":[]}));
    };
    request(&mut pipe, p, Access::Direct, owner, None).await
}

async fn request(
    pipe: &mut Box<dyn Channel>,
    p: Value,
    access: Access,
    owner: &Controller,
    root: Option<&Path>,
) -> Result<Value> {
    let review = access == Access::Direct && p["action"] == "show";
    let interactive = p.get("_site").is_some() || review;
    let mut envelope = json!({"owner":owner,"direct":access==Access::Direct,"root":root});
    // The service deliberately starts with a clean environment. A
    // client can grant its own Grid for this launch without disclosing
    // the hub address and credentials to any other script or controller.
    if matches!(p["action"].as_str(), Some("open" | "launch-server"))
        && let Some(grid) = cyberhand_computer_use::browser::SeleniumGrid::from_env()?
    {
        envelope["grid"] = serde_json::to_value(grid)?;
    }
    envelope["request"] = p;
    timeout(Duration::from_secs(10), send(pipe, &envelope, REQUEST)).await??;
    let mut response = if interactive {
        // Normal page actions enforce their own deadlines. A debugger
        // waits for the human until either side closes the script pipe.
        receive(pipe, RESPONSE).await?
    } else {
        timeout(Duration::from_secs(360), receive(pipe, RESPONSE)).await??
    };
    if review && let Some(link) = response["review"].as_str() {
        eprintln!("{link}");
        response = receive(pipe, RESPONSE).await?;
    }
    if let Some(error) = response["error"].as_str() {
        bail!("{error}")
    }
    Ok(response["reply"].take())
}

/// One transport for the lifetime of a script. Closing it (also on
/// Ctrl+C or an interpreter error between calls) releases held input.
pub(crate) struct ScriptClient {
    owner: Controller,
    root: Option<PathBuf>,
    pipe: Option<Box<dyn Channel>>,
    published: bool,
    pub session: Option<String>,
    pub browser_id: Option<String>,
}

impl ScriptClient {
    pub fn for_session(p: &Value, owner: Controller, root: Option<PathBuf>) -> Result<Self> {
        Ok(Self {
            owner,
            root: super::workspace(root)?,
            pipe: None,
            published: false,
            session: p["session"].as_str().map(String::from),
            browser_id: p["browserId"].as_str().map(String::from),
        })
    }
    pub async fn execute(&mut self, home: &Path, mut p: Value) -> Result<Value> {
        // Assertions need only the local root. Comparing an in-memory
        // value must not create a browser service or send the baseline
        // through a pipe shared with an unrelated tab.
        if p["action"] == "compare-snapshot" {
            return crate::agent::browser::snapshot(
                self.root.as_deref(),
                crate::config::FileAccess::Workspace,
                p,
            )
            .await;
        }
        if p.get("session").is_none() {
            if let Some(name) = self
                .session
                .clone()
                .or_else(|| std::env::var("CYBERHAND_BROWSER_SESSION").ok())
            {
                p["session"] = json!(name);
            }
            if let Some(id) = &self.browser_id {
                ensure!(
                    p.get("browserId").is_none_or(|v| v == id),
                    "different browser instance supplied"
                );
                p["browserId"] = json!(id);
            }
        }
        let action = p["action"]
            .as_str()
            .context("expected browser action")?
            .to_owned();
        if self.pipe.is_none() {
            // A test endpoint is available only when the host selected
            // its exact session, never from a script-supplied name.
            let explicit = self
                .session
                .as_deref()
                .is_some_and(|name| p["session"] == name);
            self.pipe = connect(home, &p, explicit).await?;
        }
        let Some(pipe) = self.pipe.as_mut() else {
            return Ok(json!({"sessions":[]}));
        };
        // Page methods consume the raw bytes, including when the caller
        // also asked for a file. Plain tool calls keep artifact receipts.
        let bytes = super::command::return_contents(&p);
        self.published |= p.get("_cdpTurn").is_some();
        let mut row = request(pipe, p, Access::Tool, &self.owner, self.root.as_deref()).await?;
        self.published |= matches!(
            action.as_str(),
            "launch-server"
                | "bind"
                | "android-connect"
                | "android-devices"
                | "android-launch-server"
        );
        if row.get("_cdpTurn").is_none()
            && !bytes
            && matches!(
                action.as_str(),
                "screenshot"
                    | "pdf"
                    | "download-save"
                    | "video-stop"
                    | "page-video-save"
                    | "tracing-stop"
                    | "tracing-stop-chunk"
            )
        {
            super::command::deliver(&mut row, None, &action, false)?;
        }
        ensure!(
            super::command::within_result_limit(&row, bytes),
            "browser result too large. Narrow the query or save through a browser tool"
        );
        Ok(row)
    }

    // A returned endpoint must already be unusable when its script
    // finishes. EOF still performs the same cleanup on interruption,
    // but normal completion can wait for an explicit acknowledgement.
    pub async fn finish(&mut self, result: Result<Value>) -> Result<Value> {
        if !self.published {
            return result;
        }
        let Some(mut pipe) = self.pipe.take() else {
            return result;
        };
        let release = timeout(Duration::from_secs(20), async {
            send(&mut pipe, &json!({"finish":true}), REQUEST).await?;
            let receipt = receive(&mut pipe, RESPONSE).await?;
            ensure!(
                receipt["released"] == true,
                "browser cleanup did not complete"
            );
            Ok(())
        })
        .await;
        let value = result?;
        release.context("timed out closing browser servers")??;
        Ok(value)
    }
}

async fn exchange(
    mut pipe: impl AsyncWrite + AsyncRead + Unpin,
    home: &Path,
    pool: Pool,
    panels: Panels,
    test: Option<&test::Target>,
) -> Result<()> {
    let mut envelope = timeout(Duration::from_secs(10), receive(&mut pipe, REQUEST)).await??;
    // Only the outer envelope of the first request establishes a root.
    // Later requests, including JSON copied from a page, cannot replace it.
    let root = envelope["root"].as_str().map(PathBuf::from);
    ensure!(
        root.as_ref().is_none_or(|dir| dir.is_absolute()),
        "expected absolute browser root"
    );
    let owner: Controller = serde_json::from_value(envelope["owner"].take())?;
    ensure!(
        owner.key.len() == 64 && owner.key.bytes().all(|c| c.is_ascii_hexdigit()),
        "invalid browser controller"
    );
    let access = if envelope["direct"] == true {
        Access::Direct
    } else {
        Access::Tool
    };
    let owner = match test {
        Some(target) if owner != target.controller => {
            return send(
                &mut pipe,
                &json!({"error":"this test belongs to another controller"}),
                RESPONSE,
            )
            .await;
        }
        Some(target) => target.owner.clone(),
        None => owner,
    };
    let mut scripts = std::collections::BTreeMap::new();
    let result = async {
        loop {
            let mut p = envelope["request"].take();
            // Use a temporary view of the shared session directory.
            // Never change the service defaults or debugger grants.
            let mut pool = pool.clone();
            if test.is_none() && pool.3.is_none() && envelope.get("grid").is_some() {
                let grid = serde_json::from_value(envelope["grid"].take())?;
                pool.3 = Some(std::rc::Rc::new(super::profile::Defaults {
                    grid: Some(grid),
                    ..Default::default()
                }));
            }
            if let Some(target) = test && let Err(e) = target.pin(&mut p, access) {
                return send(&mut pipe, &json!({"error":format!("{e:#}")}), RESPONSE).await;
            }
            if let Some(run) = p.get("_script").or_else(|| p["_site"].get("run")) {
                ensure!(
                    access == Access::Tool,
                    "script identity is reserved for run"
                );
                let run = uuid::Uuid::parse_str(run.as_str().context("invalid script owner")?)?;
                let name = super::session_name(&p)?.to_owned();
                ensure!(
                    scripts.get(&name).is_none_or(|old| *old == run),
                    "script owner changed"
                );
                scripts.insert(name, run);
            }
            // A human review is available only to the local CLI. The
            // script pipe never receives a review URL or an input lease.
            let foreground=access==Access::Direct && p["action"]=="show" && p["kill"]!=true;
            let panel=if foreground {
                match panels.start(&pool,&owner,&p).await {
                    Err(e)=>return send(&mut pipe,&json!({"error":format!("{e:#}")}),RESPONSE).await,
                    Ok((panel,summary))=>{
                        if p["annotate"]!=true && p.get("port").is_none(){
                            tokio::task::spawn_local(async move {let _=panel.run().await;});
                            return send(&mut pipe,&json!({"reply":{"result":summary}}),RESPONSE).await
                        }
                        if p["noOpen"]==true || p.get("port").is_some(){
                            send(&mut pipe,&json!({"review":summary["url"]}),RESPONSE).await?;
                        }
                        Some(panel)
                    }
                }
            }else{None};
            // After signalling cancellation, finish retiring the pinned
            // instances even when the requesting CLI has disconnected.
            let retiring = access == Access::Direct && p["action"] == "kill-all" && p["dryRun"] != true;
            let mut response = tokio::select! {
                biased;
                _=pipe.read_u8(), if !retiring=>return Ok(()),
                result=async {
                    if let Some(panel)=panel {Box::pin(panel.run()).await}
                    else if p["action"]=="show" && access==Access::Direct {panels.stop(&owner,&p).await}
                    else if access==Access::Tool {Box::pin(pool.workspace_call(home,&owner,root.as_deref(),p)).await}
                    else {pool.call(home,&owner,access,p).await}
                }=>{
                    match result{
                        Ok(value)=>{let mut reply=json!({});reply["reply"]=value;reply}
                        Err(e)=>json!({"error":format!("{e:#}")}),
                    }
                }
            };
            if let Some(target) = test && let Some(row) = response.get_mut("reply")
                && row.get("session").is_some()
            {
                row["session"] = json!(target.title);
                row["controller"] = json!(target.controller.label);
            }
            if response["reply"]["result"]["base64"]
                .as_str()
                .is_some_and(|s| s.len() > RESPONSE - 65536)
            {
                response = json!({"error":"browser artifact too large for the connection"});
            }
            timeout(
                Duration::from_secs(15),
                send(&mut pipe, &response, RESPONSE),
            )
            .await??;
            if access == Access::Direct {
                return Ok(());
            }
            envelope = receive(&mut pipe, REQUEST).await?;
            if envelope["finish"]==true {
                return Ok(());
            }
        }
    }
    .await;
    futures_util::future::join_all(
        scripts
            .iter()
            .map(|(name, run)| pool.release_run(&owner, name, Some(*run))),
    )
    .await;
    if access == Access::Tool && result.is_ok() && envelope["finish"] == true {
        timeout(
            Duration::from_secs(3),
            send(&mut pipe, &json!({"released":true}), RESPONSE),
        )
        .await??;
    }
    result
}

pub(crate) async fn serve() -> Result<()> {
    let home = crate::config::home()?;
    let mut listener = LocalListener::bind(&home, CHANNEL).context("binding browser channel")?;
    let local = LocalSet::new();
    local.run_until(async move {
        let mut tasks=JoinSet::new();
        let pool=Pool::default();
        let panels=Panels::default();
        loop {
            let empty=pool.empty()&&tasks.is_empty()&&panels.empty();
            let idle=if empty {Some(Instant::now()+Duration::from_secs(4))}else{pool.deadline()};
            tokio::select! {
                Ok(pipe)=listener.accept(), if tasks.len()<64=>{
                    let pool=pool.clone();
                    let home=home.clone();
                    let panels=panels.clone();
                    tasks.spawn_local(async move{let _=exchange(pipe,&home,pool,panels,None).await;});
                }
                _=panels.changed.notified()=>pool.reap().await,
                _=tasks.join_next(),if !tasks.is_empty()=>{pool.reap().await;}
                _=async {if let Some(deadline)=idle{sleep_until(deadline).await}else{std::future::pending::<()>().await}}=>{
                    if empty {return Ok(())}
                    pool.reap().await;
                }
            }
        }
    }).await
}
