//! A single VP9 video track. Absolute timestamps on keyframe clusters
//! and a cue index allow seeking across idle gaps without encoding a
//! duplicate frame for each tick of the recording clock.
use super::{Movie, Sample};

fn element(target: &mut Vec<u8>, id: u32, bytes: &[u8]) {
    let first = (id.leading_zeros() / 8) as usize;
    target.extend(&id.to_be_bytes()[first..]);
    let len = bytes.len() as u64;
    // All-ones sizes designate unknown length, so start the next
    // variable-width representation at that value.
    let n = (1..=8).find(|&n| len < (1u64 << (7 * n)) - 1).unwrap();
    target.extend(&(len | (1u64 << (n * 7))).to_be_bytes()[8 - n..]);
    target.extend(bytes);
}

fn uint(out: &mut Vec<u8>, id: u32, n: u64) {
    let first = (n.leading_zeros() / 8).min(7) as usize;
    element(out, id, &n.to_be_bytes()[first..])
}

fn header(out: &mut Vec<u8>) {
    let mut fields = vec![];
    for (id, n) in [(0x4286, 1), (0x42f7, 1), (0x42f2, 4), (0x42f3, 8)] {
        uint(&mut fields, id, n)
    }
    element(&mut fields, 0x4282, b"webm");
    uint(&mut fields, 0x4287, 4);
    uint(&mut fields, 0x4285, 2);
    element(out, 0x1a45dfa3, &fields);
}

fn metadata(segment: &mut Vec<u8>, movie: &Movie) {
    let mut info = vec![];
    uint(&mut info, 0x2ad7b1, 1_000_000);
    element(&mut info, 0x4489, &(movie.duration as f64).to_be_bytes());
    for id in [0x4d80, 0x5741] {
        element(&mut info, id, b"CyberHand")
    }
    element(segment, 0x1549a966, &info);
    let mut track = vec![];
    for (id, n) in [
        (0xd7, 1),
        (0x73c5, 1),
        (0x83, 1),
        (0x9c, 0),
        (0x23e383, 1_000_000_000 / movie.fps as u64),
    ] {
        uint(&mut track, id, n)
    }
    element(&mut track, 0x86, b"V_VP9");
    let mut video = vec![];
    uint(&mut video, 0xb0, movie.width as u64);
    uint(&mut video, 0xba, movie.height as u64);
    element(&mut track, 0xe0, &video);
    let mut tracks = vec![];
    element(&mut tracks, 0xae, &track);
    element(segment, 0x1654ae6b, &tracks);
}

fn cue(cues: &mut Vec<u8>, ms: u64, offset: usize) {
    let mut point = vec![];
    let mut pos = vec![];
    uint(&mut pos, 0xf7, 1);
    uint(&mut pos, 0xf1, offset as u64);
    uint(&mut point, 0xb3, ms);
    element(&mut point, 0xb7, &pos);
    element(cues, 0xbb, &point);
}

fn block(cluster: &mut Vec<u8>, sample: Sample, base: u64, previous: u64, until: u64) {
    let mut payload = vec![0x81];
    payload.extend(((sample.ms - base) as i16).to_be_bytes());
    payload.push(0);
    payload.extend(sample.data);
    let mut group = vec![];
    element(&mut group, 0xa1, &payload);
    uint(&mut group, 0x9b, until - sample.ms);
    // A block group without ReferenceBlock is a random access point.
    if !sample.key {
        let delta = previous as i64 - sample.ms as i64;
        element(&mut group, 0xfb, &delta.to_be_bytes())
    }
    element(cluster, 0xa0, &group)
}

pub(super) fn mux(movie: Movie) -> Vec<u8> {
    let mut segment = vec![];
    let mut out = vec![];
    header(&mut out);
    metadata(&mut segment, &movie);
    let mut cues = vec![];
    let mut cluster = vec![];
    let mut base = 0;
    let mut previous = 0;
    let mut samples = movie.samples.into_iter().peekable();
    while let Some(frame) = samples.next() {
        if frame.key || frame.ms - base > i16::MAX as u64 || cluster.len() > 4 << 20 {
            if !cluster.is_empty() {
                element(&mut segment, 0x1f43b675, &cluster);
                cluster.clear()
            }
            base = frame.ms;
            if frame.key {
                cue(&mut cues, base, segment.len())
            }
            uint(&mut cluster, 0xe7, base);
        }
        let until = samples.peek().map_or(movie.duration, |f| f.ms);
        let ms = frame.ms;
        block(&mut cluster, frame, base, previous, until);
        previous = ms;
    }
    element(&mut segment, 0x1f43b675, &cluster);
    element(&mut segment, 0x1c53bb6b, &cues);
    element(&mut out, 0x18538067, &segment);
    out
}

