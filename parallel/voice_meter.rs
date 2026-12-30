// Test fixture appended ONLY to audio.rs in an isolated Git archive.
// Advance the real Take and Meter without a capture device, input queue,
// upload, or service. An integral sample clock avoids losing a fraction
// of a packet on each of the 60 pictures per second.
#[cfg(test)]
pub(crate) fn film_levels(pcm: &[i16], fps: usize, frames: usize) -> Result<Vec<[f32; BARS]>> {
    let meter = Arc::new(Meter::default());
    let mut take = Take::new(meter.clone())?;
    let mut bars = Vec::with_capacity(frames);
    for i in 0..frames {
        let first = i * RATE / fps;
        let end = (i + 1) * RATE / fps;
        take.append(Some(&pcm[first..end]), end - first);
        assert_eq!(meter.samples.load(Ordering::Acquire), end);
        bars.push(meter.levels(end));
    }
    Ok(bars)
}
