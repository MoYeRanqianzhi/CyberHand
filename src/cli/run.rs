//! One process, one desktop session and one stop listener for an entire
//! script. An ordinary computation can finish without opening a desktop.
use crate::{
    annotations,
    browser::{Controller, ipc::ScriptClient},
    config::{Config, DesktopSettings, Input},
    desktop::{InputError, StopToken, Takeover},
    direct::{self, Direct},
    exec::{self, delegation},
    script::{self, Event, Script},
    session::{self, Session},
};
use anyhow::{Context, Result, bail, ensure};
use clap::Parser;
use cyberhand_computer_use::{Action, Computer, Options, Request, screenshot::Screenshot};
use cyberhand_model_api::Part;
use serde_json::{Value, json};
use std::{io::Read, path::PathBuf};

pub(super) const HELP: &str = r#"Examples
  cyberhand run 'return (await tools.computer_use({observe:"list-displays"})).data'
  cyberhand run --file inspect.js --args '{"label":"Save"}'
  cyberhand run --file checkout.ts --module-root ./   Link local JS, TS and JSON imports
  cyberhand run --file -     Read UTF-8 JavaScript on stdin
  cyberhand run 'await browser.open({url:args.url}); return await page.title()' --args '{"url":"https://example.org"}'
  cyberhand run 'await page.getByRole("button", {name:"Save"}).click(); return await page.snapshot()'

Use top-level await and return a JSON value. args holds the optional JSON input.
  await tools.computer_use({observe:"snapshot", window_id:args.window})
  await tools.computer_use({actions:[{type:"click", ref:args.ref}]})
  await tools.computer_use({actions:[{type:"wait", ms:100}], observe:"screenshot"})
  await tools.annotate({edits:[{type:"arrow", points:[[10,10],[90,50]]}]})

Use up to 32 actions of one input type per call. For pixels, choose display or
use the primary display. For controls, repeat the same app or window_id.
  const r = await tools.computer_use({window_id:args.window, observe:"snapshot"})
  return r.data[0].nodes.filter(n => n.role === "textfield")
Only operations returning data add an entry to the data array. Query pointer
or list-displays alone for data.at or data.displays. Screenshots return a new
JPEG path. Ink lasts until exit. Use screenshot:true for an image annotation.

With exec.model configured, delegate a step to the execution model.
  if (!tools.computer_exec) throw Error("Check exec.model, exec.effort and exec.speed")
  return await tools.computer_exec({task:args.task, window_id:args.window})
Only this call sends the task and desktop observations to the configured
execution model. Use app or window_id for accessibility, display for
coordinates. Both desktop tools share one foreground pointer and session.
Check the worker's status (done or handoff) and message before continuing.

Await every call. A desktop failure ends the script. Inspect status, calls
and executed before retrying. executed includes confirmed worker actions.
With partial:true the last operation may also have affected the target.
Import Playwright and the built-in path, url and buffer helpers, or use
the browser globals. Await the work you start. A final async IIFE from
a standalone recording is also awaited.
Only --module-root enables local imports. No Node, shell or general file API.
Review scripts and imports before running them. They can operate real
applications and pages can use the network. Ctrl+C stops the script.
Windows, macOS and X11 also listen for the stop shortcut during desktop operation."#;

#[derive(clap::Args)]
pub(super) struct Args {
    /// JavaScript source, up to 128 KiB. Use --file for larger command lines.
    #[arg(required_unless_present = "file")]
    code: Option<String>,
    /// Read the script from a file, or - for stdin.
    #[arg(long, conflicts_with = "code")]
    file: Option<PathBuf>,
    /// Allow local JS, TS and JSON imports under this directory.
    #[arg(long, value_name = "DIRECTORY")]
    module_root: Option<PathBuf>,
    /// Pass JSON data to the script without interpolating source text.
    #[arg(long, value_name = "JSON", default_value = "null")]
    args: String,
    /// Select the same browser controller as browser --controller.
    #[arg(long)]
    browser_controller: Option<String>,
    /// Permit browser file operations inside an existing directory.
    #[arg(long, value_name = "DIRECTORY")]
    browser_root: Option<PathBuf>,
    /// Default browser name, independent of the desktop session.
    #[arg(long)]
    browser_session: Option<String>,
    /// Reject a reopened browser in place of this instance.
    #[arg(long)]
    browser_id: Option<String>,
    /// Resume a desktop session, defaulting to CYBERHAND_SESSION.
    #[arg(long, conflicts_with = "resume")]
    session: Option<String>,
    /// Resume the latest desktop session of this caller or directory.
    #[arg(long = "continue")]
    resume: bool,
    /// Hide the cursor when user policy permits.
    #[arg(long)]
    no_cursor: bool,
    /// Glide to coordinate targets. Use --smooth=false for instant movement.
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "true")]
    smooth: Option<bool>,
}

