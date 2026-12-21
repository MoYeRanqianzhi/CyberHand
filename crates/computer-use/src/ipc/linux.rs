//! Linux abstract sockets disappear when their last handle closes. The name
//! is for discovery only. Both directions check the kernel's peer credentials.
use anyhow::{Result, ensure};
use std::{env, io::ErrorKind, path::Path};
use tokio::net::{UnixListener, UnixStream};

pub(super) type Pipe = UnixStream;
pub(super) type Connection = UnixStream;
pub(super) struct Listener(UnixListener);

fn address(home: &Path) -> String {
    // Two clients can share DISPLAY while only one sees a Wayland socket.
    // Keep their input guarantees separate even without XDG_SESSION_TYPE.
    let scope = format!(
        "{}:{}:{}:{:?}:{:?}:{:?}",
        rustix::process::geteuid().as_raw(),
        env::var("XDG_SESSION_TYPE").unwrap_or_default(),
        env::var("DISPLAY").unwrap_or_default(),
        env::var_os("WAYLAND_DISPLAY"),
        env::var_os("XDG_RUNTIME_DIR"),
        env::var_os("DBUS_SESSION_BUS_ADDRESS")
    );
    format!("\0cyberhand-{}", super::key(home, &scope))
}

fn same_user(stream: &UnixStream) -> bool {
    stream
        .peer_cred()
        .is_ok_and(|c| c.uid() == rustix::process::geteuid().as_raw())
}

pub(super) async fn connect(home: &Path) -> Result<Option<Pipe>> {
    match UnixStream::connect(address(home)).await {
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
    pub(super) fn bind(home: &Path) -> Result<Self> {
        Ok(Self(UnixListener::bind(address(home))?))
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
