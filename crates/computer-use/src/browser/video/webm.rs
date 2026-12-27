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
