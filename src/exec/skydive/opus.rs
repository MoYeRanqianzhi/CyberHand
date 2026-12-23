//! Opus uses a 48 kHz RTP clock even for a mono, 16 kHz microphone.
//! Let libopus do the rate conversion and stereo downmix directly into
//! the speaker's 24 kHz format. No intermediate 48 kHz PCM is retained.
use anyhow::{Result, ensure};
use opusic_c::{Application, Bitrate, Channels, Decoder, Encoder, ErrorCode, SampleRate};
use rtc::media::Sample;

const FRAME_MS: u64 = 20;
const MAX_SAMPLES: usize = 120 * 24;

fn codec(error: ErrorCode) -> anyhow::Error {
    anyhow::anyhow!("Skydive Opus: {}", error.message())
}

pub(super) struct Microphone(Encoder);

impl Microphone {
    pub fn new() -> Result<Self> {
        let mut encoder =
            Encoder::new(Channels::Mono, SampleRate::Hz16000, Application::Voip).map_err(codec)?;
        encoder.set_bitrate(Bitrate::Value(24_000)).map_err(codec)?;
        Ok(Self(encoder))
    }

    pub fn encode(&mut self, frame: &[u8; 640]) -> Result<Sample> {
        // opusic-c exposes the signed PCM bits as native u16 words.
        let pcm: [u16; 320] =
            std::array::from_fn(|i| u16::from_le_bytes([frame[i * 2], frame[i * 2 + 1]]));
        let mut payload = [0; 1000];
        let len = self.0.encode_to_slice(&pcm, &mut payload).map_err(codec)?;
        Ok(Sample {
            data: payload[..len].to_vec().into(),
            duration: std::time::Duration::from_millis(FRAME_MS),
            ..Sample::new(std::time::Instant::now())
        })
    }
}

pub(super) struct Speaker {
    decoder: Decoder,
    // Wrap comparisons within a single stream. After an interruption,
    // preserve the high-water mark but never conceal the cut as packet loss.
    next: Option<u32>,
    sequence: Option<u16>,
}

impl Speaker {
    pub fn new() -> Result<Self> {
        Ok(Self {
            decoder: Decoder::new(Channels::Mono, SampleRate::Hz24000).map_err(codec)?,
            next: None,
            sequence: None,
        })
    }

    pub fn clear(&mut self) -> Result<()> {
        self.sequence = None;
        self.decoder.reset().map_err(codec)
    }

    // Offer a short reordering window only for one missing packet.
    // Neither RTP padding nor a silent interval alone warrants a wait.
    pub fn missing_one(&self, sequence: u16, timestamp: u32) -> bool {
        self.sequence.is_some_and(|s| s.wrapping_add(2) == sequence)
            && self.next.is_some_and(|t| {
                (120..=2 * MAX_SAMPLES as u32).contains(&timestamp.wrapping_sub(t))
            })
    }

    pub fn decode(&mut self, sequence: u16, timestamp: u32, data: &[u8]) -> Result<Vec<u8>> {
        let gap = timestamp.wrapping_sub(self.next.unwrap_or(timestamp));
        if gap > i32::MAX as u32 || data.is_empty() {
            return Ok(Vec::new());
        }
        let mut pcm = [0; MAX_SAMPLES];
        let mut output = Vec::new();
        // RTP padding consumes sequence numbers. A timestamp gap without
        // a sequence gap can instead be intentional discontinuous transmission.
        // Conceal at most 120 ms, in exact multiples of Opus's 2.5 ms unit.
        if gap != 0
            && let Some(previous) = self.sequence
        {
            if sequence != previous.wrapping_add(1)
                && gap <= MAX_SAMPLES as u32 * 2
                && gap.is_multiple_of(120)
            {
                let samples = gap as usize / 2;
                let n = self
                    .decoder
                    .decode_to_slice(&[], &mut pcm[..samples], false)
                    .map_err(codec)?;
                output.extend(pcm[..n].iter().flat_map(|v| v.to_le_bytes()));
            } else {
                self.clear()?;
            }
        }
        ensure!(data.len() <= 65535, "oversized Opus packet");
        let n = self
            .decoder
            .decode_to_slice(data, &mut pcm, false)
            .map_err(codec)?;
        self.next = Some(timestamp.wrapping_add(2 * n as u32));
        self.sequence = Some(sequence);
        output.extend(pcm[..n].iter().flat_map(|v| v.to_le_bytes()));
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mono_round_trip_wrap_loss_and_clear() -> Result<()> {
        let mut mic = Microphone::new()?;
        let mut speaker = Speaker::new()?;
        let frame = std::array::from_fn(|i| {
            let phase = (i / 2) as f32 * std::f32::consts::TAU / 40.;
            ((phase.sin() * 12_000.) as i16).to_le_bytes()[i % 2]
        });
        let packet = mic.encode(&frame)?;
        assert_eq!(packet.duration.as_millis(), 20);
        let t = u32::MAX - 959;
        let pcm = speaker.decode(65535, t, &packet.data)?;
        assert_eq!(pcm.len(), 960);
        assert!(
            pcm.as_chunks::<2>()
                .0
                .iter()
                .any(|&b| i16::from_le_bytes(b).abs() > 1000)
        );
        let second = mic.encode(&frame)?;
        assert_eq!(speaker.decode(0, 0, &second.data)?.len(), 960);
        assert!(speaker.decode(65535, t, &packet.data)?.is_empty());
        assert!(speaker.decode(0, 0, &second.data)?.is_empty());
        assert_eq!(speaker.decode(2, 1920, &second.data)?.len(), 1920);
        speaker.clear()?;
        assert!(speaker.decode(1, 960, &second.data)?.is_empty());
        assert_eq!(speaker.decode(4, 3840, &second.data)?.len(), 960);
        assert_eq!(speaker.decode(7, 960_000, &second.data)?.len(), 960);
        Ok(())
    }
}
