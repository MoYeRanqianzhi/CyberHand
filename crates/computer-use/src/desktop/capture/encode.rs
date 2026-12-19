//! Baseline JPEG can restart its DC predictors on an MCU boundary. Encode
//! complete rows of 4:2:0 MCUs independently, then join their entropy-coded
//! scans into one image. The quantization, chroma samples and DCT blocks
//! stay the same as in a single pass, including the bottom partial row.
use crate::desktop::{JpegEncoder, Point, bgra};
use anyhow::{Context, Result, ensure};
use std::{borrow::Cow, ops::Range, thread};

const MCU: usize = 16;
// One group runs on the capture thread. More bands per group can narrow
// a re-encode to the changing rows without creating more threads.
const MAX_THREADS: usize = 4;
const BAND_PIXELS: usize = 240 * 1024;
const MAX_REFERENCE: usize = 4 << 20;
const CACHE_BYTES: usize = MAX_THREADS * MAX_REFERENCE;
// Flat runs compare against the preceding BGRA pixel. A 64-byte span
// can also match the previous row between columns of glyphs.
const FLAT: usize = 96 * 4;
const COLUMN: usize = 16 * 4;

pub(super) struct Encoder {
    size: Point,
    rows: usize,
    group: usize,
    group_bytes: usize,
    bands: Vec<Band>,
}

// A reference hit compares the entire range, often several MiB. On
// Windows x64, reduce four AVX2 comparisons to a single branch. The
// position of a differing byte is irrelevant to reference validity.
// Keep the platform comparison for short slices and other targets.
#[cfg(all(windows, target_arch = "x86_64"))]
#[target_feature(enable = "avx2")]
fn equal_avx2(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let (left, tail) = a.as_chunks::<128>();
    let (right, end) = b.as_chunks::<128>();
    for (x, y) in left.iter().zip(right) {
        let mask: i32;
        // SAFETY: Each operand spans a full 128-byte block.
        // Unaligned loads also handle overlapping rows. Reuse
        // the four volatile registers for the equality masks.
        unsafe {
            std::arch::asm!(
                "vmovdqu ymm0, [{x}]",
                "vmovdqu ymm1, [{x} + 32]",
                "vmovdqu ymm2, [{x} + 64]",
                "vmovdqu ymm3, [{x} + 96]",
                "vpcmpeqd ymm0, ymm0, [{y}]",
                "vpcmpeqd ymm1, ymm1, [{y} + 32]",
                "vpcmpeqd ymm2, ymm2, [{y} + 64]",
                "vpcmpeqd ymm3, ymm3, [{y} + 96]",
                "vpand ymm0, ymm0, ymm1",
                "vpand ymm2, ymm2, ymm3",
                "vpand ymm0, ymm0, ymm2",
                "vpmovmskb {mask:e}, ymm0",
                x = in(reg) x.as_ptr(), y = in(reg) y.as_ptr(),
                mask = lateout(reg) mask,
                out("ymm0") _, out("ymm1") _, out("ymm2") _, out("ymm3") _,
                options(pure, readonly, nostack, preserves_flags),
            );
        }
        if mask != -1 {
            return false;
        }
    }
    // Column references end on 64-byte boundaries. Compare the
    // possible final half-block without calling memcmp for it.
    let (a, tail) = tail.as_chunks::<64>();
    let (b, end) = end.as_chunks::<64>();
    (a.is_empty() || a[0] == b[0]) && (tail.is_empty() || tail == end)
}

fn equal(a: &[u8], b: &[u8]) -> bool {
    #[cfg(all(windows, target_arch = "x86_64"))]
    if a.len() >= 64 && std::is_x86_feature_detected!("avx2") {
        // SAFETY: AVX2 support is checked before entering this function.
        return unsafe { equal_avx2(a, b) };
    }
    a == b
}

