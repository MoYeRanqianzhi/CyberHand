//! A shell command owns its process tree as well as both output streams.
//! Cancelling the future must also stop children still holding an output
//! pipe after the shell itself has already exited.
use super::{Output, files::workspace};
use crate::config::{Agent, ShellProgram};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    env,
    num::NonZeroU32,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    time::{Instant, timeout_at},
};

pub(super) const DEFAULT_SECONDS: u32 = 60;

/// Resolve without running discovery commands. Only auto may choose a
/// different interpreter, and only before any script could have run.
/// The path itself is the stable contract with the model and its workers.
pub(super) fn resolve(agent: &Agent) -> Result<Option<PathBuf>> {
    if !agent.shell {
        return Ok(None);
    }
    let program = &agent.shell_program;
    let path = match program {
        ShellProgram::Path(path) => {
            ensure!(available(path), "agent.shell_program is not an executable file: {}", path.display());
            path.clone()
        }
        _ => platform::find(program).with_context(|| {
            format!("agent.shell_program {program:?} is unavailable. Select an installed shell or disable the shell tool.")
        })?,
    };
    Ok(Some(path))
}

fn available(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(windows)]
    {
        // Retain the public name of a Windows app execution alias. Its
        // canonical package path can differ from the launchable name.
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            && path.is_file()
    }
}

fn search_path(name: &str) -> impl Iterator<Item = PathBuf> + '_ {
    // Empty and relative PATH entries would let a file in the launch
    // directory silently determine which program receives a model script.
    env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| env::split_paths(&paths).collect::<Vec<_>>())
        .filter(|dir| dir.is_absolute())
        .map(move |dir| dir.join(name))
        .filter(|path| available(path))
}

fn command(program: &Path, script: &str) -> Command {
    let mut cmd = Command::new(program);
    platform::prepare(&mut cmd);
    // Identify the command-line grammar from the selected executable,
    // including explicit paths. Never interpolate a working directory or
    // other host data into the model's script.
    let name = program.file_stem().unwrap_or_default();
    if name.eq_ignore_ascii_case("pwsh") || name.eq_ignore_ascii_case("powershell") {
        cmd.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            script,
        ]);
        return cmd;
    }
    #[cfg(windows)]
    if name.eq_ignore_ascii_case("cmd") {
        // cmd parses the rest of the command line after /c as one script.
        // /s strips the outer quotes, preserving the script's own quotes
        // and redirections. /d avoids running unrelated AutoRun commands.
        cmd.args(["/d", "/s", "/c"])
            .raw_arg(format!("\"{script}\""));
        return cmd;
    }
    cmd.args(["-c", script]);
    cmd
}

pub(crate) use platform::Group as CommandGroup;

/// A CLI-authorized development server uses the system command grammar.
/// No agent shell setting, script variable or working-directory lookup
/// selects the interpreter. Attach its group immediately after spawn.
pub(crate) fn service_command(script: &str) -> Result<Command> {
    #[cfg(windows)]
    let shell = ShellProgram::Cmd;
    #[cfg(unix)]
    let shell = ShellProgram::Sh;
    let program = platform::find(&shell).context("missing system command interpreter")?;
    Ok(command(&program, script))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    command: String,
    #[serde(default = "default_timeout")]
    timeout_s: NonZeroU32,
}

fn default_timeout() -> NonZeroU32 {
    NonZeroU32::new(DEFAULT_SECONDS).unwrap()
}

