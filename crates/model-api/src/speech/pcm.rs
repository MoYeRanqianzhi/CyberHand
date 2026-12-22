//! Streaming PCM and RIFF/WAVE framing. Only headers and an incomplete
//! frame can span reads. The system audio server resamples the native rate.
use super::{Source, Speech};
use anyhow::{Context, Result, bail, ensure};

const MAX_HEADER: usize = 64 << 10;
const SECONDS: usize = 600;
const FORMAT_ERROR: &str = "expected raw speech PCM or PCM16 WAV";

#[derive(Clone, Copy)]
struct Format {
    rate: u32,
    channels: u16,
}

impl Format {
    fn check(self) -> Result<Self> {
        ensure!(
            (8_000..=96_000).contains(&self.rate) && matches!(self.channels, 1 | 2),
            "unsupported speech rate or channel count"
        );
        Ok(self)
    }

    fn frame(self) -> usize {
        usize::from(self.channels) * 2
    }

    fn limit(self) -> usize {
        SECONDS * self.rate as usize * self.frame()
    }
}

pub(super) struct Pcm {
    format: Format,
    pending: Vec<u8>,
    remaining: Option<usize>,
    consumed: usize,
}

impl Pcm {
    pub(super) fn rate(&self) -> u32 {
        self.format.rate
    }

    pub(super) async fn open(
        source: &mut Source,
        content_type: &str,
        length: Option<u64>,
    ) -> Result<Self> {
        let mut parts = content_type.split(';');
        let mime = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
        let wave = match mime.as_str() {
            "audio/pcm" | "audio/x-pcm" | "audio/s16le" | "application/octet-stream" => false,
            "audio/wav" | "audio/x-wav" | "audio/wave" | "audio/vnd.wave" => true,
            _ => bail!(FORMAT_ERROR),
        };
        let mut format = Format {
            rate: Speech::RATE,
            channels: 1,
        };
        for part in parts {
            if let Some((name, value)) = part.split_once('=') {
                let value = value.trim().trim_matches('"');
                match name.trim().to_ascii_lowercase().as_str() {
                    "rate" | "sample_rate" => {
                        format.rate = value.parse().context("invalid speech rate")?
                    }
                    "channels" => {
                        format.channels = value.parse().context("invalid speech channels")?
                    }
                    _ => {}
                }
            }
        }
        format.check()?;
        if !wave && mime != "application/octet-stream" {
            ensure!(
                length.is_none_or(|n| n <= format.limit() as u64),
                "speech too long"
            );
        }
        // A relay may label a WAV as generic binary. Do not hold up a raw
        // stream for a fourth byte once its prefix already rules out RIFF.
        let mut pending = source.next().await?.unwrap_or_default();
        while !pending.is_empty() && pending.len() < 4 && b"RIFF".starts_with(&pending) {
            let Some(bytes) = source.next().await? else {
                break;
            };
            pending.extend(bytes);
        }
        let mut remaining = None;
        if wave || pending.starts_with(b"RIFF") {
            let (fmt, start, size) = header(source, &mut pending).await?;
            format = fmt;
            remaining = size;
            ensure!(
                length.is_none_or(|len| len >= (start + size.unwrap_or_default()) as u64),
                "incomplete speech WAV"
            );
            pending.drain(..start);
        } else {
            ensure!(
                length.is_none_or(|n| n <= format.limit() as u64),
                "speech too long"
            );
        }
        Ok(Self {
            format,
            pending,
            remaining,
            consumed: 0,
        })
    }