// A run with a four-byte stride is uniform by induction. Broadcasting
// its predecessor avoids loading the same pixels a second time from a
// slightly shifted address. All four bytes, including padding, count.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn solid(color: &[u8; 4], pixels: &[u8]) -> bool {
    // Most textured areas can be rejected without a single vector load.
    if pixels.last_chunk() != Some(color) {
        return false;
    }
    let splat = std::arch::x86_64::_mm256_set1_epi32(i32::from_le_bytes(*color));
    let (blocks, tail) = pixels.as_chunks::<128>();
    for block in blocks {
        let mask: i32;
        // SAFETY: Each unaligned load stays inside this 128-byte block.
        // Each equal pixel produces 32 set bits. AND combines the four
        // comparisons without allowing differences in any lane to cancel.
        unsafe {
            std::arch::asm!(
                "vpcmpeqd ymm0, {color}, [{p}]",
                "vpcmpeqd ymm1, {color}, [{p} + 32]",
                "vpcmpeqd ymm2, {color}, [{p} + 64]",
                "vpcmpeqd ymm3, {color}, [{p} + 96]",
                "vpand ymm0, ymm0, ymm1",
                "vpand ymm2, ymm2, ymm3",
                "vpand ymm0, ymm0, ymm2",
                "vpmovmskb {mask:e}, ymm0",
                color = in(ymm_reg) splat,
                p = in(reg) block.as_ptr(),
                mask = lateout(reg) mask,
                out("ymm0") _, out("ymm1") _, out("ymm2") _, out("ymm3") _,
                options(pure, readonly, nostack, preserves_flags),
            );
        }
        if mask != -1 {
            return false;
        }
    }
    // Whole 384-byte runs end on a block boundary. Never accept an
    // unchecked suffix if the unit changes.
    tail.chunks(4).all(|pixel| pixel == color)
}

// Text and margins often repeat a full scanline. A panel can break
// every row while leaving flat colors or whole columns unchanged.
// Omit only ranges that can be proved equal to an earlier range by
// a byte comparison on each fresh frame.
struct Reference {
    data: Box<[u8]>,
    repeats: Box<[Range<u16>]>,
    unit: usize,
    distance: usize,
}

impl Reference {
    fn new(pixels: &[u8], pitch: usize, limit: usize) -> Option<Self> {
        // A small saving isn't worth fragmenting every future comparison.
        // Skip the scan entirely for thumbnails and narrow columns.
        if pixels.len() >= 256 << 10
            && pitch >= 256
            && let Some(saved) = Self::compact(pixels, pitch, limit.min(pixels.len() / 4 * 3))
        {
            return Some(saved);
        }
        (pixels.len() <= limit).then(|| Self {
            data: pixels.into(),
            repeats: Box::default(),
            unit: pitch,
            distance: pitch,
        })
    }

    fn compact(pixels: &[u8], pitch: usize, mut limit: usize) -> Option<Self> {
        // Prefer long runs. First compare whole rows, then look for a
        // single repeated BGRA value, then try spans in the row above.
        // Half of a 3840 by 2160 frame fits in the cache, so stop at
        // that ratio instead of scanning every quiet strip three times.
        let mut best = None;
        for (unit, distance) in [(pitch, pitch), (FLAT, 4), (COLUMN, pitch)] {
            if unit > pitch {
                break;
            }
            let Some((size, repeats)) = Self::runs(pixels, unit, distance, limit) else {
                continue;
            };
            let bytes = size + std::mem::size_of_val(repeats.as_slice());
            best = Some((size, repeats, unit, distance));
            if bytes <= pixels.len() / 2 {
                break;
            }
            limit = bytes - 1;
        }

        // Copy only the winning representation. Even while selecting
        // between patterns there is never a second full pixel buffer.
        let (size, repeats, unit, distance) = best?;
        let mut data = Vec::with_capacity(size);
        let mut start = 0;
        for run in &repeats {
            data.extend_from_slice(&pixels[start..usize::from(run.start) * unit]);
            start = usize::from(run.end) * unit;
        }
        data.extend_from_slice(&pixels[start..]);
        Some(Self {
            data: data.into(),
            repeats: repeats.into(),
            unit,
            distance,
        })
    }

