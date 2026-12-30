// Appended to the existing GPU tests of an isolated source archive. Let
// Input consume each transition in order. No transport, agent, runtime
// or OS window exists here. In particular activate(true) changes only the
// in-memory task state, and can't actually release or send anything.
#[test]
#[ignore = "offscreen negative, requires the film backdrop"]
fn film_editor() -> Result<()> {
    let dir = std::path::PathBuf::from(std::env::var_os("CH_FILM_DIR").context("film folder")?);
    let data: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("keys.json"))?)?;
    let instance = instance();
    let adapter = pollster::block_on(adapter(&instance, None))?;
    let format = TextureFormat::Rgba8Unorm;
    let gpu = pollster::block_on(Graphics::get(instance, adapter, format, None))?;
    let scale = 5.;
    let (w, h) = ((WIDTH * scale) as u32, (HEIGHT * scale) as u32);
    let desktop = std::fs::read(dir.join("desktop.bgra"))?;
    assert_eq!(desktop.len(), (w*h*4) as usize);
    let bg = Backdrop::blur(&desktop, w, h, scale);
    let mut target = offscreen::Offscreen::new(&gpu.device, w, h, format);
    let mut log = Vec::new();
    for take in data.as_array().context("editor cues")? {
        let name = take["name"].as_str().context("shot")?;
        let root = dir.join(name);
        std::fs::create_dir_all(&root)?;
        let mut line = Line::new(w, scale);
        line.chinese = name.starts_with("zh");
        line.resize(w, scale);
        let mut input = Input::default();
        input.set_voice(Voice::Native);
        let mut frame = Frame {
            scale, blink: 1., blend: DesktopBlend::Alpha, ..Default::default()
        };
        let renderer = Renderer::new(gpu.clone(), &line, &bg, &frame)?;
        let mut last = 0;
        let mut maximum = 0_f32;
        let mut cards = 0;
        let mut transitions = Vec::new();
        let mut light = activation::ActivationLight::default();
        let mut mode = 0;
        let start = std::time::Instant::now();
        let mut lit = 0;
        let mut previous = None;
        for (i, cue) in take["frames"].as_array().unwrap().iter().enumerate() {
            if let Some(text) = cue["type"].as_str() {
                input.replace(text);
                last = i;
            }
            if let Some(path) = cue["attach"].as_str() {
                assert!(input.attach(path.into()), "file not accepted");
                last = i;
            }
            if let Some(action) = cue["activate"].as_str() {
                let submitted = input.activate(true).context("expected a local action")?;
                assert_eq!(format!("{submitted:?}"), action);
                last = i;
            }
            frame.seconds = i as f32 / 60.;
            // Supply the same one-shot activation that the production
            // tray can request. The renderer owns every light and colour.
            if cue["ultrahand"].as_bool() == Some(true) {
                mode |= activation::ULTRAHAND;
            }
            // A later request can opt into sustained work with a model
            // that advertises the capability. The real renderer samples
            // its own single 1.15 s caustic, once, on the visible rim.
            if cue["persistent"].as_bool() == Some(true) {
                mode |= activation::PERSISTENT;
            }
            let now = start + std::time::Duration::from_secs_f64(i as f64 / 60.);
            frame.activation = light.sample(mode, true, now);
            lit += usize::from(frame.activation > 0.);
            frame.blink = if (i-last) % 65 < 37 { 1. } else { 0. };
            line.layout(&input, &mut frame);
            if previous != Some(frame.action) {
                transitions.push((i,format!("{:?}",frame.action)));
                previous = Some(frame.action);
            }
            maximum = maximum.max(frame.caret / scale);
            cards = cards.max(frame.cards.len());
            assert!(frame.caret + 3.*scale < frame.text_width, "excess text at {name} frame {i}");
            renderer.update_text(&line);
            let pixels = target.draw(&renderer, &frame)?;
            std::fs::write(root.join(format!("{i:04}.rgba")), &*pixels)?;
        }
        assert_eq!(cards, take["cards"].as_u64().unwrap() as usize);
        log.push(serde_json::json!({
            "shot": name, "max_caret": maximum, "cards": cards,
            "size":[w,h], "actions": transitions, "light_frames":lit,
        }));
        eprintln!("{name} {transitions:?} max {maximum} cards {cards}");
    }
    std::fs::write(dir.join("actions.json"),serde_json::to_vec_pretty(&log)?)?;
    Ok(())
}
