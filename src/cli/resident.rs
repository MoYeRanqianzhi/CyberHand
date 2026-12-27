//! CLI lifecycle and the line-oriented bridge for persistent callers. The
//! desktop service lives in `cyberhand-computer-use` and never parses shell text.
use super::{Cli, deliver};
use anyhow::{Context, Result, bail, ensure};
use clap::{CommandFactory, FromArgMatches};
use cyberhand_computer_use::{
    Options, Request, config,
    ipc::{Client, MAX_REQUEST, Next, Server},
    screenshot::Screenshot,
};
use serde_json::{Value, json};
use std::{
    env,
    io::{self, BufRead, Read, Write},
    path::Path,
    process::Command,
    time::Duration,
};
use tokio::time::{Instant, sleep};

pub(crate) fn launch(
    home: &Path,
    browser: bool,
) -> Result<impl FnMut() -> io::Result<Option<String>>> {
    let mut command = Command::new(env::current_exe()?);
    // A long-lived process must not inherit the invoking agent's credentials,
    // session selectors, working directory, or terminal input/output handles.
    command.env_clear().env("CYBERHAND_HOME", home);
    if browser {
        command.env("CYBERHAND_BROWSER_SERVICE", "1");
        for name in ["ProgramFiles", "ProgramFiles(x86)", "ProgramData"] {
            if let Some(value) = env::var_os(name) {
                command.env(name, value);
            }
        }
    }
    for name in [
        "HOME",
        "PATH",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "SystemRoot",
        "TEMP",
        "TMP",
        "TMPDIR",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "XDG_RUNTIME_DIR",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "XDG_SESSION_TYPE",
        "WAYLAND_DISPLAY",
        "DISPLAY",
        "XAUTHORITY",
        "DBUS_SESSION_BUS_ADDRESS",
        "AT_SPI_BUS_ADDRESS",
    ] {
        if let Some(value) = env::var_os(name) {
            command.env(name, value);
        }
    }
    spawn_service(command).context(if browser {
        "cannot start browser service"
    } else {
        "cannot start desktop service"
    })
}

#[cfg(target_os = "linux")]
fn spawn_service(mut command: Command) -> Result<impl FnMut() -> io::Result<Option<String>>> {
    use std::{os::unix::process::CommandExt, process::Stdio};
    command
        .arg("_serve")
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: setsid is async-signal-safe and does not allocate. Do not
    // retain the SSH/terminal session that happened to launch the service.
    unsafe {
        command.pre_exec(|| rustix::process::setsid().map(|_| ()).map_err(Into::into));
    }
    let mut child = command.spawn()?;
    Ok(move || Ok(child.try_wait()?.map(|s| s.to_string())))
}

#[cfg(windows)]
fn spawn_service(command: Command) -> Result<impl FnMut() -> io::Result<Option<String>>> {
    use std::os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    };
    use windows_sys::Win32::{Foundation::STILL_ACTIVE, System::Threading::*};

    // Redirecting stdio alone still inherits the original pipe handles of
    // a parent that captures the CLI's output. CreateProcessW can forbid
    // *all* inheritance, including any unrelated file handles of that parent.
    let wide = |v: &std::ffi::OsStr| v.encode_wide().chain([0]).collect::<Vec<_>>();
    let exe = wide(command.get_program());
    let system = wide(&env::var_os("SystemRoot").context("missing Windows system directory")?);
    let mut args = wide("cyberhand _serve".as_ref());
    let mut environment = Vec::new();
    for (key, value) in command.get_envs() {
        if let Some(value) = value {
            environment.extend(
                key.encode_wide()
                    .chain([b'=' as u16])
                    .chain(value.encode_wide())
                    .chain([0]),
            );
        }
    }
    environment.push(0);
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut process = PROCESS_INFORMATION::default();
    // SAFETY: the executable is an absolute OS path. The fixed argument
    // buffer is writable, the environment is double-NUL terminated, and
    // both returned handles are taken into ownership on success.
    let child = unsafe {
        if CreateProcessW(
            exe.as_ptr(),
            args.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            // The service has no console or stdio. A hidden console still
            // starts a host process and holds its resources until shutdown.
            DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_UNICODE_ENVIRONMENT,
            environment.as_ptr().cast(),
            system.as_ptr(),
            &startup,
            &mut process,
        ) == 0
        {
            return Err(io::Error::last_os_error().into());
        }
        drop(OwnedHandle::from_raw_handle(process.hThread));
        OwnedHandle::from_raw_handle(process.hProcess)
    };
    Ok(move || {
        let mut code = 0;
        // SAFETY: the process handle is owned until the readiness check ends.
        if unsafe { GetExitCodeProcess(child.as_raw_handle(), &mut code) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((code != STILL_ACTIVE as u32).then(|| code.to_string()))
    })
}