fn read(reader: impl Read) -> Result<String> {
    let mut source = String::new();
    reader
        .take(script::SOURCE_BYTES as u64 + 1)
        .read_to_string(&mut source)?;
    ensure!(
        source.len() <= script::SOURCE_BYTES,
        "script exceeds 128 KiB"
    );
    Ok(source)
}

impl Args {
    pub async fn execute(mut self, home: PathBuf, out: &mut Value) -> Result<()> {
        // Only a file explicitly selected by the CLI gets a host path.
        // Inline code and stdin retain synthetic source names.
        let source = self
            .file
            .as_deref()
            .filter(|v| *v != std::path::Path::new("-"))
            .map(std::path::absolute)
            .transpose()?
            .and_then(|v| v.to_str().map(str::to_owned));
        let code = match self.file.take() {
            None => self.code.take().expect("required by clap"),
            Some(path) => {
                tokio::task::spawn_blocking(move || {
                    if path == std::path::Path::new("-") {
                        read(std::io::stdin().lock())
                    } else {
                        read(std::fs::File::open(path)?)
                    }
                })
                .await??
            }
        };
        let args = serde_json::from_str(&self.args).context("--args requires JSON")?;
        // Discover optional delegation offline. A broken model catalog must
        // not take away ordinary scripts, and a config edit mid-script must
        // not silently redirect later tasks to a different deployment.
        let mut tools = vec!["computer_use", "annotate", "browser"];
        let worker = Config::read(&home).ok().and_then(|config| {
            let modes = delegation::inputs(&config);
            (!modes.is_empty()).then(|| (Box::new(config), modes))
        });
        if worker.is_some() {
            tools.push("computer_exec");
        }
        let mut script = if let Some(root) = self.module_root.take() {
            Script::modules(
                code,
                args,
                tools,
                0,
                source.as_deref(),
                Some(&root.canonicalize()?),
            )?
        } else {
            Script::named(code, args, tools, 0, source.as_deref())?
        };
        *out = json!({"calls":0,"executed":0});
        let mut browser = ScriptClient::for_session(
            &json!({"session":self.browser_session,"browserId":self.browser_id}),
            Controller::cli(self.browser_controller.as_deref())?,
            self.browser_root.take(),
        )?;
        // Initial web automation must also work on a headless machine.
        // Acquire the desktop listener only once input actually needs it.
        let first = loop {
            match script.next().await {
                Event::Call(call) if call.name == "browser" => {
                    out["calls"] = json!(out["calls"].as_u64().unwrap() + 1);
                    let response = browser.execute(&home, call.args).await;
                    let _ = call
                        .reply
                        .send(response.map_err(|error| json!({"error":format!("{error:#}")})));
                }
                event => break event,
            }
        };
        let result = match first {
            Event::Done(result) => browser.finish(result).await,
            Event::Call(first) => {
                let settings = DesktopSettings::read(&home)?;
                let computer = Computer::new(home.clone())?.with_continuous_pointer();
                let token = StopToken::default();
                let mut host = Desktop {
                    computer: &computer,
                    settings: &settings,
                    activity: Default::default(),
                    worker,
                    token: &token,
                    options: self,
                    home,
                    browser,
                    screenshot: None,
                };
                let result = tokio::select! {
                    biased;
                    stop = computer.listen(&settings.stop, token.clone()) => stop.and_then(|_| bail!("stop listener ended")),
                    result = host.drive(&mut script, first, out) => result,
                };
                // A synchronous operation may finish in the same poll as a
                // stop. Unsubscribe before inspecting the final stop bit.
                let released = computer.release_pointer();
                token
                    .check()
                    .and(result)
                    .and_then(|value| released.map(|()| value))
            }
        };
        match result {
            Ok(value) => {
                out["status"] = json!("ok");
                out["result"] = value;
            }
            Err(error) if error.is::<Takeover>() => {
                out["status"] = json!("handoff");
                out["reason"] = json!("user_stop");
                out["message"] = json!(Takeover.to_string());
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }
}

struct Desktop<'a> {
    browser: ScriptClient,
    computer: &'a Computer,
    settings: &'a DesktopSettings,
    activity: crate::activity::Live,
    worker: Option<(Box<Config>, Vec<Input>)>,
    token: &'a StopToken,
    options: Args,
    home: PathBuf,
    screenshot: Option<Part>,
}

impl Desktop<'_> {
    async fn drive(
        &mut self,
        script: &mut Script,
        mut call: script::Call,
        out: &mut Value,
    ) -> Result<Value> {
        let mut calls = out["calls"].as_u64().unwrap_or(0);
        loop {
            // Release the executor for pending stop notifications, even
            // across a chain of entirely synchronous desktop queries.
            tokio::task::yield_now().await;
            self.token.check()?;
            calls += 1;
            out["calls"] = json!(calls);
            let result = match call.name {
                "computer_use" => Ok(self.desktop(call.args, out).await?),
                "computer_exec" => Ok(Box::pin(self.delegate(call.args, out)).await?),
                "annotate" => Ok(self.annotate(call.args, out).await?),
                "browser" => self
                    .browser
                    .execute(&self.home, call.args)
                    .await
                    .map_err(|error| json!({"error":format!("{error:#}")})),
                _ => unreachable!("only registered operations are installed"),
            };
            self.token.check()?;
            let _ = call.reply.send(result);
            match script.next().await {
                Event::Call(next) => call = next,
                Event::Done(value) => return self.browser.finish(value).await,
            }
        }
    }

