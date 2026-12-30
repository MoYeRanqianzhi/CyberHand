// This test lives inside the core's rasterizer in a temporary git archive.
// The sibling module is the original Harness painter, with a crate alias to
// allow it to run here. These test-only files never enter either executable.
#[cfg(test)]
#[path = "film_painter.rs"]
mod film_painter;

#[test]
#[ignore = "save the actual pointer pixels for the bilingual camera"]
fn film_cursors() -> Result<()> {
    let root = std::path::PathBuf::from(std::env::var_os("CH_FILM_DIR").context("film folder")?);
    let requests: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.join("roles.json"))?)?;
    let mut labels = serde_json::Map::new();
    for role in requests.as_array().unwrap() {
        let name = role["name"].as_str().unwrap();
        let scale = 8.;
        let view = View {
            color: role["color"].as_u64().unwrap() as u32,
            name: role["role"].as_str().unwrap().into(),
            pulse: role["pulse"].as_bool().unwrap(),
            ..Default::default()
        };
        let at = [1280, 720];
        let (bitmap, placement) = Renderer::new(scale, &view).render(&view, at, [3200, 1800])?;
        if !view.name.is_empty() {
            assert!(bitmap.width() > (scale*40.) as u32, "missing label font");
        }
        std::fs::write(root.join(format!("{name}.rgba")), bitmap.data())?;
        labels.insert(name.to_owned(), serde_json::json!({
            "size": [bitmap.width(),bitmap.height()], "at": placement.offset, "scale": scale,
        }));
    }
    std::fs::write(root.join("labels.json"),serde_json::to_vec_pretty(&labels)?)?;

    // Keep enough supersampling for inspection at 4K. The up-left corner
    // is the physical tip, including the final opaque PEARL contact.
    let scale = 8.;
    let view = View {follow: true, custom: true, ..Default::default()};
    let (base, placement) = Renderer::new(scale, &view).render(&view, [0,0], [3200,1800])?;
    assert_eq!(placement.offset, [256,256]);
    for i in 0..=302 {
        let mut pix = base.clone();
        let press = (i >= 270).then(|| ([0,0],Duration::from_secs_f32((i-270) as f32/60.)));
        film_painter::paint(&mut PointerFrame {
            scale, elapsed: Duration::from_secs_f32(i as f32/60.), press,
            image: &mut pix, radius: 256, offset: placement.offset,
        });
        assert_eq!(pix.pixel(256,256).unwrap().alpha(), 255);
        std::fs::write(root.join(format!("tip-{i:03}.rgba")),pix.data())?;
    }
    // Hold the reference and let the second view play the intervening
    // 39 frames in real time. Read every highlight from the painter.
    // The actual test checks six user scales separately. This enlarged
    // capture is a demonstration, with a tip assertion on every frame.
    let scale = 32.;
    let (base, placement) = Renderer::new(scale, &view).render(&view, [0,0], [6400,3600])?;
    assert_eq!(placement.offset, [1024,1024]);
    for i in 0..=39 {
        let mut pix = base.clone();
        film_painter::paint(&mut PointerFrame {
            scale, elapsed: Duration::from_secs_f32(i as f32 / 60.), press: None,
            image: &mut pix, radius: 1024, offset: placement.offset,
        });
        let at = (1024 * 2048 + 1024) * 4;
        assert_eq!(&pix.data()[at..at+4], &[245, 255, 255, 255]);
        std::fs::write(root.join(format!("probe-{i:03}.rgba")),pix.data())?;
    }
    Ok(())
}