// A remote recorder can use either SimpleBlock (the official server)
// or BlockGroup (our muxer). Read only structural metadata. Payloads
// remain opaque and can never choose the next offset or trigger a codec.
pub(in crate::browser) fn inspect(bytes: &[u8]) -> anyhow::Result<serde_json::Value> {
    use anyhow::{Context, Result, bail, ensure};
    use serde_json::json;
    fn unsigned(data: &[u8]) -> Result<u64> {
        ensure!((1..=8).contains(&data.len()), "invalid WebM integer");
        Ok(data.iter().fold(0u64, |value, b| (value << 8) | *b as u64))
    }
    fn vint(rest: &mut &[u8], size: bool) -> Result<u64> {
        let n = rest.first().context("missing WebM field")?.leading_zeros() as usize + 1;
        ensure!(n <= if size { 8 } else { 4 }, "invalid WebM field");
        let (raw, next) = rest.split_at_checked(n).context("truncated WebM field")?;
        *rest = next;
        let value = unsigned(raw)?;
        Ok(if size {
            value & ((1u64 << (7 * n)) - 1)
        } else {
            value
        })
    }
    fn next<'a>(rest: &mut &'a [u8]) -> Result<(u64, &'a [u8])> {
        let id = vint(rest, false)?;
        let prefix = rest.len();
        let mut size = vint(rest, true)?;
        if matches!(id, 0x18538067 | 0x1f43b675)
            && size == (1u64 << (7 * (prefix - rest.len()))) - 1
        {
            size = rest.len() as u64;
        }
        let (item, tail) = rest
            .split_at_checked(size.try_into()?)
            .context("truncated WebM element")?;
        *rest = tail;
        Ok((id, item))
    }
    let mut file = bytes;
    ensure!(next(&mut file)?.0 == 0x1a45dfa3, "missing WebM header");
    let (id, segment) = next(&mut file)?;
    ensure!(id == 0x18538067, "missing WebM segment");
    let (mut width, mut height, mut frames) = (0, 0, 0u64);
    let (mut scale, mut ticks, mut period) = (1_000_000, 0f64, 0);
    // Descend only the known container hierarchy. A peer cannot use
    // nested elements to force recursion or large allocations.
    let mut stack = vec![(id, segment)];
    let mut elements = 0;
    while let Some((parent, rest)) = stack.last_mut() {
        if rest.is_empty() {
            stack.pop();
            continue;
        }
        elements += 1;
        ensure!(elements <= 1_500_000, "too many WebM elements");
        let (id, data) = next(rest)?;
        match (*parent, id) {
            (0x18538067, 0x1549a966 | 0x1654ae6b | 0x1f43b675)
            | (0x1654ae6b, 0xae)
            | (0xae, 0xe0)
            | (0x1f43b675, 0xa0) => stack.push((id, data)),
            (0x1549a966, 0x2ad7b1) => scale = unsigned(data)?,
            (0x1549a966, 0x4489) => {
                ticks = match data.len() {
                    8 => f64::from_be_bytes(data.try_into()?),
                    4 => f32::from_be_bytes(data.try_into()?) as f64,
                    _ => bail!("invalid WebM duration"),
                }
            }
            (0xae, 0x23e383) => period = unsigned(data)?,
            (0xe0, 0xb0) => width = unsigned(data)?,
            (0xe0, 0xba) => height = unsigned(data)?,
            (0x1f43b675, 0xa3) | (0xa0, 0xa1) => {
                ensure!(data.len() > 4, "invalid video block");
                frames += 1
            }
            _ => {}
        }
    }
    ensure!(
        width > 0 && height > 0 && frames > 0 && ticks.is_finite() && ticks >= 0.,
        "invalid WebM video"
    );
    let mut out = json!({"mime":"video/webm","width":width,"height":height,"frames":frames});
    if ticks > 0. {
        out["duration"] = json!((ticks * scale as f64 / 1e6).round() as u64);
    }
    if period > 0 {
        out["fps"] = json!((1e9 / period as f64).round() as u64);
    }
    Ok(out)
}

#[cfg(test)]
#[test]
fn remote_metadata_counts_blocks_without_reading_codec_payloads() {
    let sample = Sample {
        ms: 0,
        key: true,
        data: vec![0x1f, 0x43, 0xb6, 0x75, 0xff, 0xa3, 0xff],
    };
    let bytes = mux(Movie {
        width: 320,
        height: 180,
        fps: 15,
        samples: vec![sample],
        duration: 1234,
    });
    assert_eq!(
        inspect(&bytes).unwrap(),
        serde_json::json!({"mime":"video/webm","width":320,"height":180,"fps":15,"duration":1234,"frames":1})
    );
    for n in 0..bytes.len() {
        assert!(inspect(&bytes[..n]).is_err());
    }
    assert!(inspect(&[0xff; 32]).is_err());
}
