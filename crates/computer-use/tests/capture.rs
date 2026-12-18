//! Measure the in-process screenshot path and compare the JPEG codecs.
//! Only aggregate measurements are printed. No image leaves process memory.
//! Run `cargo test --release -p cyberhand-computer-use --test capture -- --ignored --nocapture --test-threads=1`.
#![cfg(not(debug_assertions))]

use anyhow::Result;
use cyberhand_computer_use::{
    Action, Computer, Options, Request,
    desktop::{Desktop, Region, ScreenCapture, jpeg},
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

// Keep the reference encoder in the test binary only. Both paths start
// from the exact same BGRA slice and return an independent Rust Vec.
fn reference_jpeg(data: &[u8], [width, height]: [i32; 2]) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    jpeg_encoder::Encoder::new(&mut bytes, 85).encode(
        data,
        width.try_into()?,
        height.try_into()?,
        jpeg_encoder::ColorType::Bgra,
    )?;
    Ok(bytes)
}

fn compare_codecs(label: &str, data: &[u8], size: [i32; 2]) -> Result<()> {
    let codecs = [reference_jpeg, jpeg];
    let names = ["jpeg-encoder", "libjpeg-turbo"];
    let mut timings = [Vec::new(), Vec::new()];
    // Decode the warm-up frame outside the timed region. Report mean
    // absolute RGB error alongside size to expose quality/speed tradeoffs.
    for (name, encode) in names.iter().zip(codecs) {
        let bytes = encode(data, size)?;
        let header = turbojpeg::read_header(&bytes)?;
        assert_eq!([header.width as i32, header.height as i32], size);
        assert_eq!(header.subsamp, turbojpeg::Subsamp::Sub2x2);
        let decoded = turbojpeg::decompress(&bytes, turbojpeg::PixelFormat::BGRA)?;
        let error: u64 = decoded
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .zip(data.as_chunks::<4>().0)
            .map(|(a, b)| (0..3).map(|i| u64::from(a[i].abs_diff(b[i]))).sum::<u64>())
            .sum();
        let mae = error as f64 / (header.width * header.height * 3) as f64;
        println!("{label} {name} bytes={} rgb_mae={mae:.4}", bytes.len());
    }
    // Alternate the order to reduce bias from warm caches and CPU clocks.
    for _ in 0..20 {
        for i in [0, 1, 1, 0] {
            let start = Instant::now();
            let bytes = codecs[i](std::hint::black_box(data), size)?;
            timings[i].push(start.elapsed());
            std::hint::black_box(bytes);
        }
    }
    for (name, times) in names.iter().zip(timings) {
        report(&format!("{label} {name}"), times);
    }
    Ok(())
}

