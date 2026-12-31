// Compiled as an ignored test in the isolated copy of render/tests.rs.
// Same WGPU pipeline, font layout and premultiplied color as the application.
#[test]
#[ignore = "course capture with a supplied backdrop"]
fn course_plates() -> Result<()> {
    use anyhow::ensure;
    let root = std::path::PathBuf::from(std::env::var_os("CYBERHAND_COURSE").context("output")?);
    let shots: serde_json::Value = serde_json::from_slice(&std::fs::read(root.join("list.json"))?)?;
    let instance = instance();
    let adapter = pollster::block_on(adapter(&instance, None))?;
    let format = TextureFormat::Rgba8Unorm;
    let gpu = pollster::block_on(Graphics::get(instance, adapter, format, None))?;
    let scale = 3.;
    let (w, h) = (3180u32, 2172u32);
    let bytes = std::fs::read(root.join("paper.bgra"))?;
    ensure!(bytes.len() == (w * h * 4) as usize);
    let bg = Backdrop::blur(&bytes, w, h, scale);
    let frame = Frame { scale, info: Frame::SHEET, ..Frame::default() };
    let mut target = offscreen::Offscreen::new(&gpu.device, w, h, format);
    let mut sheet = None;
    let mut index = serde_json::Map::new();
    crate::providers::course_catalog(&shots["cases"], scale, |key, line, controls, hits| {
        ensure!((line.width, line.height) == (w, h));
        if sheet.is_none() {
            sheet = Some(Renderer::new(gpu.clone(), line, &bg, &frame)?);
        }
        let renderer = sheet.as_ref().unwrap();
        renderer.update_text(line);
        renderer.update_sheet(controls);
        let pixels = target.draw(renderer, &frame)?;
        std::fs::write(root.join(format!("{key}.rgba")), &*pixels)?;
        index.insert(key.into(), hits);
        eprintln!("Read back {key}");
        Ok(())
    })?;
    std::fs::write(root.join("hits.json"), serde_json::to_vec_pretty(&index)?)?;
    let factor = 5.;
    let (width, height) = ((WIDTH * factor) as u32, (HEIGHT * factor) as u32);
    let input_bytes = std::fs::read(root.join("editor.bgra"))?;
    ensure!(input_bytes.len() == (width * height * 4) as usize);
    let backdrop = Backdrop::blur(&input_bytes, width, height, factor);
    let mut target = offscreen::Offscreen::new(&gpu.device, width, height, format);
    for (name, text) in shots["prompts"].as_object().unwrap() {
        let mut line = Line::new(width, factor);
        line.chinese = name.starts_with("zh");
        line.resize(width, factor);
        let mut input = Input::default();
        input.set_voice(Voice::Native);
        let mut frame = Frame {
            scale: factor, blink: 1., blend: DesktopBlend::Alpha, ..Frame::default()
        };
        let renderer = Renderer::new(gpu.clone(), &line, &backdrop, &frame)?;
        input.replace(text.as_str().unwrap());
        line.layout(&input, &mut frame);
        ensure!(frame.caret + 2. * factor < frame.text_width, "draft does not fit: {name}");
        renderer.update_text(&line);
        std::fs::write(root.join(format!("{name}.rgba")), &*target.draw(&renderer, &frame)?)?;
    }
    crate::pointer::course_pointer(&root)?;
    Ok(())
}
