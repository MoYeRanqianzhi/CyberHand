//! One nonfragmented AV1 track in ISO BMFF. The encoder is in realtime
//! mode, so decode order equals presentation order. Use a millisecond
//! timescale and preserve variable durations, including the last frame.
use super::Movie;
use anyhow::{Context, Result, ensure};

fn atom(out: &mut Vec<u8>, kind: &[u8; 4], body: impl FnOnce(&mut Vec<u8>)) {
    let start = out.len();
    out.extend([0; 4]);
    out.extend(kind);
    body(out);
    let size = (out.len() - start) as u32;
    out[start..start + 4].copy_from_slice(&size.to_be_bytes());
}
fn words(out: &mut Vec<u8>, items: &[u32]) {
    for v in items {
        out.extend(v.to_be_bytes())
    }
}
fn identity(out: &mut Vec<u8>) {
    words(out, &[65536, 0, 0, 0, 65536, 0, 0, 0, 1 << 30])
}

// Locate the sequence header OBU from the first encoder packet. The
// decoder configuration must advertise its actual profile and level.
fn configuration(frame: &[u8]) -> Result<Vec<u8>> {
    let mut data = frame;
    while !data.is_empty() {
        let header = data[0];
        let next = 1 + usize::from(header & 4 != 0);
        ensure!(header & 2 != 0 && data.len() > next, "missing AV1 OBU size");
        let mut pos = next;
        let mut size = 0;
        loop {
            let b = *data.get(pos).context("invalid AV1 length")?;
            ensure!(pos - next < 4, "AV1 OBU too large");
            size |= usize::from(b & 127) << (7 * (pos - next));
            pos += 1;
            if b < 128 {
                break;
            }
        }
        ensure!(pos + size <= data.len(), "truncated AV1 packet");
        if (header >> 3) & 15 == 1 {
            let seq = &data[pos..pos + size];
            ensure!(
                seq.len() >= 4 && seq[0] & 0xe6 == 0,
                "unexpected AV1 sequence profile or timing"
            );
            // Real-time profile 0 with no timing or initial-display-delay
            // model. The first operating point starts after 12 bits.
            ensure!(seq[0] & 1 == 0, "unexpected AV1 initial display delay");
            let level = seq[3] >> 3;
            let tier = if level > 7 { (seq[3] & 4) << 5 } else { 0 };
            let mut config = vec![0x81, level, tier | 0x0c, 0];
            config.extend(&data[..pos + size]);
            return Ok(config);
        }
        data = &data[pos + size..];
    }
    anyhow::bail!("missing AV1 sequence header")
}