pub async fn manage(home: &Path, args: &[String]) -> Result<Value> {
    let [verb] = args else {
        bail!("expected 'use daemon start|status|stop'")
    };
    ensure!(
        matches!(verb.as_str(), "start" | "status" | "stop"),
        "expected 'use daemon start|status|stop'"
    );
    let mut client = if verb == "start" {
        Some(start(home).await?)
    } else {
        Client::connect(home).await?
    };
    if verb == "stop"
        && let Some(active) = client.take()
    {
        active.stop().await?;
    }
    let mut info =
        json!({"status":"ok","running":client.is_some(),"pid":client.as_ref().map(Client::pid)});
    if let Some(active) = client
        && let Err(error) = active.check_compatibility()
    {
        info["warning"] = json!(error.to_string());
    }
    Ok(info)
}

// A persistent overlay must retain its native owner after the submitting
// command exits. All other desktop actions keep their usual one-shot path.
pub(crate) async fn start(home: &Path) -> Result<Client> {
    let mut client = Client::connect(home).await?;
    if client.is_none() {
        let mut exit_status = launch(home, false)?;
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut backoff = Duration::from_millis(5);
        loop {
            // A successful authenticated handshake is the only readiness
            // signal. Two simultaneous starts converge on the first binder.
            client = Client::connect(home).await?;
            if client.is_some() {
                break;
            }
            if let Some(status) = exit_status()? {
                bail!("desktop service exited during startup ({status})");
            }
            ensure!(
                Instant::now() < deadline,
                "desktop service startup timed out"
            );
            sleep(backoff).await;
            backoff = (backoff * 2).min(Duration::from_millis(100));
        }
    }
    let client = client.context("desktop service failed to start")?;
    client.check_compatibility()?;
    Ok(client)
}

pub async fn serve() -> Result<()> {
    let home = config::home()?;
    let listener = Server::bind(&home)?;
    #[cfg(target_os = "linux")]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            _ = term.recv() => Ok(()),
            _ = tokio::signal::ctrl_c() => Ok(()),
            result = listener.serve() => result,
        }
    }
    #[cfg(windows)]
    {
        listener.with_cli_capture().serve().await
    }
}

// Read on a separate thread so Ctrl+C can drop a pending IPC request without
// waiting for another line. At most one additional bounded line can be queued.
pub(super) fn input() -> Result<tokio::sync::mpsc::Receiver<Result<Vec<u8>>>> {
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    std::thread::Builder::new()
        .name("cyberhand-input".into())
        .spawn(move || {
            let mut reader = io::stdin().lock();
            loop {
                let mut line = Vec::new();
                match reader
                    .by_ref()
                    .take(MAX_REQUEST as u64 + 1)
                    .read_until(b'\n', &mut line)
                {
                    Ok(0) => break,
                    Ok(n) => {
                        // Discard the rest of an oversized line without growing
                        // the buffer or interpreting a suffix as another action.
                        if n > MAX_REQUEST
                            && !line.ends_with(b"\n")
                            && let Err(e) = reader.skip_until(b'\n')
                        {
                            let _ = tx.blocking_send(Err(e.into()));
                            break;
                        }
                        if tx.blocking_send(Ok(line)).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = tx.blocking_send(Err(e.into()));
                        break;
                    }
                }
            }
        })?;
    Ok(rx)
}

