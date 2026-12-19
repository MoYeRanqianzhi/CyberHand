// This unit lives inside render::tests in an isolated source archive. It
// lets the actual application choose its layout, text, clock and optics.
// A uniform field leaves the transmitted light available to the film set.
#[test]
fn film_voice() -> Result<()> {
    use std::{fs, io::Write};
    let root = std::path::PathBuf::from(std::env::var_os("PLATES").unwrap());
    let bytes = fs::read(root.join("take.s16"))?;
    let samples: Vec<_> = bytes
        .chunks_exact(2)
        .map(|s| i16::from_le_bytes([s[0], s[1]]))
        .collect();
    let levels = crate::audio::film_envelopes(&samples);
    let scale = 8.;
    let w = (VOICE_WIDTH * scale) as u32;
    let h = (HEIGHT * scale) as u32;
    let instance = instance();
    let format = TextureFormat::Rgba8Unorm;
    let gpu = pollster::block_on(adapter(&instance, None)).context("graphics adapter")?;
    let gpu = pollster::block_on(Graphics::get(instance, gpu, format, None))?;
    let mut line = Line::new(w, scale);
    let mut input = Input::default();
    input.set_voice(Voice::Native);
    assert!(input.begin_speech());
    let mut frame = Frame {
        scale,
        blend: DesktopBlend::Live,
        ..Frame::default()
    };
    line.layout(&input, &mut frame);
    let bg = Backdrop::blur(&[128; 64 * 64 * 4], 64, 64, 1.);
    let renderer = Renderer::new(gpu, &line, &bg);
    let mut target = offscreen::Offscreen::new(&renderer.gpu.device, w, h + line.height, format);
    let mut output = fs::File::create(root.join("voice.rgba"))?;
    for (i, bars) in levels.into_iter().enumerate() {
        frame.seconds = i as f32 / 60.;
        frame.bars = bars;
        if i % 60 == 0 {
            input.set_voice_seconds((i / 60) as u64);
            line.layout(&input, &mut frame);
            renderer.update_text(&line);
        }
        let pixels = target.draw(&renderer, &frame)?;
        // The bottom mask belongs to DirectComposition. For native
        // voice, the timer already lives on the transparent layer.
        output.write_all(&pixels[..(w * h * 4) as usize])?;
    }
    Ok(())
}
