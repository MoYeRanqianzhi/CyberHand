//! A conservative transport gate for standby. Only the remote detector
//! can recognize a keyword. Once it does, the continuous recorder takes
//! over without any of this filtering.
use super::{PACKET, Packet};
use std::collections::VecDeque;

// Keep 320 ms leading up to the first candidate, plus the two packets
// needed to reject a lone click. Keep a real 800 ms tail for decoders
// that need trailing context, then start a fresh stream for new speech.
const LEAD: usize = 10;
const TAIL: usize = 20;

#[derive(Default)]
struct Floor {
    noise: f32,
    recent: f32,
    stable: u8,
}

impl Floor {
    /// Follow decreases quickly, but require a stable plateau before
    /// treating an abrupt increase as a fan or a changed device gain.
    /// Track each band independently so a low rumble cannot mask a
    /// quiet higher-frequency onset.
    fn changed(&mut self, power: f32) -> bool {
        let level = power.sqrt();
        let active = level > self.noise * 1.35 + 1.5;
        if (self.recent - level).abs() < self.recent * 0.27 + 2. {
            self.stable = self.stable.saturating_add(1);
        } else {
            self.stable = 0;
        }
        self.recent += (level - self.recent) * 0.25;
        let rate = if level < self.noise || self.stable >= 16 {
            0.2
        } else if active {
            0.003
        } else {
            0.065
        };
        self.noise += (level - self.noise) * rate;
        active
    }
}

#[derive(Default)]
pub(super) struct Activity {
    bands: [Floor; 3],
    previous: bool,
    remaining: usize,
    lead: VecDeque<Packet>,
}

impl Activity {
    // A two-level Haar decomposition uses sums and differences only.
    // Subtract DC from the low band. Examine the distribution of
    // energy across four 10 ms slices to reject short impulses.
    fn candidate(&mut self, input: &[i16; PACKET]) -> bool {
        let mut bands = [0_i64; 3];
        let mut total = 0_i64;
        let mut slices = [0_i64; 4];
        for (slot, block) in slices.iter_mut().zip(input.as_chunks::<{ PACKET / 4 }>().0) {
            let mut sum = 0_i64;
            let mut square = 0_i64;
            for samples in block.as_chunks::<4>().0 {
                let [a, b, c, d] = samples.map(i64::from);
                let left = a + b;
                let right = c + d;
                sum += left + right;
                square += a * a + b * b + c * c + d * d;
                bands[0] += (left + right).pow(2);
                bands[1] += (left - right).pow(2);
                bands[2] += 2 * ((a - b).pow(2) + (c - d).pow(2));
            }
            total += sum;
            *slot = square - sum * sum / block.len() as i64;
        }
        bands[0] -= 4 * total * total / PACKET as i64;
        let mut novel = false;
        for (floor, power) in self.bands.iter_mut().zip(bands) {
            novel |= floor.changed(power as f32 / (4 * PACKET) as f32);
        }
        let energy = slices.iter().sum::<i64>();
        novel
            && energy >= 12 * 12 * PACKET as i64
            && slices.iter().max().copied().unwrap() * 100 < energy * 96
    }

    /// A nonempty drain is always contiguous. No interpolated frames
    /// or silence markers are added to the service protocol.
    pub(super) fn push(
        &mut self,
        packet: Packet,
    ) -> std::collections::vec_deque::Drain<'_, Packet> {
        let speech = self.candidate(&packet);
        let send = self.remaining > 0 || (speech && self.previous);
        if speech && send {
            self.remaining = TAIL;
        } else {
            self.remaining = self.remaining.saturating_sub(1);
        }
        self.previous = speech;
        if self.lead.len() == LEAD {
            self.lead.pop_front();
        }
        self.lead.push_back(packet);
        let n = if send { self.lead.len() } else { 0 };
        self.lead.drain(..n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeroize::Zeroizing;

    pub(super) fn tone(peak: i16) -> Packet {
        Zeroizing::new(std::array::from_fn(|i| {
            (f32::from(peak) * (i as f32 * 0.156).sin()) as i16
        }))
    }

    #[test]
    #[ignore = "one hour of synthetic PCM per scene, use a release build"]
    fn measure_standby_gate() {
        use std::{hint::black_box, time::Instant};
        let mut impulse = tone(0);
        impulse[14] = 22000;
        let scenes = [
            ("silence", vec![tone(0)]),
            ("hum", vec![tone(230)]),
            ("typing", vec![tone(0), impulse, tone(0), tone(0)]),
            (
                "intermittent",
                (0..250)
                    .map(|i| tone(if i < 24 { 24 + i * 3 } else { 0 }))
                    .collect(),
            ),
        ];
        for (name, frames) in scenes {
            let mut gate = Activity::default();
            let start = Instant::now();
            let mut sent = 0;
            for frame in frames.iter().cycle().take(90_000) {
                sent += gate.push(black_box(frame.clone())).count();
            }
            println!(
                "{name} {:?} transmitted {} bytes, {:.2} seconds",
                start.elapsed(),
                sent * 2 * PACKET,
                sent as f64 / 25.
            );
        }
    }

    #[test]
    fn retains_weak_onset_tail_and_every_packet_within_a_pause() {
        let mut gate = Activity::default();
        for _ in 0..1500 {
            assert_eq!(gate.push(tone(0)).count(), 0);
        }
        assert_eq!(gate.push(tone(24)).count(), 0);
        let lead = gate.push(tone(40)).collect::<Vec<_>>();
        assert_eq!(lead.len(), LEAD);
        assert_eq!(&*lead[LEAD - 2], &*tone(24));
        for _ in 0..TAIL - 1 {
            assert_eq!(gate.push(tone(0)).count(), 1);
        }
        assert_eq!(gate.push(tone(90)).count(), 1);
        for _ in 0..TAIL {
            assert_eq!(gate.push(tone(0)).count(), 1);
        }
        assert_eq!(gate.push(tone(0)).count(), 0);
    }

    #[test]
    fn rejects_dc_impulses_and_steady_hum_without_missing_a_new_band() {
        let mut gate = Activity::default();
        for i in 0..100 {
            let mut packet = Zeroizing::new([256; PACKET]);
            packet[i * 3] = i16::MAX;
            assert_eq!(gate.push(packet).count(), 0);
        }
        let hum = || {
            Zeroizing::new(std::array::from_fn(|i| {
                (360. * (i as f32 * 0.024).sin()) as i16
            }))
        };
        let sent: usize = (0..1500).map(|_| gate.push(hum()).count()).sum();
        assert!(sent < 80, "sent {sent} of 1500 packets");
        for i in 0..2 {
            let mut mixed = hum();
            for (a, b) in mixed.iter_mut().zip(tone(96).iter()) {
                *a += b;
            }
            assert_eq!(gate.push(mixed).count(), i * LEAD);
        }
    }
}