fn parse_line(parser: &mut clap::Command, line: &[u8]) -> Result<(Request, Option<Screenshot>)> {
    ensure!(line.len() <= MAX_REQUEST, "input line too long");
    // An array is argv after "use". There is no interpolation, batching,
    // service management or access to model commands on this channel.
    let args: Vec<String> =
        serde_json::from_slice(line).context("expected a JSON array of strings")?;
    let prefix = ["cyberhand".to_owned(), "use".to_owned()];
    let mut matches = parser.try_get_matches_from_mut(prefix.into_iter().chain(args))?;
    let cli = Cli::from_arg_matches_mut(&mut matches)?;
    let Cli::Use {
        options,
        action,
        once: false,
    } = cli
    else {
        bail!("expected one desktop action")
    };
    let (op, destination) = super::parse_action(options.input, &action)?;
    Ok((Request::new(op, options)?, destination))
}

pub async fn connect(home: &Path) -> Result<()> {
    let mut client = Client::connect(home)
        .await?
        .context("start the desktop service with 'cyberhand use daemon start'")?;
    client.keep_cursor().await?;
    let mut lines = input()?;
    // Build the grammar once per connection. Each parse still owns fresh
    // matches, including defaults, selectors and screenshot destinations.
    let mut parser = Cli::command();
    loop {
        let mut out = json!({"cursor":false});
        let result = match client.next(lines.recv()).await? {
            Next::Input(None) => break,
            Next::End(response) => deliver(response, None, "daemon", &mut out),
            Next::Input(Some(line)) => match parse_line(&mut parser, &line?) {
                Ok((request, destination)) => match client.execute(request).await {
                    Ok(response) => deliver(response, destination, "daemon", &mut out),
                    // A local serialization limit cannot have delivered an action.
                    // A transport error ends the bridge with no attempt at replay.
                    Err(e) if client.can_execute() => Err(e),
                    Err(e) => return Err(e),
                },
                Err(e) => Err(e),
            },
        };
        if let Err(e) = result {
            out["status"] = json!("error");
            out["error"] = json!(format!("{e:#}"));
        }
        let mut stdout = io::stdout().lock();
        writeln!(stdout, "{out}")?;
        stdout.flush()?;
        // The reader may already have buffered another line. Return the
        // stop receipt before closing stdout and discard all unread input.
        if !client.can_execute() {
            break;
        }
    }
    Ok(())
}

pub fn check_management_options(options: &Options, once: bool) -> Result<()> {
    ensure!(
        !once && *options == Options::default(),
        "pass desktop options with an action, not a service command"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cyberhand_computer_use::Action;

    #[test]
    fn bridge_reuses_the_grammar_without_retaining_request_options() -> Result<()> {
        let mut parser = Cli::command();
        let (first, dest) = parse_line(
            &mut parser,
            br#"["--continue","--display","screen","--no-cursor","screenshot","--base64"]"#,
        )?;
        assert!(first.options.resume && first.options.no_cursor && dest.is_some());
        for invalid in [
            br#"["--invalid"]"#.as_slice(),
            br#"["--once","pointer"]"#,
            br#"["--continue","--session","id","pointer"]"#,
            br#"["--help"]"#,
        ] {
            assert!(parse_line(&mut parser, invalid).is_err());
        }
        let (next, dest) = parse_line(&mut parser, br#"["pointer"]"#)?;
        assert!(matches!(next.action, Action::Pointer) && dest.is_none());
        assert!(!next.options.resume && !next.options.no_cursor && next.options.display.is_none());
        Ok(())
    }
}
