//! One authenticated local connection per browser command. Closing the
//! pipe cancels the command. Different browser instances are independent,
//! including during a slow navigation or a pending approval in the UI.
use super::{Access, Controller, Pool};
use anyhow::{Context, Result, bail, ensure};
use cyberhand_computer_use::ipc::LocalListener;
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    task::{JoinSet, LocalSet},
    time::{Instant, sleep, sleep_until, timeout},
};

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

pub(crate) async fn call(home: &Path, p: Value, access: Access) -> Result<Value> {
    let mut pipe = LocalListener::connect(home, CHANNEL).await?;
    if pipe.is_none() {
        if p["action"] == "list" || p["action"] == "close-all" {
            return Ok(json!({"sessions":[]}));
        }
        ensure!(
            matches!(p["action"].as_str(), Some("open" | "attach")),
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
    let mut pipe = pipe.unwrap();
    let mut envelope = json!({"owner":Controller::cli(),"direct":access==Access::Direct});
    envelope["request"] = p;
    timeout(Duration::from_secs(10), send(&mut pipe, &envelope, REQUEST)).await??;
    let mut response = timeout(Duration::from_secs(360), receive(&mut pipe, RESPONSE)).await??;
    if let Some(error) = response["error"].as_str() {
        bail!("{error}")
    }
    Ok(response["reply"].take())
}

async fn exchange(
    mut pipe: impl AsyncWrite + AsyncRead + Unpin,
    home: &Path,
    pool: Pool,
) -> Result<()> {
    let mut envelope = timeout(Duration::from_secs(10), receive(&mut pipe, REQUEST)).await??;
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
    let mut response = tokio::select! {
        biased;
        _=pipe.read_u8()=>return Ok(()),
        result=pool.call(home,&owner,access,envelope["request"].take())=>{
            match result{
                Ok(value)=>{let mut reply=json!({});reply["reply"]=value;reply}
                Err(e)=>json!({"error":format!("{e:#}")}),
            }
        }
    };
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
    Ok(())
}

pub(crate) async fn serve() -> Result<()> {
    let home = crate::config::home()?;
    let mut listener = LocalListener::bind(&home, CHANNEL).context("binding browser channel")?;
    let local = LocalSet::new();
    local.run_until(async move {
        let mut tasks=JoinSet::new();
        let pool=Pool::default();
        loop {
            let empty=pool.empty()&&tasks.is_empty();
            let idle=if empty {Some(Instant::now()+Duration::from_secs(4))}else{pool.deadline()};
            tokio::select! {
                Ok(pipe)=listener.accept(), if tasks.len()<64=>{
                    let pool=pool.clone();
                    let home=home.clone();
                    tasks.spawn_local(async move{let _=exchange(pipe,&home,pool).await;});
                }
                _=tasks.join_next(),if !tasks.is_empty()=>{pool.reap().await;}
                _=async {if let Some(deadline)=idle{sleep_until(deadline).await}else{std::future::pending::<()>().await}}=>{
                    if empty {return Ok(())}
                    pool.reap().await;
                }
            }
        }
    }).await
}
