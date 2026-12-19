//! DeepSeek accepts complete WAV files up to 120 seconds and 8 MiB.
//! At the recorder's 16 kHz mono PCM16 rate, time is the tighter limit.
use super::Destination;
use crate::{audio::RATE, voice::endpoint};
use anyhow::{Result, ensure};
use reqwest::Url;

pub(super) fn destination(base_url: &str) -> Result<Destination> {
    let (mut url, local) = endpoint(base_url, false)?;
    ensure!(
        url.query().is_none(),
        "ASR base URL must not contain a query"
    );
    url.set_path(&format!("{}/tools/asr", url.path().trim_end_matches('/')));
    Ok(Destination {
        url,
        local,
        part_len,
    })
}

/// An explicitly configured official URL has the same duration constraint
/// as the catalog profile, but still uses only its named environment key.
pub(super) fn official(url: &Url) -> bool {
    url.as_str() == "https://api.deepseek.com/v1/tools/asr"
}

const SECOND: usize = RATE * 2;
const LIMIT: usize = SECOND * 120;

/// Cut at the center of the quietest 100 ms near the limit. Prefer later
/// pauses when energies tie and leave at least one second for the tail.
/// The next upload starts at exactly this sample, with no padding or overlap.
pub(super) fn part_len(pcm: &[u8]) -> usize {
    if pcm.len() <= LIMIT {
        return pcm.len();
    }
    const WINDOW: usize = SECOND / 10;
    let end = LIMIT.min(pcm.len() - SECOND);
    let offset = pcm[end - 8 * SECOND..end]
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
