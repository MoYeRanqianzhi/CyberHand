//! Write one JSON result per desktop request, including each request on
//! a persistent connection. CLI diagnostics never enter the event log.
use crate::{
    agent,
    config::{self, Config, Input, Vision},
    exec,
};
use anyhow::{Context, Result, ensure};
use clap::Parser;
use cyberhand_computer_use::{
    Action, Computer, Options, Request, Response, annotation, cursor, ipc::Client,
    screenshot::Screenshot,
};
mod agent_input;
mod browser_driver;
mod browser_server;
mod mcp;
pub(crate) mod resident;
mod run;
mod show_report;
mod testing;
pub(crate) use testing::{page_modules, run_modules};
mod trace;
mod viewer;
pub(crate) use resident::start as start_desktop;
use serde_json::{Value, json};
use std::{
    env,
    io::{Read, Write},
    time::Duration,
};

#[derive(Parser)]
#[command(name = "cyberhand", version, about)]
enum Cli {
    #[command(flatten)]
    Install(crate::install::Command),
    #[command(flatten)]
    PageTools(crate::browser::tools::Command),
    /// List configured models, modalities, reasoning levels and speed tiers offline.
    Models,
    /// Run JavaScript with optional desktop delegation to the execution model.
    #[command(after_help = run::HELP)]
    Run(run::Args),
    /// Run JavaScript or TypeScript tests with isolated browser fixtures.
    Test(Box<testing::Args>),
    /// Serve project discovery and test execution to an editor over loopback.
    TestServer(testing::server::Flags),
    /// Clear transient test caches without touching reports or baselines.
    ClearCache {
        #[arg(short, long)]
        config: Option<std::path::PathBuf>,
    },
    /// Prepare repository roles and a seed test for an agent client.
    InitAgents(testing::init::Agents),
    /// Install the bundled CLI and test guide in this project.
    InitSkills(testing::init::Skills),
    /// Serve test planning, generation and live failure inspection over MCP.
    RunTestMcpServer {
        #[command(flatten)]
        flags: testing::mcp::Flags,
        #[command(flatten)]
        transport: mcp::Transport,
    },
    /// Combine test report archives without launching browsers or tests.
    MergeReports(testing::merge::Args),
    /// Inspect a local or Playwright trace without starting a test.
    Trace(trace::Args),
    /// Inspect an archived or live trace on a private interactive timeline.
    ShowTrace(trace::Show),
    /// Show a test report directory, HTML file or ZIP on loopback.
    ShowReport(show_report::Args),
    /// Serve a trusted local Playwright SDK over binary stdin and stdout.
    RunDriver {
        /// Reserve the Android devices listed in a trusted browser preset.
        #[arg(long)]
        android_preset: Option<String>,
    },
    /// Serve Playwright clients on loopback with one process per connection.
    RunServer(browser_server::Run),
    /// Launch one browser and serve private Playwright contexts on loopback.
    LaunchServer(browser_server::Launch),
    /// Operate a named browser, isolated context or approved extension tab.
    #[command(visible_alias = "cli", after_help = crate::browser::command::HELP)]
    Browser(crate::browser::command::Args),
    /// Serve desktop observations on stdio. Browser control and HTTP transport are opt-in.
    #[command(
        after_help = "Configure a trusted host to start the executable with args [\"mcp\"].
The screenshot tool returns JPEG image content to that call. No screenshot
files are written. The host may store or transmit the returned images.
Use the returned session UUID to select a desktop task explicitly."
    )]
    Mcp {
        #[command(flatten)]
        transport: mcp::Transport,
        #[command(flatten)]
        web: Box<crate::browser::mcp::Options>,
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
Windows, macOS and X11 stop on two Esc taps within 400 ms by default (stop.keys and stop.interval_ms).
On Wayland use Ctrl+C or stop sharing in the desktop portal. There is no global Esc listener.
A user_stop handoff ends desktop control before any text-only closing report."#)]
    Exec {
        #[command(flatten)]
        options: Options,
        /// Select a model profile from the configuration file.
        #[arg(long)]
        model: Option<String>,
        /// Choose a level from cyberhand models. Use none to disable reasoning when supported.
        #[arg(long)]
        effort: Option<String>,
        /// Select a declared service tier for this task. Premium tiers may cost more.
        #[arg(long)]
        speed: Option<String>,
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
  cyberhand use annotate arrow 100 100 300 220 --layer guide
  cyberhand use --continue annotate undo
  cyberhand use annotate --help

Local service (optional)
  cyberhand use daemon start|status|stop
  cyberhand use connect      One JSON array of action arguments per line
                            A visible cursor stays between actions until hidden or disconnected.
                            A stop sends one final receipt even while waiting for input.
  By default, use connects to an existing service or runs once locally.
  Annotations start the service on demand to keep drawings visible between calls.
  On Windows, macOS and X11 tap Esc twice within 400 ms by default (stop.keys and stop.interval_ms).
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
    /// Choose a declared reasoning level. Use none to disable reasoning outside persistent mode.
    #[arg(long)]
    effort: Option<String>,
    /// Select a declared service tier independently of reasoning effort.
    #[arg(long)]
    speed: Option<String>,
    /// Encourage parallel work without changing effort. Use --ultrahand=false to opt out.
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "true")]
    ultrahand: Option<bool>,
    /// Use persistent reasoning on a supported Responses model. Use --persistent=false to opt out.
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "true")]
    persistent: Option<bool>,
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
            speed: self.speed,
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
        if let Some(enabled) = self.ultrahand {
            cfg.agent.ultrahand = enabled;
        }
        if let Some(enabled) = self.persistent {
            // Switching away from a capable profile suspends a saved
            // preference. An explicit request deserves a visible error.
            let profile = options.model.as_ref().unwrap_or(&cfg.agent.model);
            anyhow::ensure!(
                !enabled
                    || cfg
                        .models
                        .get(profile)
                        .is_some_and(|m| m.supports_persistent),
                "persistent mode is unavailable for {profile}. Choose a supported model with cyberhand models"
            );
            cfg.agent.persistent = enabled;
        }
        if let Some(smooth) = self.smooth_pointer {
            cfg.cursor.smooth = smooth;
        }
        agent::run_cli(home, cfg, options, message).await
    }
}

