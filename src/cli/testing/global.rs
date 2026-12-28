//! Global hooks execute once per invocation. A returned cleanup function
//! may close over a browser or an API context. Suspend its interpreter at
//! the host boundary and keep that controller private until cleanup.
use super::{config::Options, discover::Group, report::Results, source, worker};
use crate::{
    browser::{Controller, Pool},
    script::{Event, Reply, Script},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::Instant;

const INVOKE: &str = r#"
const hook=__chModule0.default
if(typeof hook!=="function")throw Error("expected a default hook function")
const cleanup=await hook(args.config)
if(args.setup && typeof cleanup==="function"){
    tools.testRunner({event:"ready"})
    await cleanup()
}
return null
"#;

struct Hook {
    path: PathBuf,
    owner: Controller,
    pool: Pool,
    script: Script,
    resume: Option<Reply>,
}

impl Hook {
    fn new(options: &Options, path: &Path, setup: bool) -> Result<Self> {
        let program = source::module(&options.root, path, options.tsconfig.as_deref())?;
        let script = program.script(json!({"config":options.config,"setup":setup}), INVOKE)?;
        Ok(Self {
            path: path.to_owned(),
            owner: Controller::new("global", &uuid::Uuid::new_v4().to_string()),
            pool: Pool::default(),
            script,
            resume: None,
        })
    }

    async fn drive(&mut self, options: &Options, setup: bool) -> Result<()> {
        if let Some(reply) = self.resume.take() {
            let _ = reply.send(Ok(Value::Null));
        }
        loop {
            match self.script.next().await {
                Event::Done(value) => return value.map(|_| ()),
                Event::Call(call) if call.name == "browser" => {
                    ensure!(
                        call.args["action"] != "compare-snapshot",
                        "snapshots require a running test"
                    );
                    let answer =
                        Box::pin(worker::browser(options, &self.pool, &self.owner, call.args))
                            .await;
                    let _ = call
                        .reply
                        .send(answer.map_err(|e| json!({"error":format!("{e:#}")})));
                }
                Event::Call(call) => {
                    ensure!(
                        setup && call.name == "testRunner" && call.args["event"] == "ready",
                        "invalid global hook operation"
                    );
                    self.resume = Some(call.reply);
                    return Ok(());
                }
            }
        }
    }

    // Retire every controller, including after a failed or interrupted
    // hook. Only a successfully suspended setup survives into the suite.
    async fn run(
        mut self,
        options: &Options,
        setup: bool,
        limit: Option<Instant>,
    ) -> Result<Option<Self>> {
        let result = if let Some(limit) = limit {
            match tokio::time::timeout_at(limit, Box::pin(self.drive(options, setup))).await {
                Ok(result) => result,
                Err(_) => Err(anyhow::anyhow!("global hook timed out")),
            }
        } else {
            Box::pin(self.drive(options, setup)).await
        };
        if result.is_ok() && self.resume.is_some() {
            return Ok(Some(self));
        }
        drop(self.script);
        self.pool.release_all(&self.owner).await;
        let closed = Box::pin(self.pool.close(&self.owner)).await;
        result.and(closed)?;
        Ok(None)
    }
}

fn failure(stage: &str, path: &Path, error: anyhow::Error) -> Value {
    json!({"stage":stage,"file":path,"message":format!("{error:#}")})
}

async fn invoke(
    options: &Options,
    path: &Path,
    setup: bool,
    limit: Option<Instant>,
) -> Result<Option<Hook>> {
    if limit.is_some_and(|end| end <= Instant::now()) {
        bail!("global hook timed out")
    }
    let hook =
        Hook::new(options, path, setup).with_context(|| format!("loading {}", path.display()))?;
    hook.run(options, setup, limit).await
}

pub(super) async fn run(
    options: &Options,
    groups: Vec<Group>,
    start: Instant,
    stream: super::reporter::Stream,
) -> Result<Results> {
    let limit = worker::deadline(start, options.global_timeout);
    let mut cleanups = vec![];
    let mut errors = vec![];
    for path in &options.setup {
        match Box::pin(invoke(options, path, true, limit)).await {
            Ok(Some(hook)) => cleanups.push(hook),
            Ok(None) => {}
            Err(error) => {
                errors.push(failure("globalSetup", path, error));
                break;
            }
        }
    }
    let results = Box::pin(worker::run(
        options,
        groups,
        start,
        !errors.is_empty(),
        stream,
    ))
    .await;
    // An expired test budget still permits bounded cleanup. Each phase
    // runs even if a previous cleanup failed. Returned callbacks unwind
    // like a stack, then explicit teardown files run in declared order.
    let limit_for_cleanup = limit.map(|end| {
        if end <= Instant::now() {
            Instant::now() + Duration::from_secs(30)
        } else {
            end
        }
    });
    for hook in cleanups.into_iter().rev() {
        let path = hook.path.clone();
        if let Err(error) = Box::pin(hook.run(options, false, limit_for_cleanup)).await {
            errors.push(failure("cleanup", &path, error));
        }
    }
    for path in &options.teardown {
        if let Err(error) = Box::pin(invoke(options, path, false, limit_for_cleanup)).await {
            errors.push(failure("globalTeardown", path, error));
        }
    }
    let mut results = results?;
    results.timed_out |= limit.is_some_and(|end| end <= Instant::now());
    results.errors = errors;
    Ok(results)
}
