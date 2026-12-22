//! Split a long take on the recorder's sample clock. The transport supplies
//! its own per-request limit independently of the server name and address.
use crate::audio::RATE;
const SECOND: usize = RATE * 2;

/// Cut at the center of the quietest 100 ms near the limit. Prefer later
/// pauses when energies tie and leave at least one second for the tail.
/// The next upload starts at exactly this sample, with no padding or overlap.
pub(super) fn part_len(pcm: &[u8], seconds: usize) -> usize {
    let limit = SECOND * seconds;
    if pcm.len() <= limit {
        return pcm.len();
    }
    const WINDOW: usize = SECOND / 10;
    let end = limit.min(pcm.len() - SECOND);
    let offset = pcm[end.saturating_sub(8 * SECOND)..end]
        .rchunks_exact(WINDOW)
        .enumerate()
        .min_by_key(|(_, window)| {
            window
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&s| {
                    let value = i64::from(i16::from_le_bytes(s));
                    value * value
                })
                .sum::<i64>()
        })
        .unwrap()
        .0;
    end - offset * WINDOW - WINDOW / 2
}