const ANNOTATIONS: &str = r#"cyberhand use [--session UUID | --continue] [--display ID] annotate OPERATION

Draw in physical desktop pixels. With --display use pixels local to that display.
Keep each mark on one display. New layers appear on top. Nothing takes input focus.
  arrow|line|rect|ellipse|highlight|spotlight X1 Y1 X2 Y2
  path|polygon|laser|erase X1 Y1 X2 Y2 ...     erase also accepts one point
  text|badge X Y --text TEXT [--size PIXELS]  position is the top left
  image FILE X Y [--scale FACTOR]             PNG or JPEG, 8 MiB per batch
  batch JSON | batch -                       array of edits, - reads stdin
  Options: --layer NAME (default main), --color #RRGGBB, --width PIXELS,
           --fill for rect, ellipse or polygon, --duration-ms MS for timed ink.
           A laser lasts 100..10000 ms (default 1200) and never enters history.

Reuse the returned session with --session or --continue to edit its drawing.
  list                         layers and stroke IDs, points local to each display
  create|hide|show|raise|lower|remove-layer LAYER
  move DX DY --id ID [--id ID ...] | --layer LAYER
  copy DX DY --id ID [--id ID ...] | --layer LAYER  [--to-layer NEW]
  delete ID                    replace a stroke by drawing again with --id ID
  clear [LAYER]                clear a layer or the current isolation
  undo | redo | stash | restore

Across all sessions on this desktop service, omit --session, --display and --once:
  overview                     isolation IDs, layer names, counts and recovery status
  stash-all | restore-all      withdraw all or restore only empty isolations

The local desktop service retains drawings and history only in memory.
The stop shortcut withdraws all drawings and saves permanent strokes for explicit
restore. Stopping the service releases everything. Use --once for timed marks only.
Example: cyberhand use annotate batch '[{"type":"line","points":[[10,20],[30,40]]}]'"#;

