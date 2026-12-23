//! Write one JSON result per desktop request, including each request on
//! a persistent connection. CLI diagnostics never enter the event log.
use crate::{
    agent,
    config::{self, Config, Input, Vision},
    exec,
};
use anyhow::{Context, Result};
use clap::Parser;
use cyberhand_computer_use::{
    Action, Computer, Options, Request, Response, cursor, ipc::Client, screenshot::Screenshot,
};
mod agent_input;
mod mcp;
mod resident;
use serde_json::{Value, json};
use std::{env, io::Write, time::Duration};

#[derive(Parser)]
#[command(name = "cyberhand", version, about)]
enum Cli {
    #[command(flatten)]
    Install(crate::install::Command),
    /// List configured models, input/output capabilities and effort levels offline.
    Models,
    /// Serve read-only display and screenshot tools over MCP stdio.
    #[command(
        after_help = "Configure a trusted host to start the executable with args [\"mcp\"].
The screenshot tool returns JPEG image content to that call. No screenshot
files are written. The host may store or transmit the returned images.
Use the returned session UUID to select a desktop task explicitly."
    )]
    Mcp {
        /// Return pixels without displaying a cursor, if user policy permits.
        #[arg(long)]
        no_cursor: bool,
    },
    /// Use the built-in agent for reasoning, tools and desktop delegation.
    #[command(after_help = r#"Examples
  cyberhand agent "Review the attached changes" "@changes.diff"
  cyberhand agent --no-shell "Compare @before.png and @after.png"
  cyberhand agent --output report.md "Write a Markdown report from @orders.csv"
  cyberhand agent --continue "Verify the result"
  cyberhand agent --voice request.wav
  cyberhand agent --json   Read {"content":[{"type":"text","text":"Describe"},{"type":"image","path":"a.png"}]} from stdin.

An @path reads a file relative to your launch directory. Quote spaces. Use @@ for literal @.
Each session has a persistent workspace. Results include its path and any files handed off.
Optional personal instructions are read from ~/cyberhand/AGENTS.md on each request.
Shell runs as your OS user by default. Disable it in agent.shell or with --no-shell."#)]
    Agent(Box<AgentArgs>),
    /// Delegate a desktop task to the configured model.
    #[command(after_help = r#"Examples
  cyberhand exec "Find the delivery date in the current document"
  cyberhand exec --continue "Check the next page"
  cyberhand exec --display DISPLAY5 "Inspect the second screen"

Pointer actions use the observed image, on the primary display by default.
Use "cyberhand use list-displays" for IDs. Select the display again on resume.
Keyboard actions go to the focused application.
Windows and X11 stop on two Esc taps within 400 ms by default (stop.keys and stop.interval_ms).
On Wayland use Ctrl+C or stop sharing in the desktop portal. There is no global Esc listener.
A user_stop handoff ends desktop control before any text-only closing report."#)]
    Exec {
        #[command(flatten)]
        options: Options,
        /// Select a model profile from the configuration file.
        #[arg(long)]
        model: Option<String>,
        /// Choose a reasoning effort declared by this model (see cyberhand models).
        #[arg(long)]
        effort: Option<String>,
        /// Observation frequency for coordinate input (default continuous).
        #[arg(long, value_enum)]
        vision: Option<Vision>,
        /// Describe what to do on the desktop in natural language.
        task: String,
    },
    /// Use the computer directly without a model, one action per call.
    #[command(after_help = "Examples
  cyberhand use screenshot
  cyberhand use --display DISPLAY5 screenshot
  cyberhand use --display DISPLAY5 --continue click 500 300
  cyberhand use --continue click 500 300
  cyberhand use --smooth click 500 300
  cyberhand use --continue click 500 350 --modifiers ctrl+shift
  cyberhand use --continue press ctrl+s
  cyberhand use press right --duration-ms 400
  cyberhand use stroke --duration-ms 600 100 100 250 100 250 250 100 100

Local service (optional)
  cyberhand use daemon start|status|stop
  cyberhand use connect      One JSON array of action arguments per line
                            A visible cursor stays between actions until hidden or disconnected.
                            A stop sends one final receipt even while waiting for input.
  By default, use connects to an existing service or runs once locally.
  On Windows and X11 tap Esc twice within 400 ms by default (stop.keys and stop.interval_ms).
  On Wayland use Ctrl+C or stop desktop sharing. The system pointer is shared.
  GNOME and KDE can prompt for a monitor and input permission. Choose the intended display.
  On reason=user_stop, discard pending commands and wait for new user instructions.

