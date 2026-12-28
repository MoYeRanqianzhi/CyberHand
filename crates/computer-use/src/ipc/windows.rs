//! Per-logon, local-only named pipes. A user-only ACL restricts opening the
//! pipe. Token comparisons in both directions prevent crossing an elevation
//! boundary or trusting an unrelated process that claimed the name first.
use anyhow::{Context, Result, ensure};
use std::{
    io,
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    ptr::null_mut,
    time::Duration,
};
use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use windows_sys::Win32::{
    Foundation::{ERROR_PIPE_BUSY, HANDLE, LocalFree},
    Security::{Authorization::*, *},
    System::{Pipes::*, StationsAndDesktops::*, Threading::*},
};

pub(super) type Pipe = NamedPipeClient;
pub(super) type Connection = NamedPipeServer;

#[derive(PartialEq, Eq)]
struct Identity {
    sid: String,
    integrity: String,
    logon: (i32, u32),
    session: u32,
    elevated: u32,
}

fn check(ok: i32) -> io::Result<()> {
    if ok != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

// TOKEN_USER and TOKEN_MANDATORY_LABEL begin with SID_AND_ATTRIBUTES and
// store their variable-length SID inside the returned, pointer-aligned buffer.
fn sid(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Result<String> {
    let mut storage = [0usize; 64];
    let mut len = 0;
    let mut text = null_mut();
    // SAFETY: the token and buffer remain live through the conversion. Both
    // accepted information classes contain a pointer followed by attributes.
    unsafe {
        check(GetTokenInformation(
            token,
            class,
            storage.as_mut_ptr().cast(),
            size_of_val(&storage) as u32,
            &mut len,
        ))?;
        let entry = &*storage.as_ptr().cast::<SID_AND_ATTRIBUTES>();
        check(ConvertSidToStringSidW(entry.Sid, &mut text))?;
        let mut n = 0;
        while *text.add(n) != 0 {
            n += 1;
        }
        let value = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
        LocalFree(text.cast());
        Ok(value)
    }
}

impl Identity {
    fn read(process: HANDLE) -> Result<Self> {
        let mut token = null_mut();
        let mut stats = TOKEN_STATISTICS::default();
        let mut session = 0u32;
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0;
        // SAFETY: the OS writes to matching fixed-size types. The successful
        // token handle belongs to this scope, even on an early return.
        unsafe {
            check(OpenProcessToken(process, TOKEN_QUERY, &mut token))?;
            let _owned = OwnedHandle::from_raw_handle(token);
            check(GetTokenInformation(
                token,
                TokenStatistics,
                (&raw mut stats).cast(),
                size_of::<TOKEN_STATISTICS>() as u32,
                &mut len,
            ))?;
            check(GetTokenInformation(
                token,
                TokenSessionId,
                (&raw mut session).cast(),
                size_of::<u32>() as u32,
                &mut len,
            ))?;
            check(GetTokenInformation(
                token,
                TokenElevation,
                (&raw mut elevation).cast(),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut len,
            ))?;
            Ok(Self {
                sid: sid(token, TokenUser)?,
                integrity: sid(token, TokenIntegrityLevel)?,
                logon: (
                    stats.AuthenticationId.HighPart,
                    stats.AuthenticationId.LowPart,
                ),
                session,
                elevated: elevation.TokenIsElevated,
            })
        }
    }

    fn current() -> Result<Self> {
        // SAFETY: this pseudo-handle is valid for the lifetime of this process.
        Self::read(unsafe { GetCurrentProcess() })
    }

    fn verify(&self, pid: u32) -> Result<()> {
        // SAFETY: only query access is requested. No handle is inherited.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        let process = unsafe { OwnedHandle::from_raw_handle(process) };
        ensure!(
            *self == Self::read(process.as_raw_handle())?,
            "desktop IPC identity mismatch"
        );
        Ok(())
    }

    fn address(&self, home: &Path, channel: &str) -> Result<String> {
        let mut name = [0u16; 256];
        let mut len = 0;
        // SAFETY: the current thread owns this desktop association. The name
        // distinguishes separate desktops within one Windows login session.
        unsafe {
            let desktop = GetThreadDesktop(GetCurrentThreadId());
            check(GetUserObjectInformationW(
                desktop,
                UOI_NAME,
                name.as_mut_ptr().cast(),
                size_of_val(&name) as u32,
                &mut len,
            ))?;
        }
        let desktop = String::from_utf16_lossy(&name[..len as usize / 2]);
        let scope = format!(
            "{}:{}:{:?}:{}:{}:{}",
            self.sid, self.integrity, self.logon, self.session, self.elevated, desktop
        );
        Ok(format!(
            r"\\.\pipe\cyberhand-{}",
            super::key(home, &scope, channel)
        ))
    }
}

pub(super) async fn connect(home: &Path, channel: &str) -> Result<Option<Pipe>> {
    let identity = Identity::current()?;
    let address = identity.address(home, channel)?;
    loop {
        // Tokio defaults to identification-only security QoS. Never grant
        // impersonation rights to a server before its identity is checked.
        match ClientOptions::new().open(&address) {
            Ok(pipe) => {
                let mut pid = 0;
                unsafe {
                    check(GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid))?;
                }
                identity
                    .verify(pid)
                    .context("cannot authenticate the desktop service")?;
                return Ok(Some(pipe));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            Err(e) => return Err(e.into()),
        }
    }
}

pub(super) struct Listener {
    identity: Identity,
    address: String,
    pending: NamedPipeServer,
}

impl Listener {
    pub(super) fn address(&self) -> &str {
        &self.address
    }

    fn create(identity: &Identity, address: &str, first: bool) -> Result<NamedPipeServer> {
        let acl: Vec<_> = format!("D:P(A;;GA;;;{})\0", identity.sid)
            .encode_utf16()
            .collect();
        let mut descriptor = null_mut();
        // SAFETY: CreateNamedPipe copies its security attributes during the
        // call. Release the descriptor for both success and failure.
        unsafe {
            check(ConvertStringSecurityDescriptorToSecurityDescriptorW(
                acl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            ))?;
            let mut security = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            };
            let pipe = ServerOptions::new()
                .reject_remote_clients(true)
                .first_pipe_instance(first)
                .create_with_security_attributes_raw(address, (&raw mut security).cast());
            LocalFree(descriptor);
            Ok(pipe?)
        }
    }

    pub(super) fn bind(home: &Path, channel: &str) -> Result<Self> {
        let identity = Identity::current()?;
        let address = identity.address(home, channel)?;
        let pending = Self::create(&identity, &address, true)?;
        Ok(Self {
            identity,
            address,
            pending,
        })
    }

    pub(super) async fn accept(&mut self) -> Result<Connection> {
        loop {
            self.pending.connect().await?;
            // Always publish a successor before handing off this instance.
            let next = Self::create(&self.identity, &self.address, false)?;
            let pipe = std::mem::replace(&mut self.pending, next);
            let mut pid = 0;
            let ok = unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut pid) };
            if ok != 0 && self.identity.verify(pid).is_ok() {
                return Ok(pipe);
            }
        }
    }
}
