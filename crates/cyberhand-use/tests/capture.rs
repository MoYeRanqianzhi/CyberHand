//! Measure the real in-process screenshot path with a disposable session.
//! Only timings and dimensions are printed. No image leaves process memory.
//! Run `cargo test --release -p cyberhand-use --test capture -- --ignored --nocapture --test-threads=1`.
#![cfg(not(debug_assertions))]

use anyhow::Result;
use cyberhand_use::{
    Action, Computer, Options, Request,
    desktop::{Desktop, ScreenCapture, jpeg},
};
use std::time::{Duration, Instant};

fn report(name: &str, mut times: Vec<Duration>) {
    times.sort_unstable();
    let ms = |d: Duration| d.as_secs_f64() * 1000.;
    println!(
        "{name} n={} p50_ms={:.3} p95_ms={:.3}",
        times.len(),
        ms(times[(times.len() - 1) / 2]),
        ms(times[(times.len() * 95).div_ceil(100) - 1])
    );
}

#[tokio::test]
#[ignore = "requires an interactive desktop, run in release mode with --nocapture"]
async fn measure_screenshots() -> Result<()> {
    const SAMPLES: usize = 40;
    let home = tempfile::tempdir()?;
    let computer = Computer::new(home.path().to_owned())?;
    let mut session = None;
    let mut elapsed = Vec::new();
    for i in 0..=SAMPLES {
        let started = Instant::now();
        let mut req = Request::new(
            Action::Screenshot,
            Options {
                no_cursor: true,
                session: session.clone(),
                ..Options::default()
            },
        )?;
        // An inherited CYBERHAND_SESSION belongs to the caller's store.
        // This benchmark creates its own task in the disposable store.
        if i == 0 {
            req.options.session = None;
        }
        let frame = computer.execute(req).await.into_result()?;
        let took = started.elapsed();
        let bytes = frame.jpeg.as_ref().unwrap();
        assert!(bytes.starts_with(&[0xff, 0xd8]) && bytes.ends_with(&[0xff, 0xd9]));
        let sof = bytes.windows(9).find(|p| p[..2] == [0xff, 0xc0]).unwrap();
        assert_eq!(frame.info["width"], u16::from_be_bytes([sof[7], sof[8]]));
        assert_eq!(frame.info["height"], u16::from_be_bytes([sof[5], sof[6]]));
        assert_eq!(frame.info["cursor"], false);
        if i == 0 {
            println!(
                "screen={}x{} first_ms={:.3}",
                frame.info["width"],
                frame.info["height"],
                took.as_secs_f64() * 1000.
            );
            session = Some(frame.info["session"].as_str().unwrap().to_owned());
        } else {
            elapsed.push(took);
        }
    }
    report("screenshot", elapsed);
    Ok(())
}

#[test]
#[ignore = "requires an interactive desktop, run in release mode with --nocapture"]
fn measure_capture_stages() -> Result<()> {
    // Measure an owned raw frame, a borrowed frame, and the codec separately.
    // These calls never send keyboard or mouse events.
    let desktop = Desktop::open()?;
    let mut stream = ScreenCapture::for_display(desktop.capture_display())?;
    let mut owned = Vec::new();
    let mut borrowed = Vec::new();
    let mut encode = Vec::new();
    let size = stream.size();
    for _ in 0..40 {
        let start = Instant::now();
        let pixels = desktop.pixels()?;
        owned.push(start.elapsed());
        drop(pixels);
        let start = Instant::now();
        let data = stream.frame()?;
        borrowed.push(start.elapsed());
        let start = Instant::now();
        std::hint::black_box(jpeg(data, size)?);
        encode.push(start.elapsed());
    }
    report("owned", owned);
    report("borrowed", borrowed);
    report("jpeg", encode);
    Ok(())
}