    fn runs(
        pixels: &[u8],
        unit: usize,
        distance: usize,
        limit: usize,
    ) -> Option<(usize, Vec<Range<u16>>)> {
        // Dispatch once per scan. A constant span size lets the compiler
        // compare a column in two vectors without a memcmp per 16 pixels.
        #[cfg(target_arch = "x86_64")]
        if (unit == COLUMN || (unit == FLAT && distance == 4))
            && std::is_x86_feature_detected!("avx2")
        {
            #[target_feature(enable = "avx2")]
            fn spans(
                pixels: &[u8],
                unit: usize,
                distance: usize,
                limit: usize,
            ) -> Option<(usize, Vec<Range<u16>>)> {
                if unit == COLUMN {
                    return Reference::scan(pixels, COLUMN, distance, limit, |a, b| a == b);
                }
                Reference::scan(pixels, FLAT, 4, limit, |a, b| {
                    solid(a.first_chunk().unwrap(), b)
                })
            }
            // SAFETY: Both fixed-width scans require the detected AVX2 support.
            return unsafe { spans(pixels, unit, distance, limit) };
        }
        Self::scan(pixels, unit, distance, limit, |a, b| a == b)
    }

    #[inline(always)]
    fn scan(
        pixels: &[u8],
        unit: usize,
        distance: usize,
        limit: usize,
        same: impl Fn(&[u8], &[u8]) -> bool,
    ) -> Option<(usize, Vec<Range<u16>>)> {
        // Keep enough complete units for the first predecessor, rounding
        // up when a scanline is not a multiple of the span width. The
        // partial tail is always literal. Run ends must fit the index.
        let chunks = pixels.chunks_exact(unit);
        let lead = distance.div_ceil(unit);
        let prefix = lead * unit;
        let mut size = prefix + chunks.remainder().len();
        if size > limit || chunks.len() > usize::from(u16::MAX) {
            return None;
        }
        let mut repeats: Vec<Range<u16>> = Vec::new();
        let previous = pixels[prefix - distance..].chunks_exact(unit);
        for (i, (a, b)) in previous.zip(chunks.skip(lead)).enumerate() {
            if !same(a, b) {
                size += unit;
                if size > limit {
                    return None;
                }
                continue;
            }
            let index = (i + lead) as u16;
            if let Some(run) = repeats.last_mut()
                && run.end == index
            {
                run.end += 1;
            } else {
                repeats.push(index..index + 1);
            }
        }
        // Charge the index to the same budget as literal pixels.
        (size + std::mem::size_of_val(repeats.as_slice()) <= limit).then_some((size, repeats))
    }

    fn bytes(&self) -> usize {
        self.data.len() + std::mem::size_of_val(&*self.repeats)
    }

    fn matches(&self, pixels: &[u8]) -> bool {
        // A grid can alternate between one literal column and one
        // repeated column thousands of times. Dispatch once for the
        // band and keep each single column at a known width. Longer
        // intervals and the final partial column still need all bytes.
        #[cfg(all(windows, target_arch = "x86_64"))]
        if self.unit == COLUMN && std::is_x86_feature_detected!("avx2") {
            #[target_feature(enable = "avx2")]
            fn columns(reference: &Reference, pixels: &[u8]) -> bool {
                let same = |a: &[u8], b: &[u8]| {
                    if a.len() == COLUMN && b.len() == COLUMN {
                        a.first_chunk::<COLUMN>() == b.first_chunk::<COLUMN>()
                    } else {
                        equal_avx2(a, b)
                    }
                };
                reference.matches_with(pixels, same, same)
            }
            // SAFETY: The processor supports AVX2 for the entire scan.
            return unsafe { columns(self, pixels) };
        }

        self.matches_with(pixels, equal, |previous, run| {
            #[cfg(target_arch = "x86_64")]
            if self.distance == 4 && std::is_x86_feature_detected!("avx2") {
                // SAFETY: AVX2 is available and flat runs contain whole units.
                return unsafe { solid(previous.first_chunk().unwrap(), run) };
            }
            equal(run, previous)
        })
    }