fn samples(out: &mut Vec<u8>, movie: &Movie, offset: u32, config: &[u8]) {
    let count = movie.samples.len() as u32;
    atom(out, b"stsd", |out| {
        words(out, &[0, 1]);
        atom(out, b"av01", |out| {
            words(out, &[0, 1, 0, 0, 0, 0]);
            out.extend((movie.width as u16).to_be_bytes());
            out.extend((movie.height as u16).to_be_bytes());
            words(out, &[72 << 16, 72 << 16, 0]);
            out.extend([0, 1]);
            out.extend([0; 32]);
            out.extend([0, 24, 255, 255]);
            atom(out, b"av1C", |out| out.extend(config));
        });
    });
    atom(out, b"stts", |out| {
        let mut runs: Vec<(u32, u32)> = vec![];
        for (i, sample) in movie.samples.iter().enumerate() {
            let end = movie.samples.get(i + 1).map_or(movie.duration, |s| s.ms);
            let dt = (end - sample.ms) as u32;
            if let Some(last) = runs.last_mut().filter(|r| r.1 == dt) {
                last.0 += 1
            } else {
                runs.push((1, dt))
            }
        }
        words(out, &[0, runs.len() as u32]);
        for (n, dt) in runs {
            words(out, &[n, dt])
        }
    });
    atom(out, b"stss", |out| {
        let keys = movie
            .samples
            .iter()
            .enumerate()
            .filter(|(_, s)| s.key)
            .map(|(i, _)| i as u32 + 1)
            .collect::<Vec<_>>();
        words(out, &[0, keys.len() as u32]);
        words(out, &keys)
    });
    atom(out, b"stsc", |out| words(out, &[0, 1, 1, count, 1]));
    atom(out, b"stsz", |out| {
        words(out, &[0, 0, count]);
        for s in &movie.samples {
            words(out, &[s.data.len() as u32])
        }
    });
    atom(out, b"stco", |out| words(out, &[0, 1, offset]));
}
pub(super) fn mux(movie: Movie) -> Result<Vec<u8>> {
    let mut bytes = vec![];
    let duration = u32::try_from(movie.duration)?;
    let config = configuration(&movie.samples[0].data)?;
    atom(&mut bytes, b"ftyp", |out| {
        out.extend(b"isom\0\0\x02\0isomiso6av01mp41")
    });
    let offset = bytes.len() as u32 + 8;
    atom(&mut bytes, b"mdat", |out| {
        for s in &movie.samples {
            out.extend(&s.data)
        }
    });
    atom(&mut bytes, b"moov", |out| {
        atom(out, b"mvhd", |out| {
            words(out, &[0, 0, 0, 1000, duration, 65536, 1 << 24, 0, 0]);
            identity(out);
            out.extend([0; 24]);
            words(out, &[2])
        });
        atom(out, b"trak", |out| {
            atom(out, b"tkhd", |out| {
                words(out, &[7, 0, 0, 1, 0, duration, 0, 0, 0, 0]);
                identity(out);
                words(
                    out,
                    &[(movie.width as u32) << 16, (movie.height as u32) << 16],
                )
            });
            atom(out, b"mdia", |out| {
                atom(out, b"mdhd", |out| {
                    words(out, &[0, 0, 0, 1000, duration, 0x55c40000])
                });
                atom(out, b"hdlr", |out| {
                    words(out, &[0, 0]);
                    out.extend(b"vide");
                    out.extend([0; 12]);
                    out.extend(b"CyberHand Video\0");
                });
                atom(out, b"minf", |out| {
                    atom(out, b"vmhd", |out| words(out, &[1, 0, 0]));
                    atom(out, b"dinf", |out| {
                        atom(out, b"dref", |out| {
                            words(out, &[0, 1]);
                            atom(out, b"url ", |out| words(out, &[1]));
                        })
                    });
                    atom(out, b"stbl", |out| samples(out, &movie, offset, &config));
                });
            });
        });
    });
    Ok(bytes)
}

