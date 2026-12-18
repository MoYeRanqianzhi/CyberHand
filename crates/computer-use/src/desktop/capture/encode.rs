//! Baseline JPEG can restart its DC predictors on an MCU boundary. Encode
//! complete rows of 4:2:0 MCUs independently, then join their entropy-coded
//! scans into one image. The quantization, chroma samples and DCT blocks
//! stay the same as in a single pass, including the bottom partial row.
use crate::desktop::{JpegEncoder, Point, bgra};
use anyhow::{Context, Result, ensure};
use std::{borrow::Cow, thread};

const MCU: usize = 16;
// One group runs on the capture thread. More bands per group can narrow
// a re-encode to the changing rows without creating more threads.
const MAX_THREADS: usize = 4;
const BAND_PIXELS: usize = 240 * 1024;
const MAX_REFERENCE: usize = 4 << 20;
const CACHE_BYTES: usize = MAX_THREADS * MAX_REFERENCE;

pub(super) struct Encoder {
    size: Point,
    rows: usize,
    group: usize,
    references: usize,
    bands: Vec<Band>,
}

// The output buffer always belongs to the last successful encode. Record
// its exact input only after three equal lengths suggest a quiet band.
// Length is never evidence of equality. Even a one-byte change requires
// encoding the newly captured pixels. Limit all references to 16 MiB per
// worker, drop a changed band immediately, and never copy on a cold read.
struct Band {
    encoder: JpegEncoder,
    reference: Option<Box<[u8]>>,
    repeats: u8,
}

impl Band {
    fn new() -> Result<Self> {
        Ok(Self {
            encoder: JpegEncoder::new()?,
            reference: None,
            repeats: 0,
        })
    }

    fn compress(&mut self, image: turbojpeg::Image<&[u8]>, free: &mut usize) -> Result<()> {
        let pixels = image.pixels;
        let before = self.encoder.output.len();
        let changed = self.reference.take().is_some();
        // A changing strip gives up its place to another quiet strip in
        // the same group. No other thread can claim this group's space.
        *free += usize::from(changed);
        self.encoder.compress(image)?;
        if *free > 0 && !changed && before == self.encoder.output.len() {
            self.repeats += 1;
            if self.repeats == 2 {
                self.reference = Some(pixels.into());
                *free -= 1;
            }
        } else {
            self.repeats = 0;
        }
        Ok(())
    }
}

impl Encoder {
    pub(super) fn new(size: Point) -> Result<Self> {
        let [w, h] = size.map(|n| n as usize);
        let limit = (w * h / BAND_PIXELS).clamp(1, MAX_THREADS);
        let threads = if limit == 1 {
            1
        } else {
            thread::available_parallelism().map_or(1, |n| n.get().min(limit))
        };
        Self::with_bands(size, threads)
    }

    fn with_bands(size: Point, threads: usize) -> Result<Self> {
        let [w, h] = size.map(|n| n as usize);
        // Within the full-frame budget, aim for one strip per 240 Ki
        // pixels and distribute whole strips evenly.
        let fits = w * h <= CACHE_BYTES / 4;
        let count = if threads == 1 {
            1
        } else if fits {
            threads * (w * h).div_ceil(threads * BAND_PIXELS).max(2)
        } else {
            // Each group can retain 4 MiB. Try up to eight strips per
            // group and minimize the MCU rows that still require JPEG
            // work on a quiet screen. Prefer fewer strips on a tie.
            let rows = h.div_ceil(threads * MCU);
            let budget = MAX_REFERENCE / (4 * w * MCU);
            let strips = (2..=8)
                .min_by_key(|&n| {
                    let height = rows.div_ceil(n);
                    (rows.div_ceil(height) - budget / height) * height
                })
                .unwrap();
            threads * strips
        };
        let rows = h.div_ceil(count * MCU) * MCU;
        // DRI stores the number of MCUs between restarts in two bytes.
        // Very wide outputs can still use the ordinary one-pass encoder.
        let rows = if w.div_ceil(MCU) * (rows / MCU) > u16::MAX as usize {
            h
        } else {
            rows
        };
        let count = h.div_ceil(rows);
        let group = count.div_ceil(threads);
        // Charge the final partial strip as a whole one. Smaller frames
        // can keep every strip, subject to the single-reference limit.
        let bytes = w * rows.min(h) * 4;
        let references = if fits && bytes <= MAX_REFERENCE {
            group
        } else {
            MAX_REFERENCE / bytes
        };
        let bands = (0..count).map(|_| Band::new()).collect::<Result<_>>()?;
        Ok(Self {
            size,
            rows,
            group,
            references,
            bands,
        })
    }