// Keep file access in the invoking process. In particular, a service may
// be running with a different working directory and no caller environment.
fn parse_action(input: Input, args: &[String]) -> Result<(Action, Option<Screenshot>)> {
    if let [op, kind, file, geometry @ ..] = args
        && input == Input::Coordinate
        && op == "annotate"
        && kind == "image"
    {
        let words = std::iter::once(kind)
            .chain(geometry)
            .cloned()
            .collect::<Vec<_>>();
        let mut edits = annotation::parse(&words)?;
        let path = std::path::Path::new(file);
        ensure!(path.is_file(), "expected a PNG or JPEG file");
        edits[0].data = Some(annotation::Picture::read(std::fs::File::open(path)?)?);
        return Ok((Action::Annotate(edits), None));
    }
    Action::parse(input, args)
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
        Cli::Mcp {
            no_cursor,
            web,
            transport,
        } => Box::pin(mcp::serve(home, no_cursor, *web, transport)).await,
        Cli::RunTestMcpServer { flags, transport } => {
            Box::pin(mcp::serve_tests(home, flags, transport)).await
        }
        Cli::Run(args) => args.execute(home, out).await,
        Cli::Test(args) => args.execute(home, out).await,
        Cli::TestServer(flags) => Box::pin(flags.execute(home)).await,
        Cli::ClearCache { config } => {
            *out = testing::server::clear_cache(config)?;
            Ok(())
        }
        Cli::InitAgents(args) => {
            *out = Box::pin(args.execute(home)).await?;
            Ok(())
        }
        Cli::InitSkills(args) => {
            *out = args.execute()?;
            Ok(())
        }
        Cli::MergeReports(args) => args.execute(home, out).await,
        Cli::ShowTrace(args) => {
            *out = json!({});
            *out = Box::pin(args.execute()).await?;
            Ok(())
        }
        Cli::ShowReport(args) => {
            *out = json!({});
            *out = args.execute(home).await?;
            Ok(())
        }
        Cli::Trace(args) => {
            *out = json!({});
            *out = args.execute(home).await?;
            Ok(())
        }
        Cli::RunDriver { android_preset } => {
            Box::pin(browser_driver::serve(&home, android_preset.as_deref())).await
        }
        Cli::RunServer(args) => Box::pin(args.execute(home)).await,
        Cli::LaunchServer(args) => Box::pin(args.execute(home)).await,
        Cli::PageTools(command) => {
            *out = json!({});
            *out = Box::pin(command.execute(&home)).await?;
            Ok(())
        }
        Cli::Browser(args) => {
            *out = json!({});
            *out = args.execute(home).await?;
            Ok(())
        }
        Cli::Use {
            options,
            once,
            mut action,
        } => {
            if action == ["annotate", "--help"] || action == ["annotate"] {
                println!("{ANNOTATIONS}");
                *out = Value::Null;
                return Ok(());
            }
            if action[0] == "annotate"
                && let Some(op) = annotation::Management::parse(&action[1..])
            {
                resident::check_management_options(&options, once)?;
                // Looking for a lost session ID must not start a daemon,
                // create a session or advance the --continue index.
                if let Some(mut client) = Client::connect(&home).await? {
                    return deliver(client.manage_annotations(op).await?, None, "daemon", out);
                }
                let data = match op {
                    annotation::Management::Overview => json!({"isolations":[]}),
                    annotation::Management::StashAll => json!({"stashed":0,"visible":false}),
                    annotation::Management::RestoreAll => {
                        anyhow::bail!("no running desktop service with saved drawings")
                    }
                };
                *out = json!({"status":"ok","cursor":false,"running":false,"data":data});
                return Ok(());
            }
            if action == ["annotate", "batch", "-"] {
                let mut data = String::new();
                // Leave space for Base64 pictures and JSON. The service
                // checks binary payloads and geometry independently.
                const LIMIT: u64 = 12 * 1024 * 1024;
                std::io::stdin()
                    .lock()
                    .take(LIMIT + 1)
                    .read_to_string(&mut data)?;
                ensure!(
                    data.len() as u64 <= LIMIT,
                    "annotation batch exceeds 12 MiB"
                );
                action[2] = data.trim_start_matches('\u{feff}').to_owned();
            }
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
            let (action, destination) = parse_action(options.input, &action)?;
            let request = Request::new(action, options)?;
            let mut lifetime = None;
            let client = if let Action::Annotate(edits) = &request.action {
                ensure!(
                    (1..=256).contains(&edits.len()),
                    "expected 1..256 annotation edits"
                );
                if once {
                    let mut ms = 0;
                    for edit in edits {
                        let duration = edit.duration_ms.or_else(|| (edit.kind == annotation::Kind::Laser).then_some(1200))
                            .context("--once annotations need --duration-ms or laser. Omit --once to retain a drawing.")?;
                        ms = ms.max(duration);
                    }
                    lifetime = Some(Duration::from_millis(ms.into()));
                    None
                } else {
                    Some(resident::start(&home).await?)
                }
            } else if once {
                None
            } else {
                Client::connect(&home).await?
            };
            if let Some(mut client) = client {
                let response = client.execute(request).await?;
                deliver(response, destination, "daemon", out)
            } else {
                let computer = Computer::new(home)?.with_cli_badges();
                let pending = lifetime
                    .map(|duration| {
                        computer
                            .annotations()
                            .stop_events()
                            .map(|events| (duration, events))
                    })
                    .transpose()?;
                let mut response = computer.execute(request).await;
                if let Some((duration, mut events)) = pending
                    && response.info["status"] == "ok"
                {
                    // Keep the native window alive without polling. Ctrl+C
                    // drops the whole controller through the outer select.
                    tokio::select! {
                        biased;
                        stop = events.changed() => {
                            stop?;
                            response.info["status"] = json!("handoff");
                            response.info["reason"] = json!("user_stop");
                            response.info["message"] = json!(cyberhand_computer_use::desktop::Takeover.to_string());
                        }
                        _ = tokio::time::sleep(duration) => {}
                    }
                    response.info["data"]["visible"] = json!(false);
                }
                deliver(response, destination, "once", out)
            }
        }
        Cli::Exec {
            mut options,
            model,
            effort,
            speed,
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
            let req = exec::Request::new(profile, options.input, vision, level, &home, &task)?
                .with_speed(cfg.exec_speed(model.as_deref(), speed.as_deref()))?;
            let computer = Computer::new(home)?
                .with_cli_badges()
                .with_annotation_service();
            let origin = options.resolve()?;
            // Match the standalone execution loop's English activity from
            // the first frame, including its native gesture fallback.
            use cyberhand_computer_use::cursor::{Labels, Language};
            let state = computer
                .begin_labeled(
                    &options,
                    origin,
                    style,
                    Some(&task),
                    Labels::new(Language::English),
                    out,
                )
                .await?;
            req.run(state, &cfg.stop, exec::StopRecipient::ExecutionModel, out)
                .await
        }
    }
}

