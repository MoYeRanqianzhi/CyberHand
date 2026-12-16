//! FFmpeg captures the primary desktop straight into a low-latency H.264
//! encoder. No webcam, microphone, intermediate JPEG or temporary video file.
use crate::desktop::Point;
use anyhow::{Context, Result, bail, ensure};
use std::{cell::Cell, env, process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, process::Command};
use webrtc::{
    media::Sample, track::track_local::track_local_static_sample::TrackLocalStaticSample,
};

const FPS: u32 = 15;
const AUD: &[u8] = &[0, 0, 0, 1, 9];
const MAX_FRAME: usize = 16 << 20;

fn encoder([w, h]: Point) -> Result<Command> {
    // The working directory belongs to the calling agent. Do not run an
    // arbitrary ffmpeg.exe that happens to be checked into that directory.
    let program = env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .map(|p| {
            p.join(if cfg!(windows) {
                "ffmpeg.exe"
            } else {
                "ffmpeg"
            })
        })
        .find(|p| p.is_file())
        .context("Skydive requires FFmpeg with libx264 on PATH")?;
    let mut cmd = Command::new(program);
    cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error"]);
    #[cfg(windows)]
    let input = {
        cmd.creation_flags(0x08000000);
        cmd.args(["-f", "gdigrab", "-offset_x", "0", "-offset_y", "0"]);
        String::from("desktop")
    };
    #[cfg(target_os = "linux")]
    let input = {
        cmd.args(["-f", "x11grab"]);
        env::var("DISPLAY").context("missing X11 DISPLAY")?
    };
    cmd.args([
        "-draw_mouse",
        "0",
        "-framerate",
        &FPS.to_string(),
        "-video_size",
        &format!("{w}x{h}"),
        "-i",
        &input,
        "-an",
        "-vf",
        "pad=ceil(iw/2)*2:ceil(ih/2)*2",
        "-pix_fmt",
        "yuv420p",
        "-c:v",
        "libx264",
        "-profile:v",
        "baseline",
        "-preset",
        "ultrafast",
        "-tune",
        "zerolatency",
        "-x264-params",
        "aud=1:repeat-headers=1",
        "-g",
        &FPS.to_string(),
        "-b:v",
        "2500k",
        "-maxrate",
        "4M",
        "-bufsize",
        "1M",
        "-f",
        "h264",
        "pipe:1",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .kill_on_drop(true);
    Ok(cmd)
}

// Each AUD starts one access unit. Keep its SPS, PPS and all slices in a
// single RTP sample, even when a pipe read splits the delimiter itself.
#[derive(Default)]
struct Units {
    buffer: Vec<u8>,
    scan: usize,
}
impl Units {
    fn next(&mut self) -> Result<Option<Vec<u8>>> {
        let start = self.scan.max(1).min(self.buffer.len());
        if let Some(offset) = self.buffer[start..]
            .windows(AUD.len())
            .position(|b| b == AUD)
        {
            let end = start + offset;
            ensure!(end <= MAX_FRAME, "oversized H.264 frame");
            self.scan = 1;
            let tail = self.buffer.split_off(end);
            return Ok(Some(std::mem::replace(&mut self.buffer, tail)));
        }
        ensure!(
            self.buffer.len() <= MAX_FRAME,
            "missing H.264 access unit delimiter"
        );
        self.scan = self.buffer.len().saturating_sub(AUD.len() - 1);
        Ok(None)
    }
}

pub(super) async fn stream(
    size: Point,
    track: &TrackLocalStaticSample,
    frames: &Cell<usize>,
) -> Result<super::Finish> {
    let mut child = encoder(size)?.spawn().context("start FFmpeg")?;
    let mut stdout = child.stdout.take().unwrap();
    let mut units = Units::default();
    loop {
        if stdout.read_buf(&mut units.buffer).await? == 0 {
            let status = child.wait().await?;
            bail!("screen encoder stopped ({status}), check display and FFmpeg libx264");
        }
        while let Some(data) = units.next()? {
            track
                .write_sample(&Sample {
                    data: data.into(),
                    duration: Duration::from_nanos(1_000_000_000 / FPS as u64),
                    ..Default::default()
                })
                .await?;
            frames.set(frames.get() + 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_every_byte_without_separating_slices() -> Result<()> {
        let a = [AUD, &[0xf0, 0, 0, 1, 7, 13, 0, 0, 1, 5, 2, 3]].concat();
        let b = [AUD, &[0x10, 0, 0, 1, 1, 7]].concat();
        let stream = [a.as_slice(), b.as_slice(), AUD].concat();
        for step in 1..=stream.len() {
            let mut units = Units::default();
            let mut got = vec![];
            for bytes in stream.chunks(step) {
                units.buffer.extend_from_slice(bytes);
                while let Some(data) = units.next()? {
                    got.push(data)
                }
            }
            assert_eq!(got, [&a, &b].map(|v| v.clone()));
            assert_eq!(units.buffer, AUD);
        }
        Ok(())
    }
}