    // Pin the resolved UUID after the first real task. A concurrent
    // caller advancing --continue cannot redirect subsequent operations.
    fn pin(&mut self, id: String, out: &mut Value) {
        out["session"] = json!(id);
        self.options.session = Some(id);
        self.options.resume = false;
    }

    // The script owns the foreground pointer across both kinds of work.
    // A worker may select a target, but cannot switch the resumed journal
    // or outlive the script's stop listener.
    fn foreground(
        &self,
        options: &mut Options,
        pointer_id: Option<&str>,
        background: bool,
    ) -> Result<()> {
        ensure!(
            pointer_id.is_none() && !background,
            "run owns one foreground pointer. Omit pointer_id and background."
        );
        options.session = self.options.session.clone();
        options.resume = self.options.resume;
        options.no_cursor = self.options.no_cursor;
        if options.input == Input::Coordinate {
            options.smooth_pointer = self.options.smooth;
        }
        Ok(())
    }

    async fn delegate(&mut self, args: Value, out: &mut Value) -> Result<Value> {
        let (config, modes) = self
            .worker
            .as_ref()
            .context("configure exec.model to delegate")?;
        let call: delegation::Delegate = serde_json::from_value(args).map_err(|_| {
            anyhow::anyhow!("Invalid computer_exec fields. Use task, input, display, app or window_id. Configure model, effort and speed in config.json.")
        })?;
        let mut options = call.options(modes)?;
        self.foreground(&mut options, call.pointer_id.as_deref(), call.background)?;
        let request = exec::Request::delegated(config, options.input, &self.home, &call.task)?;
        let origin = options.resolve()?;
        let mut info = json!({});
        // A batch needs only its cursor title. Delegation must also load
        // previous turns, including those from an earlier exec invocation.
        let opening = self.activity.open(
            "main",
            call.cursor_name.as_deref(),
            call.cursor_summary.as_deref(),
        );
        let task = self
            .computer
            .begin_labeled(
                &options,
                origin,
                self.settings.cursor.clone(),
                Some(&call.task),
                opening.labels(),
                &mut info,
            )
            .await?;
        let step = opening.activate(options.input == Input::Coordinate);
        self.pin(task.session.id.clone(), out);
        self.token.check()?;
        let delivery = delivery(&mut info, out);
        // The caller owns the stop receipt. Never ask for a closing report
        // or let JavaScript resume after the user's stop shortcut.
        let result = Box::pin(request.with_activity(step.worker()).run(
            task,
            &self.settings.stop,
            exec::StopRecipient::MainAgent,
            delivery.info,
        ))
        .await;
        drop(delivery);
        self.token.check()?;
        if info["reason"] == "user_stop" {
            return Err(Takeover.into());
        }
        if let Err(error) = result {
            // The worker may already have changed the desktop. Preserve the
            // diagnosis and count without exposing an HTTP body or typed text.
            if let Some(&reason) = error.downcast_ref::<InputError>() {
                out["error_code"] = json!(reason);
                bail!(exec::input_failure(reason, true));
            }
            let (code, message) = exec::execution_failure(&error);
            out["error_code"] = json!(code);
            bail!(message);
        }
        Ok(info)
    }