// CyberHand emits a sample table, while Chromium streams one or more
// movie fragments with an initially empty table. Both contain a single
// AV1 video track. Report its actual dimensions, which can be smaller
// than the requested bounding box. Never visit compressed sample data.
pub(in crate::browser) fn inspect(bytes: &[u8]) -> Result<serde_json::Value> {
    fn word(b: &[u8], i: usize) -> Result<u32> {
        Ok(u32::from_be_bytes(
            b.get(i..i + 4).context("truncated MP4 field")?.try_into()?,
        ))
    }
    fn wide(b: &[u8], i: usize) -> Result<u64> {
        Ok(u64::from_be_bytes(
            b.get(i..i + 8).context("truncated MP4 field")?.try_into()?,
        ))
    }
    ensure!(bytes.get(4..8) == Some(b"ftyp"), "invalid MP4 header");
    let (mut dimensions, mut duration) = (None, None);
    let (mut frames, mut media, mut sizes) = (0u64, 0u64, 0u64);
    let mut stack = vec![(b"root", bytes)];
    let mut boxes = 0;
    while let Some((parent, rest)) = stack.last_mut() {
        if rest.is_empty() {
            stack.pop();
            continue;
        }
        boxes += 1;
        ensure!(boxes <= 1_500_000, "too many MP4 boxes");
        let kind: &[u8; 4] = rest.get(4..8).context("truncated MP4 box")?.try_into()?;
        let (n, header) = match word(rest, 0)? {
            0 => (rest.len(), 8),
            1 => (usize::try_from(wide(rest, 8)?)?, 16),
            n => (n as usize, 8),
        };
        let body = rest.get(header..n).context("invalid MP4 box size")?;
        *rest = &rest[n..];
        match (*parent, kind) {
            (b"root", b"moov" | b"moof")
            | (b"moov", b"trak")
            | (b"trak", b"mdia")
            | (b"mdia", b"minf")
            | (b"minf", b"stbl")
            | (b"moof", b"traf") => stack.push((kind, body)),
            (b"root", b"mdat") => media += body.len() as u64,
            (b"moov", b"mvhd") => {
                let (scale, ticks) = match body.first() {
                    Some(0) => (word(body, 12)?, word(body, 16)? as u64),
                    Some(1) => (word(body, 20)?, wide(body, 24)?),
                    _ => anyhow::bail!("invalid MP4 movie header"),
                };
                ensure!(scale > 0, "invalid video timescale");
                duration = Some(u64::try_from(
                    (ticks as u128 * 1000 + scale as u128 / 2) / scale as u128,
                )?);
            }
            (b"stbl", b"stsd") => {
                ensure!(
                    dimensions.is_none()
                        && word(body, 4)? == 1
                        && body.get(12..16) == Some(b"av01"),
                    "expected one AV1 track"
                );
                let wh = word(body, 40)?;
                dimensions = Some((wh >> 16, wh & 65535));
            }
            (b"stbl", b"stsz") => {
                let size = word(body, 4)? as u64;
                let n = word(body, 8)? as usize;
                ensure!(frames + n as u64 <= 1_500_000, "too many video samples");
                if size == 0 {
                    ensure!(body.len() == 12 + 4 * n, "invalid video sample sizes");
                    for i in 0..n {
                        sizes += word(body, 12 + 4 * i)? as u64;
                    }
                } else {
                    sizes += size * n as u64;
                }
                frames += n as u64;
            }
            (b"traf", b"trun") => {
                let flags = word(body, 0)?;
                let n = word(body, 4)? as usize;
                let start = 8 + 4 * (flags & 5).count_ones() as usize;
                let stride = 4 * (flags & 0xf00).count_ones() as usize;
                ensure!(
                    frames + n as u64 <= 1_500_000 && body.len() == start + stride * n,
                    "invalid video sample run"
                );
                if flags & 0x200 != 0 {
                    let first = start + if flags & 0x100 != 0 { 4 } else { 0 };
                    for i in 0..n {
                        sizes += word(body, first + stride * i)? as u64;
                    }
                }
                frames += n as u64;
            }
            _ => {}
        }
    }
    let (width, height) = dimensions.context("missing MP4 video track")?;
    let duration = duration.context("missing MP4 duration")?;
    ensure!(
        width > 0 && height > 0 && frames > 0 && frames <= media && sizes <= media,
        "invalid MP4 samples"
    );
    Ok(
        serde_json::json!({"mime":"video/mp4","width":width,"height":height,"duration":duration,"frames":frames}),
    )
}

#[cfg(test)]
#[test]
fn sample_tables_and_fragments_respect_their_box_boundaries() {
    use super::Sample;
    let bytes = mux(Movie {
        width: 320,
        height: 180,
        fps: 25,
        duration: 694,
        samples: vec![
            Sample {
                ms: 0,
                key: true,
                data: vec![10, 4, 0, 0, 0, 0],
            },
            Sample {
                ms: 423,
                key: false,
                data: vec![1, 2, 3],
            },
        ],
    })
    .unwrap();
    assert_eq!(
        inspect(&bytes).unwrap(),
        serde_json::json!({"mime":"video/mp4","width":320,"height":180,"duration":694,"frames":2})
    );
    for n in 0..bytes.len() {
        assert!(inspect(&bytes[..n]).is_err())
    }
    let mut fragments = bytes;
    atom(&mut fragments, b"moof", |b| {
        atom(b, b"traf", |b| {
            atom(b, b"trun", |b| {
                words(b, &[0x01000305, 2, 128, 0, 234, 1, 912, 3]);
            })
        })
    });
    assert!(inspect(&fragments).is_err());
    atom(&mut fragments, b"mdat", |b| words(b, &[0]));
    assert_eq!(inspect(&fragments).unwrap()["frames"], 4);
    assert!(inspect(b"\0\0\0\x01ftyp").is_err());
}
