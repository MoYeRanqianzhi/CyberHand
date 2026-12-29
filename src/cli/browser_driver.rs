//! Playwright SDK framing uses a little-endian byte count, not a line
//! delimiter. Keep the complete prefix and payload on the reader thread
//! so an outgoing notification cannot interrupt a partially read frame.
use anyhow::{Context, Result, ensure};
use cyberhand_computer_use::browser::{CdpTransport, DriverSignals};
use serde_json::Value;
use std::io::{Read, Write};
use tokio::sync::mpsc;

const LIMIT: usize = 64 << 20;

struct Pipe {
    input: mpsc::Receiver<Result<Value>>,
    output: Vec<u8>,
}

fn frame(input: &mut impl Read) -> Result<Option<Value>> {
    let mut length = [0u8; 4];
    if input.read(&mut length[..1])? == 0 {
        return Ok(None);
    }
    input.read_exact(&mut length[1..])?;
    let size = u32::from_le_bytes(length) as usize;
    ensure!((1..=LIMIT).contains(&size), "invalid driver frame size");
    let mut buffer = vec![0; size];
    input.read_exact(&mut buffer)?;
    Ok(Some(
        serde_json::from_slice(&buffer).context("invalid driver JSON")?,
    ))
}

impl CdpTransport for Pipe {
    async fn receive(&mut self) -> Result<Option<Value>> {
        self.input.recv().await.transpose()
    }

    async fn send(&mut self, value: Value) -> Result<()> {
        let start = self.output.len();
        self.output.extend_from_slice(&[0; 4]);
        serde_json::to_writer(&mut self.output, &value)?;
        let length = self.output.len() - start - 4;
        ensure!(length <= LIMIT, "driver response exceeds 64 MiB");
        self.output[start..start + 4].copy_from_slice(&(length as u32).to_le_bytes());
        if self.output.len() >= 256 << 10 {
            self.flush().await?;
        }
        Ok(())
    }

    async fn flush(&mut self) -> Result<()> {
        if !self.output.is_empty() {
            let bytes = std::mem::take(&mut self.output);
            tokio::task::spawn_blocking(move || {
                let mut out = std::io::stdout().lock();
                out.write_all(&bytes)?;
                out.flush()
            })
            .await??;
        }
        Ok(())
    }

    async fn close(&mut self) {
        self.input.close();
    }
}

// Subscribe at the process boundary only. A single subscription fans
// out to the interested launches without stopping the driver's other
// browsers, request contexts, Android devices or SDK transport.
pub(super) async fn forward(signals: &DriverSignals) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut interrupt = signal(SignalKind::interrupt())?;
        let mut terminate = signal(SignalKind::terminate())?;
        let mut hangup = signal(SignalKind::hangup())?;
        loop {
            tokio::select! {
                _=interrupt.recv()=>signals.interrupt(),
                _=terminate.recv()=>signals.terminate(),
                _=hangup.recv()=>signals.hangup(),
            }
        }
    }
    #[cfg(windows)]
    loop {
        tokio::signal::ctrl_c().await?;
        signals.interrupt();
    }
}

pub(super) async fn serve(home: &std::path::Path, preset: Option<&str>) -> Result<()> {
    let (grants, _leases) = preset
        .map(|name| crate::browser::driver_grants(home, name))
        .transpose()?
        .unwrap_or_default();
    let (tx, input) = mpsc::channel(2);
    std::thread::Builder::new()
        .name("playwright-driver-input".into())
        .spawn(move || {
            let mut stream = std::io::stdin().lock();
            while let Some(packet) = frame(&mut stream).transpose() {
                let failed = packet.is_err();
                if tx.blocking_send(packet).is_err() || failed {
                    break;
                }
            }
        })?;
    let signals = DriverSignals::default();
    let driver = Box::pin(signals.serve(
        Pipe {
            input,
            output: Vec::new(),
        },
        grants,
    ));
    tokio::select! {
        result = driver => result,
        result = forward(&signals) => result,
    }
}
