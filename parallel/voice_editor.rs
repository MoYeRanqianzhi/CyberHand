// This fixture is appended to render/tests.rs, alongside the product's
// own offscreen tests. Exercise the normal microphone-button state change
// and the compact strip in one Input. Both widths get a fresh backdrop
// sampled under that exact window. No device or provider is initialized.
#[test]
#[ignore = "requires the two film backdrops and a local timing guide"]
fn film_voice() -> Result<()> {
    let dir = std::path::PathBuf::from(std::env::var_os("CH_FILM_DIR").context("film folder")?);
    let cue: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("cue.json"))?)?;
    let frame_no = |s: &str| cue[s].as_u64().unwrap() as usize;
    let (fps, begin, send, last) =
        (frame_no("fps"), frame_no("begin"), frame_no("send"), frame_no("frames"));
    let scale = frame_no("scale") as f32;
    let instance = instance();
    let adapter = pollster::block_on(adapter(&instance, None))?;
    let format = TextureFormat::Rgba8Unorm;
    let gpu = pollster::block_on(Graphics::get(instance, adapter, format, None))?;
    let mut log = Vec::new();
    for locale in ["zh", "en"] {
        let pcm = std::fs::read(dir.join(format!("{locale}.s16le")))?
            .chunks_exact(2)
            .map(|p| i16::from_le_bytes([p[0], p[1]]))
            .collect::<Vec<_>>();
        let levels = crate::audio::film_levels(&pcm, fps, send - begin)?;
        let root = dir.join(locale);
        std::fs::create_dir_all(&root)?;
        let mut input = Input::default();
        input.set_voice(Voice::Native);
        for (kind, width, range) in [
            ("typing", WIDTH, 0..begin),
            ("speaking", VOICE_WIDTH, begin..last),
        ] {
            let w = (width * scale) as u32;
            let h = (HEIGHT * scale) as u32;
            let desktop = std::fs::read(dir.join(format!("{kind}.bgra")))?;
            assert_eq!(desktop.len(), (w * h * 4) as usize);
            let bg = Backdrop::blur(&desktop, w, h, scale);
            let mut line = Line::new(w, scale);
            line.chinese = locale == "zh";
            line.resize(w, scale);
            let mut frame = Frame {
                scale, blink: 1., blend: DesktopBlend::Alpha, ..Default::default()
            };
            let renderer = Renderer::new(gpu.clone(), &line, &bg, &frame)?;
            let mut target = offscreen::Offscreen::new(&gpu.device, w, h, format);
            for i in range {
                if i == begin {
                    assert_eq!(input.activate(false), Some(Action::Voice));
                }
                if i == send {
                    assert_eq!(input.activate(false), Some(Action::Send));
                }
                assert_eq!(input.native(), i >= begin);
                frame.seconds = i as f32 / fps as f32;
                frame.blink = if input.native() { 0. } else { 1. };
                frame.bars.fill(0.);
                if (begin..send).contains(&i) {
                    input.set_voice_seconds(((i - begin + 1) / fps) as u64);
                    frame.bars = levels[i - begin];
                }
                line.layout(&input, &mut frame);
                assert_eq!(frame.action, if i < begin {
                    Action::Voice
                } else if i < send {
                    Action::Send
                } else {
                    Action::Stop
                });
                renderer.update_text(&line);
                let pixels = target.draw(&renderer, &frame)?;
                std::fs::write(root.join(format!("{i:04}.rgba")), &*pixels)?;
                log.push(serde_json::json!({
                    "language":locale, "frame":i, "size":[w,h],
                    "action":format!("{:?}", frame.action),
                    "elapsed":frame.voice_seconds, "wave":frame.wave, "levels":frame.bars
                }));
            }
        }
    }
    std::fs::write(dir.join("actions.json"), serde_json::to_vec_pretty(&log)?)?;
    Ok(())
}