    /// Network reads may divide either byte of a sample or the left and
    /// right halves of a frame. Never play a header, pad byte or trailing
    /// metadata. Average in i32 so two loud channels cannot wrap around.
    pub(super) async fn next(&mut self, source: &mut Source) -> Result<Option<Vec<u8>>> {
        let frame = self.format.frame();
        let mut bytes = std::mem::take(&mut self.pending);
        while bytes.len() < frame {
            if self.remaining == Some(0) {
                break;
            }
            let Some(chunk) = source.next().await? else {
                break;
            };
            if bytes.is_empty() {
                bytes = chunk;
            } else {
                bytes.extend(chunk);
            }
        }
        if let Some(left) = self.remaining {
            bytes.truncate(left);
        }
        if bytes.len() < frame {
            ensure!(
                self.consumed > 0 && bytes.is_empty() && self.remaining.is_none_or(|n| n == 0),
                "empty or incomplete speech PCM"
            );
            return Ok(None);
        }
        let whole = bytes.len() / frame * frame;
        self.consumed += whole;
        ensure!(self.consumed <= self.format.limit(), "speech too long");
        if let Some(left) = &mut self.remaining {
            *left -= whole;
        }
        self.pending.extend_from_slice(&bytes[whole..]);
        bytes.truncate(whole);
        if self.format.channels == 2 {
            for offset in (0..whole).step_by(4) {
                let left = i16::from_le_bytes([bytes[offset], bytes[offset + 1]]);
                let right = i16::from_le_bytes([bytes[offset + 2], bytes[offset + 3]]);
                let mono = ((i32::from(left) + i32::from(right)) / 2) as i16;
                bytes[offset / 2..offset / 2 + 2].copy_from_slice(&mono.to_le_bytes());
            }
            bytes.truncate(whole / 2);
        }
        Ok(Some(bytes))
    }
}

// A declared chunk size must never drive an unbounded allocation or read.
// The final read may also contain the first samples, retained by the caller.
async fn need(source: &mut Source, buf: &mut Vec<u8>, n: usize) -> Result<()> {
    ensure!(n <= MAX_HEADER, "oversized speech WAV header");
    while buf.len() < n {
        buf.extend(source.next().await?.context(FORMAT_ERROR)?);
    }
    Ok(())
}

async fn header(source: &mut Source, buf: &mut Vec<u8>) -> Result<(Format, usize, Option<usize>)> {
    need(source, buf, 12).await?;
    ensure!(&buf[..4] == b"RIFF" && &buf[8..12] == b"WAVE", FORMAT_ERROR);
    let riff = u32::from_le_bytes(buf[4..8].try_into()?);
    let mut pos = 12usize;
    let mut format = None;
    loop {
        need(source, buf, pos + 8).await?;
        let tag = &buf[pos..pos + 4];
        let size = u32::from_le_bytes(buf[pos + 4..pos + 8].try_into()?);
        pos += 8;
        if tag == b"data" {
            let format: Format = format.context("missing speech WAV format")?;
            // Unknown lengths occur on non-seekable streaming encoders.
            let size = match size {
                u32::MAX => None,
                0 if matches!(riff, 0 | u32::MAX) => None,
                n => {
                    let len = n as usize;
                    ensure!(
                        len > 0 && len.is_multiple_of(format.frame()),
                        "invalid speech WAV length"
                    );
                    ensure!(len <= format.limit(), "speech too long");
                    ensure!(
                        matches!(riff, 0 | u32::MAX) || pos + len <= riff as usize + 8,
                        "invalid speech RIFF length"
                    );
                    Some(len)
                }
            };
            return Ok((format, pos, size));
        }
        let fmt = tag == b"fmt ";
        ensure!(size <= MAX_HEADER as u32, "oversized speech WAV header");
        let end = pos + size as usize;
        need(source, buf, end).await?;
        if fmt {
            ensure!(format.is_none() && size >= 16, FORMAT_ERROR);
            let f = &buf[pos..end];
            let encoding = u16::from_le_bytes(f[..2].try_into()?);
            let channels = u16::from_le_bytes(f[2..4].try_into()?);
            let rate = u32::from_le_bytes(f[4..8].try_into()?);
            let info = Format { rate, channels }.check()?;
            ensure!(
                encoding == 1
                    && f[14..16] == 16u16.to_le_bytes()
                    && f[12..14] == (channels * 2).to_le_bytes()
                    && f[8..12] == (rate * u32::from(channels) * 2).to_le_bytes(),
                FORMAT_ERROR
            );
            format = Some(info);
        }
        // RIFF chunks occupy an even number of bytes, including unknown
        // metadata such as LIST or JUNK preceding the data chunk.
        pos = end + (size as usize & 1);
    }
}