    #[inline(always)]
    fn matches_with(
        &self,
        pixels: &[u8],
        literal_matches: impl Fn(&[u8], &[u8]) -> bool,
        run_matches: impl Fn(&[u8], &[u8]) -> bool,
    ) -> bool {
        // Every predecessor is earlier in this band. After checking
        // the literals, compare each run to its predecessors in the
        // new frame, including any overlap within the run itself.
        // The ordinary uncompressed reference needs a single comparison.
        let mut start = 0;
        let mut saved = &self.data[..];
        for run in &self.repeats {
            let first = usize::from(run.start) * self.unit;
            let end = usize::from(run.end) * self.unit;
            let (literal, tail) = saved.split_at(first - start);
            if !literal_matches(literal, &pixels[start..first])
                || !run_matches(
                    &pixels[first - self.distance..end - self.distance],
                    &pixels[first..end],
                )
            {
                return false;
            }
            saved = tail;
            start = end;
        }
        literal_matches(saved, &pixels[start..])
    }
}

// The output buffer always belongs to the last successful encode. Record
// its exact input only after three equal lengths suggest a quiet band.
// Length is never evidence of equality. Even a one-byte change requires
// encoding the newly captured pixels. Limit all references to 16 MiB per
// worker, drop a changed band immediately, and never copy on a cold read.
struct Band {
    encoder: JpegEncoder,
    reference: Option<Reference>,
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

    fn retained(&self) -> usize {
        self.reference.as_ref().map_or(0, Reference::bytes)
    }

    fn matches(&self, pixels: &[u8]) -> bool {
        self.reference
            .as_ref()
            .is_some_and(|saved| saved.matches(pixels))
    }

