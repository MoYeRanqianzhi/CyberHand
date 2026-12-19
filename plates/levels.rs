// Step through the recorded dialogue at film time. Only the original
// PCM accumulator runs, so this cannot acquire a microphone or a session.
#[cfg(test)]
pub(crate) fn film_envelopes(samples: &[i16]) -> Vec<[f32; BARS]> {
    let meter = Arc::<Meter>::default();
    let mut take = Take::new(meter.clone()).unwrap();
    let mut frames = Vec::new();
    for i in 0..samples.len() * 60 / RATE {
        let end = i * RATE / 60;
        let block = &samples[take.pcm.len()..end];
        take.append(Some(block), block.len());
        frames.push(meter.levels(end));
    }
    frames
}
