//! Windows can retain the virtual desktop's shared GDI mapping after every
//! bitmap and DC is gone. Scope large daemon reads to a short-lived copy of
//! the CLI. The parent retains the input lease, cursor and session. Only a
//! checked display, a crop and binary image bytes cross the anonymous pipes.
use super::{Activity, Display, Encoder, IDLE, Region, Request, SLOTS, ScreenCapture};
use crate::ipc::MAX_JPEG;
use anyhow::{Context, Result, ensure};
use std::{
    env,
    io::{self, BufRead, IsTerminal, Read, Write},
    os::windows::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::mpsc::Receiver,
};
use tokio::sync::oneshot;
use windows_sys::Win32::System::Threading::DETACHED_PROCESS;

const READY: u8 = 1;
const ERROR: u8 = 0;
const MAX_HEADER: usize = 1024;

pub(super) fn large(region: Region) -> bool {
    // A narrow vertical strip can touch two separate 4 KiB pages per
    // scanline. Keep inexpensive thumbnail probes local on a cold service.
    let [width, height] = region.size;
    (i64::from(width) + 1023) * i64::from(height) >= 1024 * 1024
}

fn start() -> Result<Child> {
    let mut command = Command::new(env::current_exe()?);
    command
        .arg("_capture")
        .creation_flags(DETACHED_PROCESS)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // No session variables, tokens, model settings or caller search path.
    let root = env::var_os("SystemRoot").context("missing Windows system directory")?;
    command.env("SystemRoot", &root).current_dir(root);
    command.spawn().context("cannot start capture worker")
}

fn read_bytes(input: &mut impl Read, limit: usize) -> Result<Vec<u8>> {
    let mut header = [0; 4];
    input.read_exact(&mut header)?;
    let len = u32::from_le_bytes(header) as usize;
    ensure!((1..=limit).contains(&len), "invalid capture reply size");
    let mut bytes = Vec::with_capacity(len);
    input.take(len as u64).read_to_end(&mut bytes)?;
    ensure!(bytes.len() == len, "truncated capture reply");
    Ok(bytes)
}

fn begin(child: &mut Child, target: &(Display, Region)) -> Result<()> {
    let stdin = child.stdin.as_mut().unwrap();
    let mut message = serde_json::to_vec(target)?;
    message.push(b'\n');
    stdin.write_all(&message)?;
    let stdout = child.stdout.as_mut().unwrap();
    let mut status = [0];
    stdout.read_exact(&mut status)?;
    match status[0] {
        READY => Ok(()),
        ERROR => anyhow::bail!(
            "{}",
            String::from_utf8_lossy(&read_bytes(stdout, MAX_HEADER)?)
        ),
        _ => anyhow::bail!("invalid capture reply"),
    }
}

pub(super) fn serve(
    mut target: (Display, Region),
    mut request: Request,
    receive: Receiver<((Display, Region), Request)>,
) {
    let mut child = match start() {
        Ok(child) => child,
        Err(e) => {
            let _ = request.send(Err(e));
            return;
        }
    };
    while !request.is_closed() {
        if let Err(error) = begin(&mut child, &target) {
            let _ = request.send(Err(error));
            break;
        }
        let (image, result) = oneshot::channel();
        if request.send(Ok(result)).is_err() || image.is_closed() {
            break;
        }
        let bytes = read_bytes(child.stdout.as_mut().unwrap(), MAX_JPEG);
        let failed = bytes.is_err();
        if image.send(bytes).is_err() || failed || SLOTS.available_permits() == 0 {
            break;
        }
        let Ok(next) = receive.recv_timeout(IDLE) else {
            break;
        };
        (target, request) = next;
    }
    // A cancelled reader may leave the peer blocked writing a large JPEG.
    // Close both ends before waiting. Parent exit also closes the pipes.
    drop(child.stdout.take());
    drop(child.stdin.take());
    let _ = child.wait();
}

fn write_bytes(out: &mut impl Write, bytes: &[u8]) -> Result<()> {
    out.write_all(&u32::try_from(bytes.len())?.to_le_bytes())?;
    out.write_all(bytes)?;
    out.flush()?;
    Ok(())
}

/// Private single-burst entry point of the standalone Windows executable.
pub fn capture_helper() -> Result<()> {
    let (mut input, mut output) = (io::stdin().lock(), io::stdout().lock());
    ensure!(
        !input.is_terminal() && !output.is_terminal(),
        "expected capture pipes"
    );
    let mut line = Vec::new();
    let mut current: Option<(Display, ScreenCapture, Encoder)> = None;
    let mut activity = Activity::default();
    let mut moving = false;
    loop {
        line.clear();
        if input
            .by_ref()
            .take(MAX_HEADER as u64)
            .read_until(b'\n', &mut line)?
            == 0
        {
            return Ok(());
        }
        ensure!(line.last() == Some(&b'\n'), "invalid capture request");
        let (display, region): (Display, Region) = serde_json::from_slice(&line)?;
        // Reuse the staging texture and DIB only for a pan on the same
        // output. Even an equal-sized neighboring display needs a fresh
        // native binding, encoder and activity history.
        let (screen, encoder) = match &mut current {
            Some((d, screen, encoder)) if *d == display && screen.size() == region.size => {
                if moving {
                    screen.prepare_stream();
                }
                (screen, encoder)
            }
            slot => match ScreenCapture::for_region(&display, region) {
                Ok(screen) => {
                    // Only compare encodes from the same surface. A size change
                    // affects the JPEG length even on a completely static screen.
                    activity = Activity::default();
                    let (_, screen, encoder) =
                        slot.insert((display, screen, Encoder::new(region.size)?));
                    (screen, encoder)
                }
                Err(e) => return report(&mut output, e),
            },
        };
        let pixels = match screen.frame_at(region.at) {
            Ok(pixels) => pixels,
            Err(e) => return report(&mut output, e),
        };
        output.write_all(&[READY])?;
        output.flush()?;
        let bytes = encoder.compress(pixels)?;
        ensure!(bytes.len() <= MAX_JPEG, "image exceeds transport limit");
        moving = activity.moving(bytes.len());
        write_bytes(&mut output, &bytes)?;
    }
}

fn report(out: &mut impl Write, error: anyhow::Error) -> Result<()> {
    out.write_all(&[ERROR])?;
    write_bytes(out, error.to_string().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_frames_stop_at_the_declared_length() -> Result<()> {
        let mut pipe = Vec::new();
        write_bytes(&mut pipe, &[0xff, b'\n', 0, 1])?;
        write_bytes(&mut pipe, &[0x80])?;
        let mut input = pipe.as_slice();
        assert_eq!(read_bytes(&mut input, 4)?, [0xff, b'\n', 0, 1]);
        assert_eq!(read_bytes(&mut input, 4)?, [0x80]);
        assert!(input.is_empty());
        assert!(read_bytes(&mut &pipe[..7], 4).is_err());
        assert!(read_bytes(&mut &pipe[..], 3).is_err());
        assert!(read_bytes(&mut &[0; 4][..], MAX_JPEG).is_err());
        assert!(read_bytes(&mut &[255; 4][..], MAX_JPEG).is_err());
        Ok(())
    }
}