#[test]
#[ignore = "release JPEG benchmark on synthetic images, no desktop required"]
fn compare_jpeg_codecs() -> Result<()> {
    // A fixed bitmap alphabet avoids installed fonts and platform-dependent
    // rasterizers. A mixed frame also contains gradients with fine detail.
    const GLYPHS: [u16; 4] = [
        0b111_001_001_101_111, // J
        0b111_101_111_100_100, // P
        0b111_100_110_100_111, // E
        0b111_100_101_101_111, // G
    ];
    let size = [1280, 800];
    let mut pixels = vec![245; 1280 * 800 * 4];
    compare_codecs("solid", &pixels, size)?;
    for label in ["tiles", "text", "mixed"] {
        for (i, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (i % 1280, i / 1280);
            let glyph = GLYPHS[(x / 9) % 4];
            let (col, row) = (x % 9 / 2, y % 15 / 2);
            let ink = col < 3 && row < 5 && (glyph >> (14 - row * 3 - col)) & 1 == 1;
            let color = if label == "tiles" || (label == "mixed" && x >= 640 && y < 400) {
                let tile = x / 143 + 9 * (y / 113);
                [(tile * 31) as u8, (tile * 101) as u8, (tile * 197) as u8]
            } else if label == "mixed" && x >= 640 {
                let detail = (i.wrapping_mul(2654435761) >> 24) & 31;
                [
                    (x / 4 + detail) as u8,
                    (y / 3 + detail) as u8,
                    (x / 7 + y / 5) as u8,
                ]
            } else if ink {
                [40, 26, 21]
            } else {
                [248, 247, 245]
            };
            pixel[..3].copy_from_slice(&color);
        }
        compare_codecs(label, &pixels, size)?;
    }
    Ok(())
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
        let header = turbojpeg::read_header(bytes)?;
        assert_eq!(frame.info["width"], header.width);
        assert_eq!(frame.info["height"], header.height);
        assert_eq!(header.subsamp, turbojpeg::Subsamp::Sub2x2);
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

#[tokio::test]
#[ignore = "requires an interactive desktop, run in release mode with --nocapture"]
async fn measure_moving_regions() -> Result<()> {
    // Fixed and panning workloads visit the same two rectangles equally
    // often. Also change each dimension by one pixel to exercise a new
    // stride while keeping image detail and encode work comparable.
    let desktop = Desktop::open()?;
    let display = desktop.capture_display();
    for [w, h] in [[32, 32], [320, 200], [1280, 800]] {
        if display.width < 2 * w || display.height < h {
            continue;
        }
        for (moving, resize) in [(false, false), (true, false), (true, true)] {
            let mut times = Vec::new();
            let mut first = Vec::new();
            for side in [0, 1] {
                let home = tempfile::tempdir()?;
                let computer = Computer::new(home.path().to_owned())?;
                let mut session = None;
                for i in 0..=40 {
                    let right = if moving { (side + i) % 2 } else { side };
                    let at = display.desktop_point([right * w, 0])?;
                    let size = if resize && right == 1 {
                        [w - 1, h - 1]
                    } else {
                        [w, h]
                    };
                    let start = Instant::now();
                    let mut request = Request::new(
                        Action::ScreenshotRegion(Region { at, size }),
                        Options {
                            no_cursor: true,
                            session: session.clone(),
                            ..Options::default()
                        },
                    )?;
                    if i == 0 {
                        request.options.session = None;
                    }
                    let frame = computer.execute(request).await.into_result()?;
                    let elapsed = start.elapsed();
                    assert_eq!(frame.info["origin"], serde_json::json!(at));
                    let header = turbojpeg::read_header(frame.jpeg.as_ref().unwrap())?;
                    assert_eq!([header.width as i32, header.height as i32], size);
                    if i == 0 {
                        session = Some(frame.info["session"].as_str().unwrap().to_owned());
                        first.push(elapsed.as_secs_f64() * 1000.);
                    } else {
                        times.push(elapsed);
                    }
                }
            }
            report(
                &format!("{w}x{h} moving={moving} resize={resize} first_ms={first:.3?}"),
                times,
            );
        }
    }
    Ok(())
}

// Each sample owns a fresh connection, including teardown. Keep the
// stop listener armed only for one poll and never inject input. The
// capture case includes the first validated pixel read and no JPEG.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires a private X11 desktop, run in release mode with --nocapture"]
async fn measure_x11_connections() -> Result<()> {
    use cyberhand_computer_use::{config::Stop, desktop::displays};
    let display = displays()?.remove(0);
    let region = Region {
        at: display.origin,
        size: [320, 200],
    };
    let stop = Stop::default();
    let mut input = Vec::new();
    let mut capture = Vec::new();
    for _ in 0..240 {
        let start = Instant::now();
        {
            let desktop = Desktop::open()?;
            tokio::select! {
                biased;
                result = desktop.monitor(&stop) => result?,
                _ = std::future::ready(()) => {}
            }
        }
        input.push(start.elapsed());
        let start = Instant::now();
        {
            let mut screen = ScreenCapture::for_region(&display, region)?;
            assert_eq!(screen.frame()?.len(), 320 * 200 * 4);
        }
        capture.push(start.elapsed());
    }
    report("X11 input with stop listener", input);
    report("X11 first 320x200 frame", capture);
    Ok(())
}

#[test]
#[ignore = "requires an interactive desktop, run in release mode with --nocapture"]
fn measure_capture_stages() -> Result<()> {
    // A fresh stream includes native connection and surface setup. Report
    // its first read separately from steady-state reads on that same stream.
    // All captures stay in memory and never send keyboard or mouse events.
    let desktop = Desktop::open()?;
    let display = desktop.capture_display();
    for size in [[320, 200], display.size()] {
        if size[0] > display.width || size[1] > display.height {
            continue;
        }
        let region = Region {
            at: display.origin,
            size,
        };
        let label = format!("{}x{}", size[0], size[1]);
        let start = Instant::now();
        let mut stream = ScreenCapture::for_region(display, region)?;
        let opened = start.elapsed();
        let start = Instant::now();
        let pixels = stream.frame()?;
        let first = start.elapsed();
        assert_eq!(pixels.len(), (size[0] * size[1]) as usize * 4);
        println!(
            "{label} open_ms={:.3} first_frame_ms={:.3}",
            opened.as_secs_f64() * 1000.,
            first.as_secs_f64() * 1000.
        );
        let mut borrowed = Vec::new();
        let mut encode = Vec::new();
        for _ in 0..40 {
            let start = Instant::now();
            let data = stream.frame()?;
            borrowed.push(start.elapsed());
            let start = Instant::now();
            std::hint::black_box(jpeg(data, size)?);
            encode.push(start.elapsed());
        }
        report(&format!("{label} borrowed"), borrowed);
        report(&format!("{label} jpeg"), encode);
        #[cfg(windows)]
        if size == display.size() {
            // Include startup and fallback reads. A static output or an
            // unsupported driver may serve every request through GDI.
            stream.prepare_stream();
            let mut prepared = Vec::new();
            for _ in 0..40 {
                let start = Instant::now();
                let data = stream.frame()?;
                prepared.push(start.elapsed());
                assert_eq!(data.len(), (size[0] * size[1]) as usize * 4);
                // Consume the bytes just as in the baseline. The interval
                // between reads affects whether a new presentation exists.
                std::hint::black_box(jpeg(data, size)?);
            }
            report(&format!("{label} prepared"), prepared);
        }
    }
    // Isolate the separately owned path. Its allocations should not evict
    // the borrowed stream's surface from cache between repeated reads.
    let mut owned = Vec::new();
    for i in 0..=40 {
        let start = Instant::now();
        let pixels = desktop.pixels()?;
        let elapsed = start.elapsed();
        assert_eq!(
            pixels.len(),
            display.width as usize * display.height as usize * 4
        );
        if i == 0 {
            println!("owned first_frame_ms={:.3}", elapsed.as_secs_f64() * 1000.);
        } else {
            owned.push(elapsed);
        }
    }
    report("owned", owned);
    Ok(())
}
