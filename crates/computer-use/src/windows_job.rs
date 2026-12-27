//! Lifetime management for process trees owned by the current host.
//! Do not assign a user's pre-existing application to an owned job.
use anyhow::{Context, Result};
use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::null,
};
use tokio::process::{Child, Command};
use windows_sys::Win32::{
    Foundation::INVALID_HANDLE_VALUE,
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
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

/// Configure an owned command before spawning it. The initial thread
/// stays suspended until [Group::attach] assigns the process to its job.
/// Both operations must occur together, before yielding to another task.
pub fn prepare(cmd: &mut Command) {
    // No user code can spawn a descendant before job assignment.
    cmd.kill_on_drop(true)
        .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
}

/// An unnamed, non-inheritable Windows job. Dropping the final handle
/// ends only this process tree, even if the host exits without unwinding.
#[must_use = "keep the job alive until its process tree has finished"]
pub struct Group {
    _job: OwnedHandle,
}

impl Group {
    // The native pipe launcher assigns the job atomically via the
    // process attribute list. The ordinary launcher assigns it while
    // the leader is suspended. Both use the same lifetime contract.
    pub(crate) fn create() -> Result<Self> {
        // The job has no name and its handle is not inheritable. Closing
        // the last handle on timeout, cancellation or host exit tears down
        // all associated processes.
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
            {
                return Err(io::Error::last_os_error().into());
            }
            Ok(job)
        }
    }

    pub(crate) fn handle(&self) -> &OwnedHandle {
        &self._job
    }

    /// Attach a child spawned immediately after [prepare] and resume it.
    /// On failure the caller must drop the suspended child.
    pub fn attach(child: &Child) -> Result<Self> {
        let process = child.raw_handle().context("missing child handle")?;
        let pid = child.id().context("missing child pid")?;
        let job = Self::create()?;
        // The suspended leader has a separate kill-on-drop guard for
        // errors before assignment succeeds.
        unsafe {
            if AssignProcessToJobObject(job.handle().as_raw_handle(), process) == 0 {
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

    /// Release the tree after waiting for the main process to exit.
    pub fn finished(self) {
        // Keep the handle alive through the final wait. The same close
        // policy applies to any remaining descendants on normal exit.
    }
}