    pub(super) fn compress(&mut self, pixels: &[u8]) -> Result<Cow<'_, [u8]>> {
        let image = bgra(pixels, self.size)?;
        let (width, height, pitch) = (image.width, image.height, image.pitch);
        if self.bands.len() == 1 {
            let band = &mut self.bands[0];
            if band.reference.as_deref() != Some(pixels) {
                let mut free = self.references - usize::from(band.reference.is_some());
                band.compress(image, &mut free)?;
            }
            return Ok(Cow::Borrowed(&band.encoder.output));
        }
        // The native mapping remains on the capture thread. Scoped joins
        // cover early returns too, so an error cannot race the next read.
        let completed = thread::scope(|scope| -> Result<bool> {
            // Start known encodes before comparing quiet bands. On a
            // partially changing desktop the comparisons and JPEG work
            // can then overlap regardless of which edge has moved.
            let stride = self.rows * pitch;
            let mut parts: Vec<_> = self
                .bands
                .chunks_mut(self.group)
                .zip(pixels.chunks(self.group * stride))
                .map(|(bands, data)| {
                    let used = bands.iter().filter(|b| b.reference.is_some()).count();
                    (used == bands.len(), self.references - used, bands, data)
                })
                .collect();
            parts.sort_unstable_by_key(|(quiet, ..)| *quiet);
            let last = parts.len() - 1;
            let mut jobs = Vec::new();
            for (index, (quiet, mut free, bands, data)) in parts.into_iter().enumerate() {
                // Peeking skips identical strips once, without spawning a
                // thread for an unchanged group. The first differing strip
                // stays in the iterator for the encoder.
                let mut pending = bands
                    .iter_mut()
                    .zip(data.chunks(stride))
                    .filter(|(band, chunk)| band.reference.as_deref() != Some(*chunk))
                    .peekable();
                if quiet && pending.peek().is_none() {
                    continue;
                }
                let encode = move || -> Result<()> {
                    for (band, chunk) in pending {
                        band.compress(
                            turbojpeg::Image {
                                pixels: chunk,
                                height: chunk.len() / pitch,
                                ..image
                            },
                            &mut free,
                        )?;
                    }
                    Ok(())
                };
                if index == last {
                    encode()?;
                    break;
                }
                let Ok(job) = thread::Builder::new().spawn_scoped(scope, encode) else {
                    // A host may impose a strict thread quota. The scope
                    // joins any bands already started before the retry.
                    return Ok(false);
                };
                jobs.push(job);
            }
            for job in jobs {
                job.join()
                    .map_err(|_| anyhow::anyhow!("JPEG encoder panicked"))??;
            }
            Ok(true)
        })?;
        if !completed {
            *self = Self::with_bands(self.size, 1)?;
            return self.compress(pixels);
        }
        let interval = (width.div_ceil(MCU) * (self.rows / MCU)) as u16;
        Ok(Cow::Owned(join(&self.bands, height as u16, interval)?))
    }
}

