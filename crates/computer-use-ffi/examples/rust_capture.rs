//! Measure the same small JPEG and borrowed BGRA frame as tests/ffi.py
//! using the native Rust types. Both paths keep the desktop connection and
//! reuse one task. Include session I/O in JPEG timing, but never in raw reads.
use anyhow::{Context, Result, ensure};
use desktop_core::{
    Action, Computer, Options, Request,
    desktop::{self, Region, ScreenCapture},
};
use std::{env, path::PathBuf, time::Instant};
use tokio::runtime::Builder;

fn timings(name: &str, mut samples: Vec<f64>) {
    samples.sort_by(f64::total_cmp);
    let n = samples.len();
    let median = (samples[(n - 1) / 2] + samples[n / 2]) / 2.;
    println!(
        "Rust {name} n {n} p50/p95 (ms) {median:.4} {:.4}",
        samples[(95 * n).div_ceil(100) - 1]
    );
}

fn main() -> Result<()> {
    let home = PathBuf::from(
        env::args_os()
            .nth(1)
            .context("provide a private state directory")?,
    );
    let start = Instant::now();
    let pc = Computer::new(home)?;
    let rt = Builder::new_current_thread().enable_all().build()?;
    println!(
        "Rust controller ms {:.4}",
        start.elapsed().as_secs_f64() * 1000.
    );
    let mut first = true;
    for display in desktop::displays()? {
        let mut session = None;
        let mut times = Vec::with_capacity(60);
        for i in 0..62 {
            let start = Instant::now();
            let options = Options {
                session: session.clone(),
                display: Some(display.id.clone()),
                no_cursor: true,
                ..Options::default()
            };
            let tile = Region {
                at: [0, 0],
                size: [64, 48],
            };
            let request = Request::new(Action::ScreenshotRegion(tile), options)?;
            let response = rt.block_on(pc.execute(request)).into_result()?;
            let elapsed = start.elapsed().as_secs_f64() * 1000.;
            ensure!(
                response
                    .jpeg
                    .context("missing JPEG")?
                    .starts_with(&[0xff, 0xd8])
            );
            let id = response.info["session"].as_str().context("missing task")?;
            if let Some(previous) = &session {
                ensure!(previous == id);
            } else {
                session = Some(id.to_string());
            }
            if first {
                println!("Rust first JPEG ms {elapsed:.4}");
                first = false;
            }
            if i > 1 {
                times.push(elapsed);
            }
        }
        timings("JPEG with task", times);
        let area = Region {
            at: display.bounds().at,
            size: [64, 48],
        };
        let mut stream = ScreenCapture::for_region(&display, area)?;
        #[cfg(windows)]
        stream.prepare_stream();
        let mut times = Vec::with_capacity(119);
        for i in 0..120 {
            let start = Instant::now();
            let pixels = stream.frame()?;
            let elapsed = start.elapsed().as_secs_f64() * 1000.;
            ensure!(pixels.len() == 64 * 48 * 4);
            if i != 0 {
                times.push(elapsed);
            }
        }
        timings("borrowed BGRA", times);
    }
    ensure!(!first, "no displays");
    Ok(())
}
