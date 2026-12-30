// This file is appended to render::tests in a disposable archive of a fixed
// CyberHand revision. The only new code is the choice of test inputs and
// collecting the RGBA result. All layout, glass, controls, type, attachment
// positioning and action transitions run in the unmodified product code.
#[test]
#[ignore = "requires the study backgrounds and a local GPU"]
fn launch_ui_reference() -> Result<()> {
    use std::path::PathBuf;
    let root = PathBuf::from(std::env::var_os("CH_REFERENCE_DIR").context("study folder")?);
    let sample: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.join("input.json"))?)?;
    let instance = instance();
    let adapter = pollster::block_on(adapter(&instance, None))?;
    let format = TextureFormat::Rgba8Unorm;
    let gpu = pollster::block_on(Graphics::get(instance, adapter, format, None))?;
    let mut results = Vec::new();
    let scale = sample["scale"].as_u64().context("DPI scale")? as f32;
    let (w, h) = ((WIDTH * scale) as u32, (HEIGHT * scale) as u32);
    let desktop = std::fs::read(root.join("crop.bgra"))?;
    assert_eq!(desktop.len(), (w * h * 4) as usize);
    let bg = Backdrop::blur(&desktop, w, h, scale);
    let mut target = offscreen::Offscreen::new(&gpu.device, w, h, format);

    for lang in ["zh", "en"] {
        let prompt = sample[lang]["prompt"].as_str().context("prompt")?;
        let change = sample[lang]["change"].as_str().context("change")?;
        let mut line = Line::new(w, scale);
        // Use the same two label variants exercised by the production
        // preview test. Never modify the desktop locale of the operator.
        line.chinese = lang == "zh";
        line.resize(w, scale);
        let mut draft = Input::default();
        draft.set_voice(Voice::Native);
        let mut frame = Frame {
            scale,
            blink: 1.,
            blend: DesktopBlend::Alpha,
            ..Default::default()
        };
        let renderer = Renderer::new(gpu.clone(), &line, &bg, &frame)?;
        for (state, expected, seconds) in [
            ("empty", Action::Voice, 0.1),
            ("draft", Action::Send, 2.8),
            ("running", Action::Stop, 3.4),
            ("steer", Action::Steer, 4.3),
            ("files", Action::Send, 0.7),
        ] {
            match state {
                "draft" => draft.replace(prompt),
                // Input::activate mutates only this in-memory editor.
                // No Harness runtime, transport, account or send endpoint
                // is present in this test. These are isolated UI states.
                "running" => assert_eq!(draft.activate(true), Some(Action::Send)),
                "steer" => draft.replace(change),
                "files" => {
                    draft = Input::default();
                    for path in sample[lang]["attachments"].as_array().context("attachments")? {
                        assert!(draft.attach(path.as_str().context("file name")?.into()));
                    }
                }
                _ => {}
            }
            frame.seconds = seconds;
            line.layout(&draft, &mut frame);
            assert_eq!(frame.action, expected);
            if matches!(state, "draft" | "steer") {
                // A line wider than the real field scrolls horizontally.
                // Require breathing room to avoid cropping its beginning.
                assert!(frame.caret + 4. * scale < frame.text_width, "shorten {state} for {lang}");
            }
            renderer.update_text(&line);
            let pixels = target.draw(&renderer, &frame)?;
            // Keep the original premultiplied layer so transmission can
            // be checked separately from the final desktop composite.
            std::fs::write(root.join(format!("{lang}-{state}.rgba")), &*pixels)?;
            results.push(serde_json::json!({
                "locale": lang, "state": state, "width": w, "height": h,
                "scale": scale, "action": format!("{expected:?}"),
                "caret": frame.caret / scale, "visible": frame.text_width / scale,
                "cards": frame.cards.len()
            }));
        }
    }
    std::fs::write(root.join("readback.json"), serde_json::to_vec_pretty(&results)?)?;
    Ok(())
}
