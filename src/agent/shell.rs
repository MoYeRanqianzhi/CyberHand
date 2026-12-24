//! A shell command owns its process tree as well as both output streams.
//! Cancelling the future must also stop children still holding an output
//! pipe after the shell itself has already exited.
use super::{Output, files::workspace};
use crate::config::{Agent, ShellProgram};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env,
    num::NonZeroU32,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, Command},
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
    let mut child = command.spawn().map_err(|e| {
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
        // Leave the leader unreaped while its pipes are open. Its process
        // group number then cannot be reused by an unrelated Unix process.
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let run = async move {
            let ((out, cut_out), (err, cut_err)) =
                tokio::try_join!(collect(stdout), collect(stderr)).context(
                    "Shell output was interrupted. Check for partial effects before retrying.",
                )?;
            let status = child.wait().await.context(
                "Shell exit status unavailable. Check for partial effects before retrying.",
            )?;
            group.finished();
            // A successful spawn and complete output do not imply command
            // success. Report the native exit code to both the model and
            // the durable receipt, without retaining the command or output.
            let mut data = json!({
                "status":"done","exit_code":status.code(),"stdout":out,"stderr":err
            });
            if cut_out || cut_err {
                data["truncated"] = json!(true);
            }
            if !status.success() {
                data["status"] = json!("failed");
                data["error"] = json!(format!("Shell command failed ({status})"));
            }
            Ok::<_, anyhow::Error>(Output::data(data))
        };
        match timeout_at(deadline, run).await {
            Ok(result) => result,
            Err(_) => Ok(Output::data(json!({
                "status":"timeout","timeout_s":seconds,
                "error":"Shell timed out. Check for partial effects before using a larger timeout_s."
            }))),
        }
    })
}

// Always drain the pipes, even after reaching the retained byte budget.
// Stopping a reader at the limit would deadlock a verbose child.
async fn collect(mut reader: impl AsyncRead + Unpin) -> Result<(String, bool)> {
    let mut bytes = Vec::new();
    let mut truncated = false;
    let mut buf = [0u8; 4096];
    loop {
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        let kept = n.min(16384 - bytes.len());
        truncated |= kept < n;
        bytes.extend_from_slice(&buf[..kept]);
    }
    Ok((String::from_utf8_lossy(&bytes).into_owned(), truncated))
}

#[cfg(unix)]
mod platform {
    use super::*;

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

    pub(super) struct Group(Option<libc::pid_t>);

    impl Group {
        pub(super) fn attach(child: &Child) -> Result<Self> {
            let pid = child.id().context("missing shell pid")?.try_into()?;
            ensure!(pid > 1, "invalid process group");
            Ok(Self(Some(pid)))
        }

        pub(super) fn finished(mut self) {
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
    use std::{
        ffi::OsString,
        io,
        os::windows::{
            ffi::OsStringExt,
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
        ptr::null,
    };
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First,
                Thread32Next,
            },
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
                SetInformationJobObject,
            },
            Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW},
            Threading::{
                CREATE_NO_WINDOW, CREATE_SUSPENDED, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
            },
        },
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

    pub(super) fn prepare(cmd: &mut Command) {
        // No user code can spawn a descendant before job assignment.
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    }

    pub(super) struct Group {
        _job: OwnedHandle,
    }

    impl Group {
        pub(super) fn attach(child: &Child) -> Result<Self> {
            let process = child.raw_handle().context("missing shell handle")?;
            let pid = child.id().context("missing shell pid")?;
            // The job has no name and its handle is not inheritable. Closing
            // the last handle on timeout, cancellation or host exit tears down
            // all associated processes. The suspended leader has a separate
            // kill-on-drop guard for errors before assignment succeeds.
            unsafe {
                let raw = CreateJobObjectW(null(), null());
                if raw.is_null() {
                    return Err(io::Error::last_os_error().into());
                }
                let job = Self {
                    _job: OwnedHandle::from_raw_handle(raw),
                };
                let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if SetInformationJobObject(
                    raw,
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast(),
                    size_of_val(&info) as u32,
                ) == 0
                    || AssignProcessToJobObject(raw, process) == 0
                {
                    return Err(io::Error::last_os_error().into());
                }
                // Tokio exposes only the process handle. At this point the
                // suspended process has a single initial thread. Only open
                // that thread, with the permission needed to resume it.
                let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
                if snapshot == INVALID_HANDLE_VALUE {
                    return Err(io::Error::last_os_error().into());
                }
                let snapshot = OwnedHandle::from_raw_handle(snapshot);
                let mut entry = THREADENTRY32 {
                    dwSize: size_of::<THREADENTRY32>() as u32,
                    ..Default::default()
                };
                let mut ok = Thread32First(snapshot.as_raw_handle(), &mut entry);
                while ok != 0 {
                    if entry.th32OwnerProcessID == pid {
                        let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                        if thread.is_null() {
                            return Err(io::Error::last_os_error().into());
                        }
                        let thread = OwnedHandle::from_raw_handle(thread);
                        if ResumeThread(thread.as_raw_handle()) == u32::MAX {
                            return Err(io::Error::last_os_error().into());
                        }
                        return Ok(job);
                    }
                    ok = Thread32Next(snapshot.as_raw_handle(), &mut entry);
                }
                Err(io::Error::last_os_error().into())
            }
        }

        pub(super) fn finished(self) {
            // Keep the handle alive through the final wait. The same close
            // policy applies to any remaining descendants on normal exit.
        }
    }
}