/// Launch before issuing a running receipt. Startup errors are synchronous
/// and the same wall-clock budget covers foreground and background work.
pub(super) fn start(
    program: &Path,
    root: &Path,
    harness: bool,
    args: Value,
) -> Result<impl Future<Output = Result<Output>> + use<>> {
    let args: Args = serde_json::from_value(args).context(
        "Supply command as a string. Optional fields are background (boolean) and timeout_s (integer 1 to 4294967295)."
    )?;
    ensure!(
        !args.command.trim().is_empty(),
        "Supply a nonempty shell command."
    );
    let dir = workspace(root)?;
    let seconds = args.timeout_s.get();
    let deadline = Instant::now() + Duration::from_secs(seconds.into());
    let mut command = command(program, &args.command);
    // A shortcut launch need not inherit a PATH containing the app. Use
    // the actual executable as a separate environment value, never script
    // interpolation or a persistent change to the user's shell profile.
    if harness {
        command.env("CYBERHAND_HARNESS_EXE", std::env::current_exe()?);
    }
    command
        .current_dir(dir)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Tool receipts render the outer error. Include the OS detail there
    // to distinguish a missing executable, a policy denial and a job error
    // without echoing a potentially private command line.
    let child = command.spawn().map_err(|e| {
        let code = e
            .raw_os_error()
            .map(|n| format!(", OS code {n}"))
            .unwrap_or_default();
        anyhow::anyhow!(
            "Shell did not start ({:?}{code}). Check the interpreter and execution permissions.",
            e.kind()
        )
    })?;
    let group = platform::Group::attach(&child).map_err(|e| {
        anyhow::anyhow!(
            "Cannot track the shell process tree. Check for partial effects. {}",
            super::tools::problem(&e)
        )
    })?;
    Ok(async move {
        let mut out = Captured::default();
        let mut err = Captured::default();
        let mut data = match capture(child, group, deadline, &mut out, &mut err).await? {
            Some(status) => {
                let mut data = json!({"status":"done","exit_code":status.code()});
                if !status.success() {
                    data["status"] = json!("failed");
                    data["error"] = json!(format!("Shell command failed ({status})"));
                }
                data
            }
            None => json!({
                "status":"timeout","timeout_s":seconds,
                "error":"Shell timed out. Check partial output and effects before using a larger timeout_s."
            }),
        };
        if out.truncated || err.truncated {
            data["truncated"] = json!(true);
        }
        // These streams are returned to the model only. The durable
        // receipt keeps the outcome and exit code, never process output.
        data["stdout"] = Value::String(out.text());
        data["stderr"] = Value::String(err.text());
        Ok(Output::data(data))
    })
}

/// Stop the process tree at the original deadline. A timeout is still a
/// timeout if the OS delivers the last output bytes during cleanup.
async fn capture(
    mut child: tokio::process::Child,
    group: platform::Group,
    deadline: Instant,
    out: &mut Captured,
    err: &mut Captured,
) -> Result<Option<std::process::ExitStatus>> {
    // Keep the leader unreaped while its pipes are open so an unrelated
    // Unix process cannot reuse its process group number.
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let pipes = async { tokio::try_join!(out.collect(stdout), err.collect(stderr)) };
    tokio::pin!(pipes);
    let Ok(result) = timeout_at(deadline, &mut pipes).await else {
        // On Windows Tokio may have a blocking read queued for either pipe
        // even after the child has written both. Retain those same readers
        // across termination. Never give the command extra execution time
        // or wait indefinitely for an inherited handle to close.
        drop(group);
        drop(child);
        let _ = tokio::time::timeout(Duration::from_millis(250), pipes).await;
        return Ok(None);
    };
    result.context("Shell output was interrupted. Check for partial effects before retrying.")?;
    // A command can close both streams early and keep running. Waiting for
    // its exit spends only the time remaining from the original budget.
    let Ok(status) = timeout_at(deadline, child.wait()).await else {
        drop(group);
        return Ok(None);
    };
    let status = status
        .context("Shell exit status unavailable. Check for partial effects before retrying.")?;
    group.finished();
    Ok(Some(status))
}

// A build log often starts with the selected target and ends with the
// actual diagnostic. Bound retained memory but always drain both pipes,
// otherwise a verbose process could deadlock on a full output buffer.
#[derive(Default)]
struct Captured {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    truncated: bool,
}

impl Captured {
    const HALF: usize = 8 << 10;

    fn push(&mut self, bytes: &[u8]) {
        let keep = bytes.len().min(Self::HALF - self.head.len());
        self.head.extend_from_slice(&bytes[..keep]);
        let rest = &bytes[keep..];
        let excess = (self.tail.len() + rest.len()).saturating_sub(Self::HALF);
        let remove = excess.min(self.tail.len());
        self.truncated |= excess != 0;
        self.tail.drain(..remove);
        self.tail.extend(&rest[excess - remove..]);
    }