    async fn desktop(&mut self, args: Value, out: &mut Value) -> Result<Value> {
        let direct: Direct = serde_json::from_value(args)?;
        // A malformed action fails before a native task exists. Keep its
        // exact index and avoid copying rejected argument values into JSON.
        let mut actions = direct::actions(&direct, true, false).map_err(|error| {
            if let Some(action) = error.downcast_ref::<direct::InvalidAction>() {
                out["failed_index"] = json!(action.0);
                out["error_code"] = json!("invalid_action");
                return anyhow::anyhow!(action.to_string());
            }
            error
        })?;
        let mut options = Options {
            input: actions[0].input(),
            display: direct.display,
            app: direct.app,
            window_id: direct.window_id,
            ..Default::default()
        };
        self.foreground(
            &mut options,
            direct.pointer_id.as_deref(),
            direct.background,
        )?;
        if matches!(actions.as_slice(), [Action::ListDisplays | Action::Pointer]) {
            options.smooth_pointer = None;
            let request = Request::new(actions.pop().unwrap(), options)?;
            let response = self.computer.execute(request).await.into_result()?;
            if response.user_stopped() {
                return Err(Takeover.into());
            }
            return Ok(response.info);
        }
        let origin = options.resolve()?;
        let mut info = json!({});
        let opening = self.activity.open(
            "main",
            direct.cursor_name.as_deref(),
            direct.cursor_summary.as_deref(),
        );
        let task = self
            .computer
            .begin_labeled(
                &options,
                origin,
                self.settings.cursor.clone(),
                None,
                opening.labels(),
                &mut info,
            )
            .await?;
        let _step = opening.activate(options.input == Input::Coordinate);
        self.pin(task.session.id.clone(), out);
        self.token.check()?;
        let delivery = delivery(&mut info, out);
        let image = task
            .perform_batch(actions, &self.settings.stop, delivery.info)
            .await;
        drop(delivery);
        if info["reason"] == "user_stop" {
            return Err(Takeover.into());
        }
        if image.is_err() {
            out["failed_index"] = info["failed_index"].take();
            out["error_code"] = info["error_code"].take();
            // A failed desktop call unwinds the script before it can read
            // its own receipt. Keep the observed landing with that error.
            if let Some(notice) = info.get_mut("pointer_notice") {
                out["pointer_notice"] = notice.take();
            }
        }
        self.token.check()?;
        if let Some(data) = image? {
            Screenshot::try_parse_from(["screenshot"])?.deliver(
                self.options.session.as_ref().unwrap(),
                &data,
                &mut info,
            )?;
            self.screenshot = Some(Part::Image {
                mime: "image/jpeg".into(),
                data,
            });
        }
        Ok(info)
    }

    async fn annotate(&mut self, args: Value, out: &mut Value) -> Result<Value> {
        let batch = annotations::Batch::parse(args, true)?;
        let display = match &batch.display {
            Some(id) => id.clone(),
            None => {
                crate::desktop::displays()?
                    .into_iter()
                    .find(|d| d.primary)
                    .context("no primary display")?
                    .id
            }
        };
        let edits = batch.typed(self.screenshot.as_ref(), |_| {
            bail!("use screenshot:true instead of a file path")
        })?;
        if out.get("session").is_none() {
            let id = self.options.session.clone().or_else(|| {
                (!self.options.resume)
                    .then(|| std::env::var("CYBERHAND_SESSION").ok())
                    .flatten()
                    .filter(|s| !s.is_empty())
            });
            let session = Session::open(
                &self.home,
                id,
                self.options.resume,
                session::caller(|k| std::env::var(k).ok()),
                session::directory()?,
            )?;
            self.pin(session.id.clone(), out);
        }
        self.token.check()?;
        annotations::apply(
            self.computer.annotations(),
            None,
            self.options.session.as_ref().unwrap(),
            &display,
            edits,
            &self.settings.stop,
        )
        .await
    }
}

// A stop can drop the pending call before it returns. Account for both
// native batches and worker receipts while unwinding that same future.
fn delivery<'a>(
    info: &'a mut Value,
    out: &'a mut Value,
) -> direct::Delivery<'a, impl FnMut(u64, bool) + 'a> {
    direct::Delivery {
        info,
        report: move |count, partial| {
            out["executed"] = json!(out["executed"].as_u64().unwrap() + count);
            if partial {
                out["partial"] = json!(true);
            }
        },
    }
}