Coordinate actions (physical pixels, positive scroll right/down)
  list-displays    Read output IDs, origins and dimensions without starting a task.
  pointer          Read the system pointer in data.at without starting a task.
                   --display ID returns local pixels and fails on another output.
  Default          Capture the primary display. Use signed desktop coordinates
                   for pointer actions, including drags between displays.
  --display ID     Capture this output and use its local pixels for this call.
                   Repeat on resume. Keyboard input still follows focus.
  screenshot [--region X Y WIDTH HEIGHT] [--output FILE | FILE | --base64]
      Returns display ID, desktop origin, width and height.
      A region must fit on one display. Use desktop pixels unless --display is set.
      Default: unique temporary JPEG with an absolute path.
      FILE must be new. --base64 returns jpeg_base64 without writing a file.
  move X Y   click X Y [BUTTON]   double X Y [BUTTON]   drag X Y TO_X TO_Y [BUTTON]
  stroke --duration-ms MS [--button BUTTON] X Y X Y ...
      One press through 2 to 2048 points, with equal time per segment.
      Repeat a point to pause. Allow at least 4 ms per segment, at most 60000 ms total.
      BUTTON is left (default), middle or right.
  scroll DX DY [--at X Y]   press CTRL+L   text TEXT   wait MS
  Append --duration-ms MS to press (1–60000) or click (4–60000) to hold.
  End click, double, drag, stroke or scroll with --modifiers ctrl+shift
  to hold modifiers for that gesture only. Use ctrl, shift, alt or super.

Accessibility actions (use --session with refs from the same snapshot)
  list-windows   snapshot   find [--role ROLE] [--name TEXT] [--focused]
  find requires at least one filter and replaces the previous snapshot.
  read REF   focus REF   select REF   click REF   set-value REF TEXT   toggle REF
  focus requires the foreground window and exclusive access to physical input.
  check REF   uncheck REF   expand REF   collapse REF   scroll-to REF
  scroll REF up|down|left|right AMOUNT")]
    Use {
        #[command(flatten)]
        options: Options,
        /// Run in this process even when a desktop service is available.
        #[arg(long)]
        once: bool,
        #[arg(required = true, trailing_var_arg = true)]
        action: Vec<String>,
    },
}

#[derive(clap::Args)]
struct AgentArgs {
    /// Main model profile (provider/model). Independent of exec.model.
    #[arg(long)]
    model: Option<String>,
    #[arg(long)]
    effort: Option<String>,
    /// Resume a main conversation UUID.
    #[arg(long, conflicts_with = "resume")]
    session: Option<String>,
    /// Resume the latest main conversation for the caller or current directory.
    #[arg(long = "continue")]
    resume: bool,
    /// Read one JSON message with ordered content and Base64 media on stdin.
    #[arg(long, conflicts_with = "task")]
    json: bool,
    /// Treat a single recording as the user's instruction. No transcription.
    #[arg(long,value_name="FILE",conflicts_with_all=["task","json"])]
    voice: Option<std::path::PathBuf>,
    /// Disable the shell for this run and all its subagents.
    #[arg(long)]
    no_shell: bool,
    /// Glide to coordinate targets. Use --smooth=false for instant movement.
    #[arg(long = "smooth", alias = "smooth-pointer", num_args = 0..=1, require_equals = true, default_missing_value = "true")]
    smooth_pointer: Option<bool>,
    /// Export one completed workspace file to a new path, without overwriting.
    #[arg(long, value_name = "FILE")]
    output: Option<std::path::PathBuf>,
    /// Task text and @file attachments in order. Omit with --json.
    #[arg(required_unless_present_any = ["json","voice"], num_args=1..)]
    task: Vec<String>,
}