    fn compress(&mut self, image: turbojpeg::Image<&[u8]>, free: &mut usize) -> Result<()> {
        let pixels = image.pixels;
        let pitch = image.pitch;
        let before = self.encoder.output.len();
        let released = self.retained();
        self.reference = None;
        // A changing strip gives up its place to another quiet strip in
        // the same group. No other thread can claim this group's space.
        *free += released;
        self.encoder.compress(image)?;
        if released == 0 && before == self.encoder.output.len() {
            self.repeats = self.repeats.saturating_add(1);
            // Try a compact reference once on a quiet strip. If it
            // didn't fit, retry only when space for the full strip is
            // available or the encoded length changes and settles again.
            let limit = (*free).min(MAX_REFERENCE);
            if self.repeats == 2 || self.repeats > 2 && pixels.len() <= limit {
                self.reference = Reference::new(pixels, pitch, limit);
                *free -= self.retained();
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
        // Each group can keep at most its own input. Larger frames
        // share the total budget equally, without cross-thread locking.
        let group_bytes = if fits {
            w * (rows * group).min(h) * 4
        } else {
            MAX_REFERENCE
        };
        let bands = (0..count).map(|_| Band::new()).collect::<Result<_>>()?;
        Ok(Self {
            size,
            rows,
            group,
            group_bytes,
            bands,
        })
    }

    pub(super) fn compress(&mut self, pixels: &[u8]) -> Result<Cow<'_, [u8]>> {
        let image = bgra(pixels, self.size)?;
        let (width, height, pitch) = (image.width, image.height, image.pitch);
        if self.bands.len() == 1 {
            let band = &mut self.bands[0];
            if !band.matches(pixels) {
                let mut free = self.group_bytes - band.retained();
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
                    let used: usize = bands.iter().map(Band::retained).sum();
                    let quiet = bands.iter().all(|b| b.reference.is_some());
                    (quiet, self.group_bytes - used, bands, data)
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
                    .filter(|(band, chunk)| !band.matches(chunk))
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
            let mut single = JpegEncoder::new()?;
            for change in ["all", "top", "bottom", "none", "document", "edit", "panel"] {
                // The right quarter has fine detail in the mixed frame.
                // A document has margins and identical rows instead, so
                // a partial edit can leave compact strips on either side.
                // A shaded side panel breaks equality on every row but
                // leaves long horizontal runs of a single pixel value.
                let document = matches!(change, "document" | "edit");
                let mut pixels = vec![245; (w * h * 4) as usize];
                for (i, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let (x, y) = (i % w as usize, i / w as usize);
                    if x < w as usize / 2 && x % 11 < 4 && y % 19 < 10 {
                        p[..3].fill(32);
                    } else if !document && x >= w as usize * 3 / 4 {
                        if change == "panel" {
                            p[0] = y as u8;
                        } else {
                            p[0] = (i.wrapping_mul(2_654_435_761) >> 24) as u8;
                            p[1] = (x / 16) as u8;
                        }
                    }
                }
                let mut bands = Encoder::new(size)?;
                let mut alternate = pixels.clone();
                // Fill complete rows to exercise the right edge and the
                // last partial MCU without timing any input generation.
                let strip = w as usize * 32 * 4;
                let last = alternate.len() - strip;
                match change {
                    "all" => {
                        for pixel in alternate.as_chunks_mut::<4>().0 {
                            pixel[0] = 255 - pixel[0];
                        }
                    }
                    "top" => alternate[..strip].fill(50),
                    "bottom" => alternate[last..].fill(50),
                    "edit" => alternate[strip..2 * strip].fill(50),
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
                    let retained = if path == "bands" {
                        bands.bands.iter().map(Band::retained).sum::<usize>()
                    } else {
                        0
                    };
                    assert!(retained <= CACHE_BYTES);
                    println!(
                        "{w}x{h} change={change} {path} n=40 p50_ms={:.3} p95_ms={:.3} retained_bytes={retained}",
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
        assert!(encoder.bands[0].matches(&a));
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
    fn pixel_comparison_checks_unaligned_blocks_and_tails() {
        let src: Vec<_> = (0..600).map(|i| (i * 23) as u8).collect();
        let mut copy = vec![0; 600];
        // Offsets differ so that a vector boundary can land inside a
        // pixel on one side only. Include mismatches in every byte lane.
        for offset in [0, 1, 15, 31] {
            for n in [
                0, 1, 63, 64, 65, 127, 128, 129, 191, 192, 193, 255, 256, 257, 383, 384, 385, 515,
            ] {
                let a = &src[offset..offset + n];
                let b = &mut copy[7..7 + n];
                b.copy_from_slice(a);
                assert!(equal(a, b));
                for byte in 0..n {
                    b[byte] ^= 1;
                    assert!(!equal(a, b), "{offset} {n} {byte}");
                    b[byte] ^= 1;
                }
            }
        }
        // zip alone would accept a whole extra block on either side.
        assert!(!equal(&src[..128], &src[..192]));
        assert!(!equal(&src[..193], &src[..129]));
        assert!(!equal(&src[..128], &src[..129]));
        assert!(!equal(&src[..65], &src[..64]));
    }

    #[test]
    fn compact_references_compare_every_row_and_charge_the_run_table() {
        let pitch = 1025 * 4;
        let mut pixels = vec![0; 65 * pitch];
        for (i, row) in pixels.chunks_exact_mut(pitch).enumerate() {
            // Three repeated intervals with distinct rows in between.
            row[0] = match i {
                0..=15 => 0,
                24..=39 => 24,
                48.. => 48,
                _ => i as u8,
            };
        }
        let bytes = 19 * pitch + 3 * size_of::<Range<u16>>();
        assert!(Reference::runs(&pixels, pitch, pitch, bytes - 1).is_none());
        let saved = Reference::new(&pixels, pitch, bytes).unwrap();
        assert_eq!(saved.bytes(), bytes);
        assert_eq!(&*saved.repeats, &[1..16, 25..40, 49..65]);
        for i in 0..65 {
            for offset in [i * pitch, (i + 1) * pitch - 1] {
                pixels[offset] ^= 1;
                assert!(!saved.matches(&pixels));
                pixels[offset] ^= 1;
            }
        }
        assert!(saved.matches(&pixels));

        // The exclusive end of a run must also fit the tallest frame.
        let tall = vec![0; usize::from(u16::MAX) * 256];
        let saved = Reference::new(&tall, 256, MAX_REFERENCE).unwrap();
        assert_eq!(saved.repeats[0], 1..u16::MAX);
        assert!(saved.matches(&tall));
        assert!(Reference::new(&tall[..tall.len() / 2], 128, MAX_REFERENCE).is_none());
        // A fine-grained scan can exceed the index range even when
        // both image dimensions fit. Use small units to cross it here.
        let over = &tall[..(usize::from(u16::MAX) + 1) * 4];
        assert!(Reference::runs(over, 4, 4, MAX_REFERENCE).is_none());
    }

    #[test]
    fn span_scans_agree_with_byte_comparisons() {
        // An odd pitch makes each new row start in a different vector
        // lane. Keep an incomplete unit at the end of each scan too.
        let pitch = 257 * 4;
        let mut data = vec![0; 5 * pitch + 31];
        for offset in [0, 1, 15, 31] {
            let pixels = &mut data[offset..offset + 5 * pitch];
            for (unit, distance) in [(FLAT, 4), (COLUMN, pitch)] {
                // Equal columns and flat runs exercise different scans.
                // Change every byte in the middle, including BGRA padding.
                for (i, v) in pixels.iter_mut().enumerate() {
                    *v = if distance == 4 {
                        [17, 0, 255, 91][i % 4]
                    } else {
                        (i % pitch) as u8
                    };
                }
                for byte in 2 * pitch..3 * pitch {
                    pixels[byte] ^= 1 << (byte % 8);
                    let expected =
                        Reference::scan(pixels, unit, distance, pixels.len(), |a, b| a == b);
                    assert_eq!(
                        Reference::runs(pixels, unit, distance, pixels.len()),
                        expected,
                        "offset={offset} unit={unit} byte={byte}"
                    );
                    pixels[byte] ^= 1 << (byte % 8);
                }
            }
        }
    }

    #[test]
    fn flat_spans_charge_the_table_and_check_bgra_and_the_partial_tail() {
        let pitch = 1025 * 4;
        let mut pixels = vec![0; 65 * pitch];
        for (i, row) in pixels.chunks_exact_mut(pitch).enumerate() {
            // Every row is different, but every pixel within a row
            // repeats all four bytes of its immediate predecessor.
            for p in row.as_chunks_mut::<4>().0 {
                *p = [i as u8, 1, 2, 255];
            }
        }
        let saved = Reference::new(&pixels, pitch, pixels.len()).unwrap();
        assert_eq!(saved.distance, 4);
        assert!(!saved.repeats.is_empty());
        assert_ne!(pixels.len() % saved.unit, 0);
        let bytes = saved.bytes();
        assert!(bytes < pixels.len() / 2);
        assert!(Reference::new(&pixels, pitch, bytes - 1).is_none());
        let exact = Reference::new(&pixels, pitch, bytes).unwrap();
        assert!(exact.matches(&pixels));

        for run in &saved.repeats {
            let first = usize::from(run.start) * saved.unit;
            let end = usize::from(run.end) * saved.unit;
            for offset in [first - 1, first, (first + end) / 2, end - 1, end] {
                pixels[offset] ^= 1;
                assert!(!saved.matches(&pixels));
                pixels[offset] ^= 1;
            }
        }
        *pixels.last_mut().unwrap() ^= 1;
        assert!(!saved.matches(&pixels));
    }

    #[test]
    fn alternating_columns_check_literals_repeats_and_the_tail() {
        // Even columns change on every row. Odd columns repeat exactly
        // one unit at a time. An incomplete final unit stays literal.
        let pitch = 64 * COLUMN;
        let mut pixels = vec![0; 65 * pitch + 12];
        for (i, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let x = i * 4 % pitch;
            let y = i * 4 / pitch;
            let value = if (x / COLUMN).is_multiple_of(2) {
                y as u8
            } else {
                0
            };
            *pixel = [x as u8, 19, value, 255];
        }
        let saved = Reference::new(&pixels, pitch, pixels.len()).unwrap();
        assert_eq!(saved.unit, COLUMN);
        assert!(saved.repeats.iter().all(|run| run.len() == 1));
        assert!(saved.matches(&pixels));
        for byte in (pitch + COLUMN..pitch + 3 * COLUMN).chain(pixels.len() - 12..pixels.len()) {
            pixels[byte] ^= 1;
            assert!(!saved.matches(&pixels), "byte={byte}");
            pixels[byte] ^= 1;
        }
    }

    #[test]
    fn partial_rows_reuse_the_same_column_across_odd_pitches() {
        let pitch = 1025 * 4;
        let mut pixels = vec![0; 65 * pitch];
        for (y, row) in pixels.chunks_exact_mut(pitch).enumerate() {
            // Vertical stripes have no equal neighboring pixels. A
            // changing right edge prevents any complete row matches.
            for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *pixel = [x as u8, 19, 42, 255];
            }
            row[pitch - 1] = y as u8;
        }
        let saved = Reference::new(&pixels, pitch, pixels.len()).unwrap();
        assert_eq!(saved.distance, pitch);
        assert!(saved.unit < pitch);
        assert_ne!(pitch % saved.unit, 0);
        assert!(saved.bytes() < pixels.len() / 4);
        assert!(Reference::new(&pixels, pitch, saved.bytes() - 1).is_none());
        let exact = Reference::new(&pixels, pitch, saved.bytes()).unwrap();
        assert!(exact.matches(&pixels));

        // A run may start in the middle of a row and end in another.
        // The first compared byte must have a predecessor in this band.
        for run in &saved.repeats {
            let first = usize::from(run.start) * saved.unit;
            let end = usize::from(run.end) * saved.unit;
            assert!(first >= pitch);
            for i in [first - pitch, first - 1, first, end - 1] {
                pixels[i] ^= 1;
                assert!(!saved.matches(&pixels));
                pixels[i] ^= 1;
            }
        }
        // Changing an entire column preserves its vertical repetition,
        // so only the literal copy at its head can reveal the change.
        for row in pixels.chunks_exact_mut(pitch) {
            row[37] ^= 1;
        }
        assert!(!saved.matches(&pixels));
    }

    #[test]
    fn compact_and_plain_strips_decode_like_one_pass() -> Result<()> {
        let size = [1025, 515];
        let pitch = 1025 * 4;
        for threads in [1, MAX_THREADS] {
            let mut encoder = Encoder::with_bands(size, threads)?;
            let mut pixels = vec![214; pitch * 515];
            for (i, row) in pixels
                .chunks_exact_mut(pitch)
                .enumerate()
                .take(320)
                .skip(80)
            {
                // Use different representations in neighboring strips.
                // The gradient has flat runs, the full pattern needs
                // literal storage, and stripes repeat up to a side panel.
                if i < 160 {
                    row.fill(i as u8);
                } else {
                    for (x, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                        let shade = if i < 240 || x >= 1000 { i as u8 } else { 0 };
                        *p = [x as u8, shade, 0, 255];
                    }
                }
            }
            for _ in 0..3 {
                encoder.compress(&pixels)?;
            }
            assert!((1..pitch * encoder.rows).contains(&encoder.bands[0].retained()));
            if threads > 1 {
                let flat = encoder.bands[1].reference.as_ref().unwrap();
                assert_eq!(flat.distance, 4);
                assert!(!flat.repeats.is_empty());
                assert_eq!(encoder.bands[2].retained(), pitch * encoder.rows);
                let stripes = encoder.bands[3].reference.as_ref().unwrap();
                assert_eq!(stripes.distance, pitch);
                assert!(stripes.unit < pitch);
            }
            for y in [0, 79, 80, 160, 240, 514] {
                let offset = (y + 1) * pitch - 4;
                pixels[offset..offset + 3].fill(0);
                let actual = encoder.compress(&pixels)?;
                let expected = jpeg(&pixels, size)?;
                let rgb = |data: &[u8]| turbojpeg::decompress(data, turbojpeg::PixelFormat::RGB);
                assert_eq!(rgb(&actual)?.pixels, rgb(&expected)?.pixels);
                // Rebuild a reference before changing another row of
                // the same band, even if every JPEG has the same length.
                assert!(encoder.bands[y / encoder.rows].reference.is_none());
                for _ in 0..2 {
                    encoder.compress(&pixels)?;
                }
                assert!(encoder.bands[y / encoder.rows].reference.is_some());
            }
        }
        Ok(())
    }

    #[test]
    fn large_bands_never_keep_an_unbounded_second_frame() -> Result<()> {
        for height in [1024, 1025] {
            let mut encoder = Encoder::with_bands([1024, height], 1)?;
            let mut pixels = vec![31; 4096 * height as usize];
            for (i, row) in pixels.as_chunks_mut::<4096>().0.iter_mut().enumerate() {
                // Change every other pixel on each row. No adjacent
                // rows or repeated spans can fit an oversized reference.
                for byte in row[4..].iter_mut().step_by(8) {
                    *byte = i as u8;
                }
            }
            for _ in 0..4 {
                encoder.compress(&pixels)?;
            }
            assert_eq!(
                encoder.bands[0].retained(),
                if pixels.len() <= MAX_REFERENCE {
                    pixels.len()
                } else {
                    0
                }
            );
            // Even an oversized band fits when its rows are identical.
            pixels.fill(31);
            for _ in 0..4 {
                encoder.compress(&pixels)?;
            }
            assert_eq!(encoder.bands[0].retained(), 4096 + size_of::<Range<u16>>());
            *pixels.last_mut().unwrap() ^= 1;
            encoder.compress(&pixels)?;
            assert_eq!(encoder.bands[0].retained(), 0);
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
                // Count the bytes that would fit with no duplicate rows.
                // The final, partial strip consumes only its actual size.
                let mut bytes = 0;
                let mut free = 0;
                for i in 0..encoder.bands.len() {
                    if i % encoder.group == 0 {
                        free = encoder.group_bytes;
                    }
                    let rows = (h as usize - i * encoder.rows).min(encoder.rows);
                    let size = rows * w as usize * 4;
                    if size <= free.min(MAX_REFERENCE) {
                        free -= size;
                        bytes += size;
                    }
                }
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
        encoder.group_bytes = encoder.rows * 67 * 4;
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
                    assert!(group.iter().map(Band::retained).sum::<usize>() <= encoder.group_bytes);
                }
            }
            assert!(encoder.bands[1 - moving].reference.is_some());
        }
        Ok(())
    }

    #[test]
    fn a_quiet_band_can_wait_for_space_without_overflowing() -> Result<()> {
        let mut encoder = Encoder::new([32, 32])?;
        encoder.group_bytes = 0;
        let pixels = [128; 32 * 32 * 4];
        for _ in 0..300 {
            encoder.compress(&pixels)?;
        }
        assert_eq!(encoder.bands[0].retained(), 0);
        encoder.group_bytes = pixels.len();
        encoder.compress(&pixels)?;
        assert!(encoder.bands[0].matches(&pixels));
        Ok(())
    }

    #[test]
    fn thumbnails_and_oversized_restart_intervals_use_one_pass() -> Result<()> {
        let size = [320, 200];
        let mut encoder = Encoder::new(size)?;
        let pixels = vec![50; 320 * 200 * 4];
        assert_eq!(encoder.compress(&pixels)?.as_ref(), jpeg(&pixels, size)?);
        encoder.compress(&pixels)?;
        encoder.compress(&pixels)?;
        assert_eq!(encoder.bands[0].retained(), pixels.len());
        assert!(encoder.compress(&pixels[1..]).is_err());
        let wide = Encoder::with_bands([32768, 4096], MAX_THREADS)?;
        assert_eq!(wide.bands.len(), 1);
        Ok(())
    }
}