/// Run the CLI from the process arguments. Both Cargo installation options
/// use this entry point, including when the executable starts a helper.
pub fn run_cli() {
    // AppKit only draws panels on the main thread. Keep the asynchronous
    // CLI and blocking cursor acknowledgements off that thread on Darwin.
    #[cfg(target_os = "macos")]
    cyberhand_computer_use::desktop::run_with_appkit(dispatch_cli);
    #[cfg(not(target_os = "macos"))]
    dispatch_cli();
}

fn dispatch_cli() {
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
            .and_then(|rt| {
                if env::var_os("CYBERHAND_BROWSER_SERVICE").as_deref()
                    == Some(std::ffi::OsStr::new("1"))
                {
                    rt.block_on(crate::browser::ipc::serve())
                } else {
                    rt.block_on(resident::serve())
                }
            });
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
    // Foreground protocol servers own the interrupt while draining sessions.
    let protocol = matches!(
        entry.as_deref(),
        Some(
            "mcp"
                | "run-test-mcp-server"
                | "test-server"
                | "run-server"
                | "launch-server"
                | "run-driver"
        )
    );
    let parsed = if entry.as_deref() == Some("mcp") {
        Cli::try_parse_from(crate::browser::mcp::environment::arguments())
    } else {
        Cli::try_parse()
    };
    // An interactive page command owns Ctrl+C so its recorder and
    // optional archives can be flushed before the process exits.
    let foreground = matches!(&parsed, Ok(Cli::PageTools(cmd)) if cmd.interactive());
    let result = match parsed {
        Ok(cli) => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(anyhow::Error::from)
            .and_then(|rt| {
                runtime.insert(rt).block_on(async {
                    tokio::select! {
                        biased;
                        _=tokio::signal::ctrl_c(), if !protocol && !foreground=>Err(anyhow::anyhow!("interrupted")),
                        r=Box::pin(execute(cli, &mut out))=>r,
                    }
                })
            }),
        Err(e) if !e.use_stderr() => {
            let _ = e.print();
            return;
        }
        Err(e) => Err(anyhow::anyhow!(e.to_string())),
    };
    // Stdio is a protocol stream throughout a server's lifetime.
    // In particular, do not emit a CLI receipt at EOF or on interruption.
    if protocol {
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
        return;
    }
    // A blocking accessibility provider may outlive its cancelled future.
    // Deliver the receipt before runtime teardown waits for those calls.
    let mut stdout = std::io::stdout().lock();
    let written = writeln!(stdout, "{out}").and_then(|()| stdout.flush());
    drop(stdout);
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
        assert!(matches!(
            Cli::try_parse_from(["cyberhand", "run", "return args"]),
            Ok(Cli::Run(_))
        ));
        assert!(Cli::try_parse_from(["cyberhand", "run"]).is_err());
        assert!(Cli::try_parse_from(["cyberhand", "run", "--file", "-", "return 0"]).is_err());
        assert!(Cli::try_parse_from(["cyberhand", "direct", "screenshot"]).is_err());
    }

    #[test]
    fn model_capabilities_are_not_cli_flags() {
        assert!(Cli::try_parse_from(["cyberhand", "use", "--skydive", "click", "0", "0"]).is_err());
        for flag in ["--skydive", "--no-skydive", "--supports-skydive"] {
            assert!(Cli::try_parse_from(["cyberhand", "exec", flag, "test"]).is_err());
        }
    }
}
