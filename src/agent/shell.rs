//! A shell command owns its process tree as well as both output streams.
//! Cancelling the future must also stop children still holding an output
//! pipe after the shell itself has already exited.
use super::{Output, files::workspace};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{num::NonZeroU32, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, Command},
    time::{Instant, timeout_at},
};

pub(super) const DEFAULT_SECONDS: u32 = 60;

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
    root: &Path,
    harness: bool,
    args: Value,
) -> Result<impl Future<Output = Result<Output>> + use<>> {
    let args: Args = serde_json::from_value(args)?;
    ensure!(!args.command.trim().is_empty(), "missing command");
    let dir = workspace(root)?;
    let seconds = args.timeout_s.get();
    let deadline = Instant::now() + Duration::from_secs(seconds.into());
    let mut command = platform::command(&args.command)?;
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
    let mut child = command.spawn()?;
    let group = platform::Group::attach(&child)?;
    Ok(async move {
        // Leave the leader unreaped while its pipes are open. Its process
        // group number then cannot be reused by an unrelated Unix process.
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let run = async move {
            let (out, err) = tokio::try_join!(collect(stdout), collect(stderr))?;
            let status = child.wait().await?;
            group.finished();
            // A successful spawn and complete output do not imply command
            // success. Report the native exit code to both the model and
            // the durable receipt, without retaining the command or output.
            let mut data = json!({
                "status":"done","exit_code":status.code(),"stdout":out,"stderr":err
            });
            if !status.success() {
                data["status"] = json!("failed");
                data["error"] = json!(format!("Shell command failed ({status})"));
            }
            Ok::<_, anyhow::Error>(Output::data(data))
        };
        match timeout_at(deadline, run).await {
            Ok(result) => result,
            Err(_) => Ok(Output::data(json!({
                "status":"timeout","error":"shell timed out","timeout_s":seconds
            }))),
        }
    })
}

// Always drain the pipes, even after reaching the retained byte budget.
// Stopping a reader at the limit would deadlock a verbose child.
async fn collect(mut reader: impl AsyncRead + Unpin) -> Result<String> {
    let mut bytes = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n.min(16384 - bytes.len())]);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(unix)]
mod platform {
    use super::*;

    pub(super) fn command(script: &str) -> Result<Command> {
        let mut cmd = Command::new("/bin/sh");
        cmd.process_group(0).args(["-c", script]);
        Ok(cmd)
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
        io,
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        path::PathBuf,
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
            Threading::{
                CREATE_NO_WINDOW, CREATE_SUSPENDED, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
            },
        },
    };

    pub(super) fn command(script: &str) -> Result<Command> {
        let system = std::env::var_os("SystemRoot").context("missing Windows system directory")?;
        let mut cmd = Command::new(
            PathBuf::from(system).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
        );
        // No user code can spawn a descendant before job assignment.
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
            .args(["-NoProfile", "-NonInteractive", "-Command", script]);
        Ok(cmd)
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
