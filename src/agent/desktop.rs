//! One lazily-created desktop timeline per conversation. Both ways of
//! controlling the computer use this ID. The conversation itself stays out
//! of the execution model's context and out of the desktop resume index.
use super::{Host, Output};
use crate::{config::Input, exec, session::Session};
use anyhow::{Result, bail, ensure};
use cyberhand_computer_use::{Action, Options, Request, desktop::Region};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Direct {
    actions: Vec<Value>,
    observe: Option<String>,
    region: Option<Region>,
    display: Option<String>,
    app: Option<String>,
    window_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Delegate {
    task: String,
    #[serde(default)]
    input: Input,
    display: Option<String>,
    app: Option<String>,
    window_id: Option<String>,
}

fn actions(args: &Direct, images: bool) -> Result<Vec<Action>> {
    ensure!(args.actions.len() <= 32, "at most 32 actions");
    let mut ops = Vec::new();
    for a in &args.actions {
        let op = if a.get("ref").is_some() || a["type"] == "find" {
            Action::Accessibility(serde_json::from_value(a.clone())?)
        } else {
            Action::Coordinate(serde_json::from_value(a.clone())?)
        };
        ops.push(op);
    }
    ensure!(
        args.region.is_none() || args.observe.as_deref() == Some("screenshot"),
        "region requires screenshot"
    );
    if let Some(view) = args.observe.as_deref() {
        ops.push(match view {
            "screenshot" => {
                ensure!(images, "this model cannot receive images, use snapshot");
                args.region
                    .map(Action::ScreenshotRegion)
                    .unwrap_or(Action::Screenshot)
            }
            "snapshot" => Action::Snapshot,
            "list-windows" => Action::ListWindows,
            "list-displays" => Action::ListDisplays,
            "pointer" => Action::Pointer,
            _ => bail!("unknown observation"),
        });
    }
    ensure!(!ops.is_empty(), "provide actions or observe");
    ensure!(
        ops.iter().all(|a| a.input() == ops[0].input()),
        "use separate calls for accessibility and coordinate operations"
    );
    Ok(ops)
}

impl Host {
    pub(super) async fn desktop(
        &mut self,
        delegate: bool,
        args: Value,
        background: bool,
    ) -> Result<Output> {
        let mut options = Options::default();
        let mut batch = vec![];
        let mut task = String::new();
        if delegate {
            let d: Delegate = serde_json::from_value(args)?;
            task = d.task;
            options.input = d.input;
            options.display = d.display;
            options.app = d.app;
            options.window_id = d.window_id;
        } else {
            let direct: Direct = serde_json::from_value(args)?;
            batch = actions(&direct, self.images)?;
            options.input = batch[0].input();
            options.display = direct.display;
            options.app = direct.app;
            options.window_id = direct.window_id;
        }
        // Give model-facing field names and a concrete correction before
        // starting a desktop journal or contacting an execution model. Never
        // pick one of two conflicting targets on the model's behalf.
        if options.input == Input::Accessibility {
            ensure!(
                options.app.is_none() || options.window_id.is_none(),
                "Conflicting window selectors. For an exact window, keep window_id and omit app entirely. No actions ran."
            );
            ensure!(
                options.display.is_none(),
                "Omit display for accessibility. No actions ran."
            );
        } else {
            ensure!(
                options.app.is_none() && options.window_id.is_none(),
                "Only accessibility accepts app or window_id. Use accessibility for a window or omit both for coordinates. No actions ran."
            );
        }
        let kind = if delegate {
            "computer_exec"
        } else {
            "computer_use"
        };
        self.capacity(kind)?;
        let env = self.env.clone();
        let query = matches!(batch.as_slice(), [Action::ListDisplays | Action::Pointer]);
        if !query && self.desktop_id.is_none() {
            let session = Session::open(
                &env.home,
                None,
                false,
                format!("agent:{}", self.log.id),
                String::new(),
            )?;
            self.desktop_id = Some(session.id.clone());
            self.log.record_event(
                "desktop",
                "Desktop task created.",
                json!({"desktop":session.id}),
            )?;
        }
        let session = self.desktop_id.clone();
        // Own the request state so cancellation drops the real desktop lease
        // before the job receipt. The computer cache survives the operation.
        let work = async move {
            let computer = &env.computer;
            if query {
                let response = computer
                    .execute(Request::new(batch.pop().unwrap(), options)?)
                    .await
                    .into_result()?;
                // A portal may need a screen grant just to report the
                // pointer. Cancelling it stops the enclosing run too.
                if response.user_stopped() {
                    env.stopped.send_replace(true);
                    bail!("user_stop");
                }
                return Ok(Output::data(response.info));
            }
            let delegation = if delegate {
                let (model, effort) = env.config.select(None, None)?;
                let vision = (options.input == Input::Coordinate).then_some(env.config.exec.vision);
                Some(exec::Request::new(
                    model,
                    options.input,
                    vision,
                    effort,
                    &env.home,
                    &task,
                )?)
            } else {
                None
            };
            options.session = session;
            let mut info = json!({});
            let origin = options.resolve()?;
            let lease = computer
                .begin(
                    &options,
                    origin,
                    env.config.cursor.clone(),
                    Some(if delegate { &task } else { "Computer control" }),
                    &mut info,
                )
                .await
                .inspect_err(|e| {
                    // Revocation can race the transfer from an idle
                    // controller to a new task, before it has a receipt.
                    if e.is::<cyberhand_computer_use::desktop::Takeover>() {
                        env.stopped.send_replace(true);
                    }
                })?;
            env.desktop_started.notify_one();
            let result = if let Some(req) = delegation {
                // Keep the native capture and live transport state out of every
                // main-agent and child future when no delegation is in progress.
                Box::pin(req.run(
                    lease,
                    &env.config.stop,
                    exec::StopRecipient::MainAgent,
                    &mut info,
                ))
                .await
                .map(|_| None)
            } else {
                lease
                    .perform_batch(batch, &env.config.stop, &mut info)
                    .await
            };
            if info["reason"] == "user_stop" {
                env.stopped.send_replace(true);
                bail!("user_stop");
            }
            let jpeg = match result {
                Ok(image) => image,
                Err(_) => {
                    // Delivery can precede a failed observation or model reply.
                    // Keep the known count without forwarding private diagnostics
                    // or interpreting a missing receipt as zero delivered actions.
                    let mut failure = json!({
                        "status":"error",
                        "error":"Desktop operation failed. Effects may already be visible. Inspect the target before retrying.",
                    });
                    let field = if delegate { "actions" } else { "executed" };
                    if let Some(count) = info[field].as_u64() {
                        failure["executed"] = json!(count);
                    }
                    return Ok(Output::data(failure));
                }
            };
            Ok(Output {
                data: info,
                media: jpeg.map(super::files::Media::Screenshot),
            })
        };
        self.launch(kind, background, work).await
    }
}