impl AgentArgs {
    async fn execute(self, home: std::path::PathBuf) -> Result<Value> {
        let message = if self.json {
            agent_input::json(std::io::stdin().lock())?
        } else if let Some(path) = self.voice {
            agent_input::voice(path)?
        } else {
            agent_input::command(self.task)?
        };
        let options = agent::Options {
            model: self.model,
            effort: self.effort,
            session: self.session.or_else(|| {
                (!self.resume)
                    .then(|| env::var("CYBERHAND_SESSION").ok())
                    .flatten()
                    .filter(|s| !s.is_empty())
            }),
            resume: self.resume,
            no_shell: self.no_shell,
            output: self.output,
        };
        let mut cfg = Config::read(&home)?;
        if let Some(smooth) = self.smooth_pointer {
            cfg.cursor.smooth = smooth;
        }
        agent::run(home, cfg, options, message).await
    }
}

fn deliver(
    response: Response,
    destination: Option<Screenshot>,
    mode: &str,
    out: &mut Value,
) -> Result<()> {
    *out = response.info;
    out["execution"] = json!(mode);
    if let Some(bytes) = response.jpeg {
        let session = out["session"]
            .as_str()
            .context("missing capture session")?
            .to_owned();
        destination
            .context("missing screenshot destination")?
            .deliver(&session, &bytes, out)?;
    }
    Ok(())
}

async fn execute(cli: Cli, out: &mut Value) -> Result<()> {
    let home = config::home()?;
    match cli {
        Cli::Install(command) => {
            *out = command.run()?;
            Ok(())
        }
        Cli::Agent(args) => {
            *out = json!({});
            *out = args.execute(home).await?;
            Ok(())
        }
        Cli::Models => {
            let catalog = Config::read(&home)?;
            *out = json!({"default": catalog.exec.model,"agent":catalog.agent.model, "models": catalog.models});
            Ok(())
        }
        Cli::Mcp { no_cursor } => mcp::serve(home, no_cursor).await,
        Cli::Use {
            options,
            once,
            action,
        } => {
            match action[0].as_str() {
                "daemon" => {
                    resident::check_management_options(&options, once)?;
                    *out = resident::manage(&home, &action[1..]).await?;
                    return Ok(());
                }
                "connect" if action.len() == 1 => {
                    resident::check_management_options(&options, once)?;
                    resident::connect(&home).await?;
                    *out = Value::Null;
                    return Ok(());
                }
                _ => (),
            }
            let (action, destination) = Action::parse(options.input, &action)?;
            let request = Request::new(action, options)?;
            if !once && let Some(mut client) = Client::connect(&home).await? {
                let response = client.execute(request).await?;
                deliver(response, destination, "daemon", out)
            } else {
                let computer = Computer::new(home)?.with_cli_badges();
                let response = computer.execute(request).await;
                deliver(response, destination, "once", out)
            }
        }
        Cli::Exec {
            mut options,
            model,
            effort,
            vision,
            task,
        } => {
            let mut cfg = Config::read(&home)?;
            let style = std::mem::take(&mut cfg.cursor);
            let (profile, level) = cfg.select(model.as_deref(), effort.as_deref())?;
            // An accessibility task never inherits the coordinate vision
            // preference. An explicit --vision on it remains an error.
            let vision =
                vision.or_else(|| (options.input == Input::Coordinate).then_some(cfg.exec.vision));
            let req = Box::pin(exec::Request::new(
                profile,
                options.input,
                vision,
                level,
                &home,
                &task,
            ))
            .await?;
            let computer = Computer::new(home)?.with_cli_badges();
            let origin = options.resolve()?;
            let state = computer
                .begin(&options, origin, style, Some(&task), out)
                .await?;
            req.run(state, &cfg.stop, exec::StopRecipient::ExecutionModel, out)
                .await
        }
    }
}

