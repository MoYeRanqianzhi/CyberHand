//! Darwin has no abstract Unix sockets. A private short directory keeps
//! addresses within sockaddr_un.sun_path even for very long home paths.
//! The lock, not a failed connection, decides whether a socket is stale.
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File},
    io::ErrorKind,
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
};
use tokio::net::{UnixListener, UnixStream};

pub(super) type Pipe = UnixStream;
pub(super) type Connection = UnixStream;
pub(super) struct Listener {
    socket: UnixListener,
    address: PathBuf,
    _owner: File,
}

fn address(home: &Path, channel: &str) -> Result<PathBuf> {
    let uid = rustix::process::geteuid().as_raw();
    let dir = PathBuf::from(format!("/tmp/cyberhand-{uid}"));
    if let Err(error) = fs::DirBuilder::new().mode(0o700).create(&dir)
        && error.kind() != ErrorKind::AlreadyExists
    {
        return Err(error.into());
    }
    let meta = fs::symlink_metadata(&dir)?;
    ensure!(
        meta.is_dir() && meta.uid() == uid && meta.mode() & 0o077 == 0,
        "expected a private desktop socket directory owned by this user"
    );
    // Fast user switching keeps both logins alive. Scope control to this
    // audit session as well as the account, including in a GUI launcher.
    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        fn SessionGetInfo(id: u32, actual: *mut u32, attributes: *mut u32) -> i32;
    }
    let mut session = 0;
    // SAFETY: callerSecuritySession is the documented UInt32(-1) selector.
    // Security returns the current login ID and permits a null attribute pointer.
    let status = unsafe { SessionGetInfo(u32::MAX, &mut session, std::ptr::null_mut()) };
    ensure!(status == 0, "cannot resolve macOS login session ({status})");
    let name = super::key(home, &format!("{uid}:{session}"), channel);
    Ok(dir.join(name))
}

fn same_user(stream: &UnixStream) -> bool {
    stream
        .peer_cred()
        .is_ok_and(|cred| cred.uid() == rustix::process::geteuid().as_raw())
}

pub(super) async fn connect(home: &Path, channel: &str) -> Result<Option<Pipe>> {
    match UnixStream::connect(address(home, channel)?).await {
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
        let address = address(home, channel)?;
        let owner = crate::session::lock(
            &address.with_extension("lock"),
            "desktop service already running",
        )?;
        // Remove only an abandoned socket. Never unlink a regular file,
        // directory or symbolic link that happens to have the same name.
        match fs::symlink_metadata(&address) {
            Ok(meta) => {
                ensure!(
                    meta.file_type().is_socket(),
                    "unexpected desktop endpoint type"
                );
                fs::remove_file(&address)?;
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let socket = UnixListener::bind(&address).context("cannot bind desktop socket")?;
        Ok(Self {
            socket,
            address,
            _owner: owner,
        })
    }

    pub(super) async fn accept(&mut self) -> Result<Connection> {
        loop {
            let (stream, _) = self.socket.accept().await?;
            if same_user(&stream) {
                return Ok(stream);
            }
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // Keep the lease until the endpoint has been retired, even with
        // idle clients still attached to the old listener.
        let _ = fs::remove_file(&self.address);
    }
}