// Only parse the length-delimited header generated by our own compressor.
// Marker bytes can also occur inside a segment, so a byte search would
// mistake e.g. quantization values for the start of a frame or scan.
fn header(bytes: &[u8]) -> Result<(usize, usize, usize)> {
    ensure!(bytes.starts_with(&[0xff, 0xd8]), "missing JPEG start");
    let mut pos = 2;
    let mut height = None;
    while let Some(&[0xff, marker, a, b]) = bytes.get(pos..pos + 4) {
        let len = usize::from(u16::from_be_bytes([a, b]));
        let end = pos + 2 + len;
        ensure!(len >= 2 && end <= bytes.len(), "invalid JPEG segment");
        match marker {
            0xc0 if len >= 8 => height = Some(pos + 5),
            0xda => return Ok((height.context("missing baseline JPEG frame")?, pos, end)),
            0xe0 | 0xdb | 0xc4 => {}
            _ => anyhow::bail!("unexpected JPEG marker {marker:#x}"),
        }
        pos = end;
    }
    anyhow::bail!("missing JPEG scan")
}

fn join(bands: &[Band], height: u16, interval: u16) -> Result<Vec<u8>> {
    let first = &bands[0].encoder.output;
    let (field, scan, start) = header(first)?;
    let mut result = Vec::with_capacity(bands.iter().map(|b| b.encoder.output.len()).sum());
    result.extend_from_slice(&first[..scan]);
    result[field..field + 2].copy_from_slice(&height.to_be_bytes());
    result.extend_from_slice(&[0xff, 0xdd, 0, 4]);
    result.extend_from_slice(&interval.to_be_bytes());
    result.extend_from_slice(&first[scan..start]);
    for (index, band) in bands.iter().enumerate() {
        let bytes = &band.encoder.output;
        // Only the last band's height may differ. The entire remainder of
        // the header must match, including both sets of coding tables.
        ensure!(
            bytes.len() >= start + 2
                && bytes[..field] == first[..field]
                && bytes[field + 2..start] == first[field + 2..start]
                && bytes.ends_with(&[0xff, 0xd9]),
            "incompatible JPEG bands"
        );
        if index > 0 {
            result.extend_from_slice(&[0xff, 0xd0 + ((index - 1) % 8) as u8]);
        }
        result.extend_from_slice(&bytes[start..bytes.len() - 2]);
    }
    result.extend_from_slice(&[0xff, 0xd9]);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::jpeg;

    // Measure both the scan assembly and the actual savings on fresh,
    // partially changed and identical BGRA inputs. Return a Rust-owned
    // image in both cases, as required for an in-process screenshot.
    #[cfg(not(debug_assertions))]
    #[test]
    #[ignore = "release JPEG band benchmark on synthetic frames"]
    fn measure_jpeg_bands() -> Result<()> {
        use std::{hint::black_box, time::Instant};

        for size @ [w, h] in [[1280, 800], [2560, 1600], [3840, 2160], [4096, 2160]] {
            let mut pixels = vec![245; (w * h * 4) as usize];
            for (i, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (x, y) = (i % w as usize, i / w as usize);
                if x < w as usize / 2 && x % 11 < 4 && y % 19 < 10 {
                    p[..3].fill(32);
                } else if x >= w as usize * 3 / 4 {
                    p[0] = (i.wrapping_mul(2_654_435_761) >> 24) as u8;
                    p[1] = (x / 16) as u8;
                }
            }
            let mut single = JpegEncoder::new()?;
            for change in ["all", "top", "bottom", "none"] {
                let mut bands = Encoder::new(size)?;
                let mut alternate = pixels.clone();
                // Fill complete rows to exercise the right edge and the
                // last partial MCU without timing any input generation.
                let strip = w as usize * 32 * 4;
                let last = alternate.len() - strip;
                match change {
                    "all" => {
                        for pixel in alternate.chunks_exact_mut(4) {
                            pixel[0] = 255 - pixel[0];
                        }
                    }
                    "top" => alternate[..strip].fill(50),
                    "bottom" => alternate[last..].fill(50),
                    _ => {}
                }
                let mut times = [Vec::new(), Vec::new()];
                for i in 0..44 {
                    let frame = black_box(if i % 2 == 0 { &pixels } else { &alternate });
                    // Reverse the order every pair so that each encoder
                    // sees each frame both first and second.
                    let order = if i % 4 < 2 { [0, 1] } else { [1, 0] };
                    for path in order {
                        let start = Instant::now();
                        let encoded = if path == 0 {
                            single.encode(bgra(frame, size)?)?
                        } else {
                            bands.compress(frame)?.into_owned()
                        };
                        if i >= 4 {
                            times[path].push(start.elapsed());
                        }
                        black_box(encoded);
                    }
                }
                for (path, mut samples) in ["single", "bands"].into_iter().zip(times) {
                    samples.sort_unstable();
                    let ms = |i: usize| samples[i].as_secs_f64() * 1000.;
                    println!(
                        "{w}x{h} change={change} {path} n=40 p50_ms={:.3} p95_ms={:.3}",
                        ms(19),
                        ms(37)
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn restart_boundaries_match_one_pass_pixels() -> Result<()> {
        // Include exact MCU multiples, a single bottom row, an odd right
        // edge, wrapped RST markers and a short final group. The larger
        // frame needs more than eight strips to cover its full height.
        for (w, h) in [
            (48, 64),
            (67, 65),
            (223, 193),
            (113, 49),
            (1, 33),
            (1920, 1080),
        ] {
            let size = [w, h];
            let mut encoder = Encoder::with_bands(size, MAX_THREADS)?;
            let mut pixels = vec![0; (w * h * 4) as usize];
            for seed in [0, 7, 1, 0] {
                for (i, byte) in pixels.iter_mut().enumerate() {
                    *byte = (i.wrapping_mul(2_654_435_761).wrapping_mul(seed) >> 24) as u8;
                }
                let expected = jpeg(&pixels, size)?;
                let encoded = encoder.compress(&pixels)?;
                assert!(encoded.windows(2).any(|pair| pair == [0xff, 0xdd]));
                let meta = turbojpeg::read_header(&encoded)?;
                assert_eq!([meta.width as i32, meta.height as i32], size);
                assert_eq!(meta.subsamp, turbojpeg::Subsamp::Sub2x2);
                let rgb = |data: &[u8]| turbojpeg::decompress(data, turbojpeg::PixelFormat::RGB);
                assert_eq!(rgb(&encoded)?.pixels, rgb(&expected)?.pixels);
            }
        }
        Ok(())
    }

    #[test]
    fn same_length_is_only_a_hint_for_retaining_pixels() -> Result<()> {
        let size = [32, 32];
        let a = vec![0; 32 * 32 * 4];
        let dark = jpeg(&a, size)?;
        // Find two different solid colors of the same compressed length
        // without depending on the exact bitstream of a codec version.
        let (b, light) = (1..=255)
            .find_map(|gray| {
                let pixels = vec![gray; a.len()];
                let data = jpeg(&pixels, size).ok()?;
                (data.len() == dark.len() && data != dark).then_some((pixels, data))
            })
            .unwrap();
        let mut encoder = Encoder::new(size)?;
        for (pixels, expected) in [(&a, &dark), (&b, &light)] {
            assert_eq!(encoder.compress(pixels)?.as_ref(), expected);
            assert!(encoder.bands[0].reference.is_none());
        }
        assert_eq!(encoder.compress(&a)?.as_ref(), dark);
        assert_eq!(encoder.bands[0].reference.as_deref(), Some(a.as_slice()));
        assert_eq!(encoder.compress(&a)?.as_ref(), dark);
        assert_eq!(encoder.compress(&b)?.as_ref(), light);
        assert!(encoder.bands[0].reference.is_none());
        Ok(())
    }

    #[test]
    fn one_pixel_invalidates_only_its_band() -> Result<()> {
        let size = [67, 99];
        let mut encoder = Encoder::with_bands(size, MAX_THREADS)?;
        let mut pixels = vec![0; 67 * 99 * 4];
        for _ in 0..4 {
            encoder.compress(&pixels)?;
        }
        assert!(encoder.bands.len() > MAX_THREADS);
        assert!(encoder.bands.iter().all(|b| b.reference.is_some()));
        // Touch nonadjacent bands, including the partial final row.
        // Mix previously compressed and unchanged data in the same scan.
        let mut quiet = vec![2; encoder.bands.len()];
        for y in [98, 0, 64, 32, 98] {
            let offset = (y * 67 + 66) * 4;
            pixels[offset] ^= 255;
            quiet.iter_mut().for_each(|n| *n += 1);
            quiet[y / encoder.rows] = 0;
            let actual = encoder.compress(&pixels)?;
            let expected = jpeg(&pixels, size)?;
            let rgb = |bytes: &[u8]| turbojpeg::decompress(bytes, turbojpeg::PixelFormat::RGB);
            assert_eq!(rgb(&actual)?.pixels, rgb(&expected)?.pixels);
            for (band, &frames) in encoder.bands.iter().zip(&quiet) {
                assert_eq!(band.reference.is_some(), frames >= 2);
            }
        }
        Ok(())
    }

    #[test]
    fn large_bands_never_keep_an_unbounded_second_frame() -> Result<()> {
        for height in [1024, 1025] {
            let mut encoder = Encoder::with_bands([1024, height], 1)?;
            let pixels = vec![31; 4096 * height as usize];
            for _ in 0..4 {
                encoder.compress(&pixels)?;
            }
            assert_eq!(
                encoder.bands[0].reference.is_some(),
                pixels.len() <= MAX_REFERENCE
            );
        }
        Ok(())
    }

    #[test]
    fn groups_bound_parallelism_and_retained_pixels() -> Result<()> {
        for size @ [w, h] in [
            [2560, 1600],
            [2880, 1800],
            [3440, 1440],
            [3840, 2160],
            [3840, 2400],
            [4096, 2161],
            [5120, 2880],
            [7680, 4320],
        ] {
            for threads in 1..=MAX_THREADS {
                let encoder = Encoder::with_bands(size, threads)?;
                assert!(encoder.bands.len().div_ceil(encoder.group) <= threads);
                let bytes: usize = encoder
                    .bands
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| i % encoder.group < encoder.references)
                    .map(|(i, _)| {
                        (h as usize - i * encoder.rows).min(encoder.rows) * w as usize * 4
                    })
                    .sum();
                assert!(bytes <= CACHE_BYTES);
                if threads == MAX_THREADS && w <= 5120 {
                    // A split too coarse to fit a single strip would
                    // disable reuse even on an entirely quiet desktop.
                    assert!(bytes >= CACHE_BYTES * 3 / 4, "{size:?}: {bytes}");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn quiet_strips_can_replace_a_changing_reference() -> Result<()> {
        // Exercise a one-strip budget on a small image, with two strips
        // per group and a partial final MCU. Alternate which strip changes.
        let size = [67, 193];
        let mut encoder = Encoder::with_bands(size, 2)?;
        assert_eq!(encoder.group, 2);
        encoder.references = 1;
        let mut pixels = vec![0; 67 * 193 * 4];
        for _ in 0..3 {
            encoder.compress(&pixels)?;
        }
        for moving in [0, 1, 0] {
            assert!(encoder.bands[moving].reference.is_some());
            for _ in 0..4 {
                pixels[moving * encoder.rows * 67 * 4] ^= 255;
                let encoded = encoder.compress(&pixels)?;
                let expected = jpeg(&pixels, size)?;
                let rgb = |data: &[u8]| turbojpeg::decompress(data, turbojpeg::PixelFormat::RGB);
                assert_eq!(rgb(&encoded)?.pixels, rgb(&expected)?.pixels);
                for group in encoder.bands.chunks(encoder.group) {
                    assert!(group.iter().filter(|b| b.reference.is_some()).count() <= 1);
                }
            }
            assert!(encoder.bands[1 - moving].reference.is_some());
        }
        Ok(())
    }

    #[test]
    fn thumbnails_and_oversized_restart_intervals_use_one_pass() -> Result<()> {
        let size = [320, 200];
        let mut encoder = Encoder::new(size)?;
        let pixels = vec![50; 320 * 200 * 4];
        assert_eq!(encoder.compress(&pixels)?.as_ref(), jpeg(&pixels, size)?);
        assert!(encoder.compress(&pixels[1..]).is_err());
        let wide = Encoder::with_bands([32768, 4096], MAX_THREADS)?;
        assert_eq!(wide.bands.len(), 1);
        Ok(())
    }
}
