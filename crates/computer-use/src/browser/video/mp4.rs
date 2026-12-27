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
