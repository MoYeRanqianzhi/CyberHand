//! Global hooks execute once per invocation. A returned cleanup function
//! may close over a browser or an API context. Suspend its interpreter at
//! the host boundary and keep that controller private until cleanup.
use super::{config::Options, discover::Group, report::Results, web_server::Servers, worker};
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
const cleanup=await hook(__chFullConfig(args.config))
if(args.setup){
    const values={}
    for(const [key,value] of Object.entries(process.env))values[key]=String(value)
    tools.testRunner({event:"environment",values})
}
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
        let program = options.module(path)?;
        let script = program.script(
            json!({"config":options.config,"setup":setup,"env":options.environment}),
            INVOKE,
        )?;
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
                Event::Call(call)
                    if setup
                        && call.name == "testRunner"
                        && call.args["event"] == "environment" =>
                {
                    // Keep setup changes inside the invocation. A subsequent
                    // server command only inherits the original OS environment.
                    *options.environment.borrow_mut() =
                        serde_json::from_value(call.args["values"].clone())?;
                    let _ = call.reply.send(Ok(Value::Null));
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

// A server can retain the setup between test runs. It owns both the
// returned closures and the shared web servers until explicit teardown
// or disconnect. Project-specific servers are scoped to their own run.
pub(super) struct Setup {
    shared: Servers,
    cleanups: Vec<Hook>,
    setup_ready: bool,
}

impl Setup {
    pub async fn start(
        options: &Options,
        limit: Option<Instant>,
        stream: &super::reporter::Stream,
        errors: &mut Vec<Value>,
    ) -> Self {
        let mut cleanups = vec![];
        let mut shared = Servers::default();
        if let Err(error) = Box::pin(super::ui::startup(
            options,
            shared.start(&options.servers, options, limit, stream),
        ))
        .await
        {
            errors.push(failure("webServer", &options.root, error));
        }
        let setup_ready = errors.is_empty();
        for path in options.setup.iter().filter(|_| setup_ready) {
            match Box::pin(super::ui::startup(
                options,
                invoke(options, path, true, limit),
            ))
            .await
            {
                Ok(Some(hook)) => cleanups.push(hook),
                Ok(None) => {}
                Err(error) => {
                    errors.push(failure("globalSetup", path, error));
                    break;
                }
            }
        }
        Self {
            shared,
            cleanups,
            setup_ready,
        }
    }

    pub async fn finish(self, options: &Options, limit: Option<Instant>, errors: &mut Vec<Value>) {
        let Self {
            shared,
            cleanups,
            setup_ready,
        } = self;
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
        for path in options.teardown.iter().filter(|_| setup_ready) {
            if let Err(error) = Box::pin(invoke(options, path, false, limit_for_cleanup)).await {
                errors.push(failure("globalTeardown", path, error));
            }
        }
        shared.stop().await;
    }
}

pub(super) async fn run(
    options: &Options,
    groups: Vec<Group>,
    start: Instant,
    stream: super::reporter::Stream,
) -> Result<Results> {
    let limit = worker::deadline(start, options.global_timeout);
    let mut errors = vec![];
    let shared = Box::pin(Setup::start(options, limit, &stream, &mut errors)).await;
    let mut projects = Servers::default();
    // Project servers surround only the workers. Selection includes
    // dependencies and cleanup projects regardless of case sharding.
    if errors.is_empty() {
        for project in options.projects.iter().filter(|p| p.included) {
            if let Err(error) = Box::pin(super::ui::startup(
                options,
                projects.start(&project.servers, options, limit, &stream),
            ))
            .await
            {
                let mut issue = failure("webServer", &options.root, error);
                issue["project"] = json!(project.name);
                errors.push(issue);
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
    projects.stop().await;
    Box::pin(shared.finish(options, limit, &mut errors)).await;
    let mut results = results?;
    results.timed_out |= limit.is_some_and(|end| end <= Instant::now());
    results.errors = errors;
    Ok(results)
}