/// Run the CLI from the process arguments. Both Cargo installation options
/// use this entry point, including when the executable starts a helper.
pub fn run_cli() {
    let mut args = env::args().skip(1);
    let entry = args.next();
    #[cfg(windows)]
    if entry.as_deref() == Some("_capture") {
        if cyberhand_computer_use::desktop::capture_helper().is_err() {
            std::process::exit(1);
        }
        return;
    }
    if entry.as_deref() == Some("_serve") {
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            // Retire idle accessibility connections with their blocking
            // threads. Screenshot workers own a separate, shorter lifetime.
            .thread_keep_alive(std::time::Duration::from_secs(2))
            .max_blocking_threads(2)
            .build()
            .map_err(anyhow::Error::from)
            .and_then(|rt| rt.block_on(resident::serve()));
        if let Err(e) = result {
            eprintln!("{e:#}");
            std::process::exit(1);
        }
        return;
    }
    if entry.as_deref() == Some("_cursor") {
        let result = args
            .next()
            .zip(args.next())
            .context("missing cursor arguments")
            .and_then(|(id, token)| cursor::helper(&id, &token));
        if let Err(err) = result {
            println!("{err:#}");
            std::process::exit(1)
        }
        return;
    }
    let mut out = json!({"cursor":false});
    let mut runtime = None;
    let result = match Cli::try_parse() {
        Ok(cli) => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(anyhow::Error::from)
            .and_then(|rt| {
                runtime.insert(rt).block_on(async {
                    tokio::select! {
                        biased;
                        _=tokio::signal::ctrl_c()=>Err(anyhow::anyhow!("interrupted")),
                        r=execute(cli, &mut out)=>r,
                    }
                })
            }),
        Err(e) if !e.use_stderr() => {
            let _ = e.print();
            return;
        }
        Err(e) => Err(anyhow::anyhow!(e.to_string())),
    };
    // Stdio is a protocol stream throughout the MCP process lifetime.
    // In particular, do not emit a CLI receipt at EOF or on interruption.
    if entry.as_deref() == Some("mcp") {
        agent::skydive::account::finish_refreshes();
        if let Err(error) = result {
            eprintln!("{error:#}");
            std::process::exit(1);
        }
        return;
    }
    if let Err(e) = &result {
        out["status"] = json!("error");
        if let Some(err) = e.downcast_ref::<agent::UnsupportedModality>() {
            out = json!(err);
            out["status"] = json!("error");
            out["error"] = json!("unsupported_modality");
            if let Some(history) = e.downcast_ref::<agent::SpeechHistoryError>() {
                out["source"] = json!("history");
                out["message"] = json!(history.to_string());
            }
        } else {
            out["error"] = json!(format!("{e:#}"))
        }
    }
    if out.is_null() {
        agent::skydive::account::finish_refreshes();
        return;
    }
    // A blocking accessibility provider may outlive its cancelled future.
    // Deliver the receipt before runtime teardown waits for those calls.
    let mut stdout = std::io::stdout().lock();
    let written = writeln!(stdout, "{out}").and_then(|()| stdout.flush());
    drop(stdout);
    // Account rotation may outlive cancellation of an exec request.
    // Flush the receipt before waiting for the private write at exit.
    agent::skydive::account::finish_refreshes();
    let failed = written.is_err() || result.is_err() || out["status"] == "error";
    if (failed || out["reason"] == "user_stop")
        && let Some(runtime) = runtime
    {
        runtime.shutdown_timeout(Duration::from_millis(100));
    }
    if failed {
        std::process::exit(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_commands() {
        assert!(matches!(
            Cli::try_parse_from(["cyberhand", "use", "--continue", "click", "500", "300"]),
            Ok(Cli::Use { options, action, once: false }) if options.resume && action == ["click", "500", "300"]
        ));
        assert!(matches!(
            Cli::try_parse_from(["cyberhand", "exec", "inspect the screen"]),
            Ok(Cli::Exec { task, .. }) if task == "inspect the screen"
        ));
        assert!(matches!(
            Cli::try_parse_from(["cyberhand", "agent", "--model", "test/main", "task"]),
            Ok(Cli::Agent(_))
        ));
        // Scripts and multi-step operations have their own reserved verb.
        for name in ["direct", "run"] {
            assert!(matches!(
                Cli::try_parse_from(["cyberhand", name, "screenshot"]),
                Err(e) if e.kind() == clap::error::ErrorKind::InvalidSubcommand
            ));
        }
    }

    #[test]
    fn model_capabilities_are_not_cli_flags() {
        assert!(Cli::try_parse_from(["cyberhand", "use", "--skydive", "click", "0", "0"]).is_err());
        for flag in ["--skydive", "--no-skydive", "--supports-skydive"] {
            assert!(Cli::try_parse_from(["cyberhand", "exec", flag, "test"]).is_err());
        }
    }
}