    async fn collect(&mut self, mut reader: impl AsyncRead + Unpin) -> Result<()> {
        let mut buf = [0u8; 4096];
        loop {
            let n = reader.read(&mut buf).await?;
            if n == 0 {
                return Ok(());
            }
            self.push(&buf[..n]);
        }
    }

    fn text(mut self) -> String {
        if self.truncated {
            // Only the two exposed edges can split UTF-8. Keep exact bytes
            // when the stream fits, including a code point across the split.
            const GAP: &[u8] = b"\n... output omitted ...\n";
            self.head.truncate(Self::HALF - GAP.len());
            if let Err(error) = std::str::from_utf8(&self.head)
                && error.error_len().is_none()
            {
                self.head.truncate(error.valid_up_to());
            }
            while self.tail.front().is_some_and(|b| b & 0xc0 == 0x80) {
                self.tail.pop_front();
            }
            self.head.extend_from_slice(GAP);
        }
        self.head.extend(self.tail);
        String::from_utf8_lossy(&self.head).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn timeout_keeps_both_pipes_when_windows_reads_are_still_queued() -> Result<()> {
        // Tokio schedules Windows pipe reads on its blocking pool. Occupy
        // the sole reader until the deadline, so even a fast machine sees
        // the race between a timeout and delivery of already written bytes.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()?;
        runtime.block_on(async {
            let shell = platform::find(&ShellProgram::Cmd).context("missing cmd")?;
            // Let the two short writes complete before starting the clock.
            // This isolates delivery from interpreter startup on busy hosts.
            let mut child = command(&shell, "echo early&echo warning 1>&2")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            let group = platform::Group::attach(&child)?;
            assert!(child.wait().await?.success());
            let (release, hold) = std::sync::mpsc::channel();
            let reader = tokio::task::spawn_blocking(move || {
                let _ = hold.recv_timeout(Duration::from_secs(5));
            });
            let mut out = Captured::default();
            let mut err = Captured::default();
            let work = capture(child, group, Instant::now(), &mut out, &mut err);
            let unblock = async {
                tokio::time::sleep(Duration::from_millis(20)).await;
                let _ = release.send(());
            };
            let (result, ()) = tokio::join!(work, unblock);
            reader.await?;
            assert!(result?.is_none(), "expected a timeout");
            assert_eq!(out.text().trim(), "early");
            assert_eq!(err.text().trim(), "warning");
            Ok(())
        })
    }

    #[test]
    fn output_keeps_short_unicode_intact_and_long_diagnostics_at_both_ends() {
        let mut log = Captured::default();
        let text = format!("{}中{}", "x".repeat(8191), "y".repeat(8190));
        for part in text.as_bytes().chunks(41) {
            log.push(part);
        }
        assert!(!log.truncated);
        assert_eq!(log.text(), text);
        let mut log = Captured::default();
        for part in format!("start{}fatal: end", "测".repeat(100_000))
            .as_bytes()
            .chunks(12239)
        {
            log.push(part);
        }
        assert!(log.truncated);
        let text = log.text();
        assert!(text.len() <= 16 << 10);
        assert!(text.starts_with("start") && text.ends_with("fatal: end"));
        assert!(text.contains("output omitted") && !text.contains('\u{fffd}'));
    }
}

#[cfg(unix)]
mod platform {
    use super::*;
    use tokio::process::Child;

    fn installed(name: &str) -> Option<PathBuf> {
        ["/bin", "/usr/bin"]
            .into_iter()
            .map(|dir| Path::new(dir).join(name))
            .find(|p| available(p))
            .or_else(|| search_path(name).next())
    }

    pub(super) fn find(program: &ShellProgram) -> Option<PathBuf> {
        match program {
            ShellProgram::Auto => installed("bash").or_else(|| installed("sh")),
            ShellProgram::Bash => installed("bash"),
            ShellProgram::Sh => installed("sh"),
            ShellProgram::Pwsh => installed("pwsh"),
            ShellProgram::PowerShell => installed("powershell"),
            _ => None,
        }
    }

    pub(super) fn prepare(cmd: &mut Command) {
        cmd.process_group(0);
    }

    pub(crate) struct Group(Option<libc::pid_t>);

    impl Group {
        pub(crate) fn attach(child: &Child) -> Result<Self> {
            let pid = child.id().context("missing shell pid")?.try_into()?;
            ensure!(pid > 1, "invalid process group");
            Ok(Self(Some(pid)))
        }

