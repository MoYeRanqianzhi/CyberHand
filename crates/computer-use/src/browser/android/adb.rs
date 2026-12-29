//! ADB smart sockets switch from length-prefixed host commands to a
//! device service after transport selection. Each transaction owns its
//! socket, so cancelling one operation cannot consume another's reply.
use anyhow::{Context, Result, bail, ensure};
use std::{
    net::SocketAddr,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::watch,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Target {
    address: SocketAddr,
    id: u64,
}

pub(super) async fn frame(socket: &mut TcpStream) -> Result<Vec<u8>> {
    let mut size = [0; 4];
    socket.read_exact(&mut size).await?;
    ensure!(size.iter().all(u8::is_ascii_hexdigit), "invalid ADB length");
    let size = usize::from_str_radix(std::str::from_utf8(&size)?, 16)?;
    let mut data = vec![0; size];
    socket.read_exact(&mut data).await?;
    Ok(data)
}

async fn request(socket: &mut TcpStream, command: &str) -> Result<()> {
    ensure!(
        !command.contains('\0') && (1..=65535).contains(&command.len()),
        "invalid ADB service"
    );
    socket
        .write_all(format!("{:04x}{command}", command.len()).as_bytes())
        .await?;
    let mut status = [0; 4];
    socket.read_exact(&mut status).await?;
    match &status {
        b"OKAY" => Ok(()),
        b"FAIL" => {
            let message = frame(socket).await?;
            bail!(
                "ADB refused the operation: {}",
                String::from_utf8_lossy(&message)
            )
        }
        _ => bail!("invalid ADB status"),
    }
}

pub(super) async fn read_body(socket: TcpStream, limit: usize) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    socket.take(limit as u64 + 1).read_to_end(&mut data).await?;
    ensure!(
        data.len() <= limit,
        "Android response exceeds {limit} bytes"
    );
    Ok(data)
}

impl Target {
    pub(super) async fn find(
        address: SocketAddr,
        serial: &str,
    ) -> Result<Option<(Self, Arc<watch::Sender<bool>>)>> {
        let mut socket = TcpStream::connect(address)
            .await
            .context("connect to local ADB server")?;
        request(&mut socket, "host:track-devices-l").await?;
        let Some(target) = parse_devices(address, serial, &frame(&mut socket).await?)? else {
            return Ok(None);
        };
        // Keep the original track connection as the lifetime boundary.
        // ADB may restart and allocate the same transport ID again.
        let (stop, mut done) = watch::channel(false);
        let stop = Arc::new(stop);
        let signal = Arc::downgrade(&stop);
        let name = serial.to_owned();
        tokio::spawn(async move {
            loop {
                let update = tokio::select! {
                    biased;
                    _=done.changed()=>return,
                    result=frame(&mut socket)=>result,
                };
                if update
                    .and_then(|data| parse_devices(address, &name, &data))
                    .ok()
                    .flatten()
                    != Some(target)
                {
                    if let Some(tx) = signal.upgrade() {
                        tx.send_replace(true);
                    }
                    return;
                }
            }
        });
        Ok(Some((target, stop)))
    }

    pub(super) async fn service(&self, name: &str) -> Result<TcpStream> {
        let mut socket = TcpStream::connect(self.address).await?;
        socket.set_nodelay(true)?;
        request(&mut socket, &format!("host:transport-id:{}", self.id))
            .await
            .context("Android device unavailable")?;
        request(&mut socket, name).await?;
        Ok(socket)
    }

    // The exec service has no terminal line discipline. A PTY would
    // corrupt binary output such as PNGs and APKs by translating LF.
    pub(super) async fn exec(&self, command: &str, limit: usize) -> Result<Vec<u8>> {
        read_body(self.service(&format!("exec:{command}")).await?, limit).await
    }

    pub(super) async fn push(&self, path: &str, bytes: &[u8], mode: u32) -> Result<()> {
        // Sync uses little-endian lengths and a 64 KiB data limit.
        // DONE's second word is the timestamp, not a payload size.
        let mut socket = self.service("sync:").await?;
        let dest = format!("{path},{mode}");
        ensure!(dest.len() <= 1024, "Android path too long");
        socket.write_all(b"SEND").await?;
        socket.write_u32_le(dest.len() as u32).await?;
        socket.write_all(dest.as_bytes()).await?;
        for chunk in bytes.chunks(64 << 10) {
            socket.write_all(b"DATA").await?;
            socket.write_u32_le(chunk.len() as u32).await?;
            socket.write_all(chunk).await?;
        }
        socket.write_all(b"DONE").await?;
        socket
            .write_u32_le(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as u32)
            .await?;
        let mut status = [0; 4];
        socket.read_exact(&mut status).await?;
        let n = socket.read_u32_le().await?;
        if &status == b"FAIL" && n <= 65536 {
            let mut message = vec![0; n as usize];
            socket.read_exact(&mut message).await?;
            bail!("ADB sync: {}", String::from_utf8_lossy(&message))
        }
        ensure!(&status == b"OKAY" && n == 0, "unexpected ADB sync reply");
        Ok(())
    }
}

fn parse_devices(address: SocketAddr, serial: &str, bytes: &[u8]) -> Result<Option<Target>> {
    let mut result = None;
    for row in std::str::from_utf8(bytes)?.lines() {
        let mut fields = row.split_ascii_whitespace();
        if fields.next() != Some(serial) || fields.next() != Some("device") {
            continue;
        }
        ensure!(result.is_none(), "ambiguous Android serial");
        let id = fields
            .find_map(|f| f.strip_prefix("transport_id:"))
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|id| *id != 0)
            .context("ADB server did not provide a transport ID")?;
        result = Some(Target { address, id });
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn require_an_unambiguous_online_transport() -> Result<()> {
        let address = "127.0.0.1:5037".parse()?;
        let rows=b"demo2 device transport_id:18\ndemo offline transport_id:3\nother unauthorized transport_id:4\ndemo  device product:test model:Example transport_id:29\n";
        assert_eq!(parse_devices(address, "demo", rows)?.unwrap().id, 29);
        assert!(parse_devices(address, "other", rows)?.is_none());
        assert!(parse_devices(address, "demo", b"demo device").is_err());
        assert!(
            parse_devices(
                address,
                "demo",
                b"demo device transport_id:1\ndemo device transport_id:2"
            )
            .is_err()
        );
        Ok(())
    }
}
