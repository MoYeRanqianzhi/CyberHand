//! Linux abstract sockets disappear when their last handle closes. The name
//! is for discovery only. Both directions check the kernel's peer credentials.
use anyhow::{Result, ensure};
use std::{env, ffi::OsString, io::ErrorKind, path::Path};
use tokio::net::{UnixListener, UnixStream};

pub(super) type Pipe = UnixStream;
pub(super) type Connection = UnixStream;
pub(super) struct Listener(UnixListener);

/// X11 screen name for local service discovery and single-instance activation.
/// GTK launchers can add an explicit screen zero to DISPLAY. Keep the original
/// transport, host and display number, and never combine nonzero screens.
pub fn x11_display() -> Option<OsString> {
    let display = env::var_os("DISPLAY")?;
    if let Some(name) = display.to_str().and_then(|s| s.strip_suffix(".0"))
        && let Some((_, number)) = name.rsplit_once(':')
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
    {
        return Some(name.into());
    }
    Some(display)
}

fn address(home: &Path, channel: &str) -> String {
    // Two clients can share DISPLAY while only one sees a Wayland socket.
    // Keep their input guarantees separate even without XDG_SESSION_TYPE.
    let scope = format!(
        "{}:{}:{}:{:?}:{:?}:{:?}",
        rustix::process::geteuid().as_raw(),
        env::var("XDG_SESSION_TYPE").unwrap_or_default(),
        x11_display().unwrap_or_default().to_string_lossy(),
        env::var_os("WAYLAND_DISPLAY"),
        env::var_os("XDG_RUNTIME_DIR"),
        env::var_os("DBUS_SESSION_BUS_ADDRESS")
    );
    format!("\0cyberhand-{}", super::key(home, &scope, channel))
}

fn same_user(stream: &UnixStream) -> bool {
    stream
        .peer_cred()
        .is_ok_and(|c| c.uid() == rustix::process::geteuid().as_raw())
}

pub(super) async fn connect(home: &Path, channel: &str) -> Result<Option<Pipe>> {
    match UnixStream::connect(address(home, channel)).await {
        Ok(stream) => {
            ensure!(
                same_user(&stream),
                "desktop service belongs to a different user"
            );
            Ok(Some(stream))
        }
        Err(e) if matches!(e.kind(), ErrorKind::ConnectionRefused | ErrorKind::NotFound) => {
            Ok(None)
        }
        Err(e) => Err(e.into()),
    }
}

impl Listener {
    pub(super) fn bind(home: &Path, channel: &str) -> Result<Self> {
        Ok(Self(UnixListener::bind(address(home, channel))?))
    }

    pub(super) async fn accept(&mut self) -> Result<Connection> {
        loop {
            let (stream, _) = self.0.accept().await?;
            if same_user(&stream) {
                return Ok(stream);
            }
        }
    }
}