        pub(crate) fn finished(mut self) {
            self.0 = None;
        }
    }

    impl Drop for Group {
        fn drop(&mut self) {
            if let Some(pid) = self.0 {
                // setpgid(0, 0) ran before exec. Only this command and
                // its descendants share that group. The child guard reaps
                // the leader even if it was already exiting.
                unsafe { libc::killpg(pid, libc::SIGKILL) };
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    pub(crate) use cyberhand_computer_use::windows_job::{Group, prepare};
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
    };

    fn git_installation(key: HKEY) -> Option<PathBuf> {
        // Git for Windows records custom installation roots even when
        // the desktop application inherited no developer PATH at all.
        let mut buffer = [0u16; 1024];
        let mut bytes = size_of_val(&buffer) as u32;
        // Both strings are static. RegGetValueW bounds the REG_SZ write in
        // bytes and supplies a terminator on success.
        let status = unsafe {
            RegGetValueW(
                key,
                windows_sys::core::w!(r"SOFTWARE\GitForWindows"),
                windows_sys::core::w!("InstallPath"),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        if status != 0 {
            return None;
        }
        let end = buffer.iter().position(|&c| c == 0)?;
        Some(OsString::from_wide(&buffer[..end]).into())
    }

    fn under(variable: &str, suffix: &str) -> Option<PathBuf> {
        env::var_os(variable).map(|dir| PathBuf::from(dir).join(suffix))
    }

    fn git_shell(name: &str) -> Option<PathBuf> {
        // Prefer the bin launcher. The usr/bin binary alone lacks the
        // Git environment, and an arbitrary bash.exe may be a WSL alias.
        let registered = [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
            .into_iter()
            .filter_map(git_installation);
        let standard = [
            under("LOCALAPPDATA", r"Programs\Git"),
            under("ProgramFiles", "Git"),
            under("ProgramFiles(x86)", "Git"),
        ]
        .into_iter()
        .flatten();
        let portable = search_path("git.exe").filter_map(|git| {
            let dir = git.parent()?;
            let name = dir.file_name()?;
            if !name.eq_ignore_ascii_case("cmd") && !name.eq_ignore_ascii_case("bin") {
                return None;
            }
            let mut root = dir.parent()?;
            if root.file_name().is_some_and(|n| {
                ["mingw64", "mingw32", "ucrt64"]
                    .iter()
                    .any(|s| n.eq_ignore_ascii_case(s))
            }) {
                root = root.parent()?;
            }
            Some(root.to_owned())
        });
        registered
            .chain(standard)
            .chain(portable)
            .map(|dir| dir.join("bin").join(name))
            .find(|path| available(path))
    }

    fn pwsh() -> Option<PathBuf> {
        under("ProgramFiles", r"PowerShell\7\pwsh.exe")
            .filter(|p| available(p))
            .or_else(|| search_path("pwsh.exe").next())
            .or_else(|| {
                under("LOCALAPPDATA", r"Microsoft\WindowsApps\pwsh.exe").filter(|p| available(p))
            })
    }

    fn powershell() -> Option<PathBuf> {
        under(
            "SystemRoot",
            r"System32\WindowsPowerShell\v1.0\powershell.exe",
        )
        .filter(|p| available(p))
    }

    fn cmd() -> Option<PathBuf> {
        under("SystemRoot", r"System32\cmd.exe").filter(|p| available(p))
    }

    pub(super) fn find(program: &ShellProgram) -> Option<PathBuf> {
        match program {
            ShellProgram::Auto => git_shell("bash.exe")
                .or_else(pwsh)
                .or_else(powershell)
                .or_else(cmd),
            ShellProgram::GitBash => git_shell("bash.exe"),
            ShellProgram::Pwsh => pwsh(),
            ShellProgram::PowerShell => powershell(),
            ShellProgram::Cmd => cmd(),
            ShellProgram::Bash => git_shell("bash.exe").or_else(|| search_path("bash.exe").next()),
            ShellProgram::Sh => git_shell("sh.exe").or_else(|| search_path("sh.exe").next()),
            ShellProgram::Path(_) => unreachable!("absolute paths are resolved directly"),
        }
    }
}
