// Keep each native hot spot in the same place throughout a shot. An
// independent window would normally decide which way to flip its label.
#[test]
fn film_points() -> Result<()> {
    use std::{fs, io::Write};
    let root = std::path::PathBuf::from(std::env::var_os("PLATES").unwrap());
    let scale = 10.;
    let names = [
        "远山", "朝霞", "松林", "雁阵", "流云", "江水", "沙洲", "烟雨", "竹影", "归帆",
    ];
    for (i, color) in super::PALETTE.into_iter().enumerate() {
        for pulse in [false, true] {
            let view = View {
                color,
                pulse,
                name: names[i].into(),
                ..View::default()
            };
            let renderer = Renderer::new(scale, &view);
            let (pix, place) = renderer.render(&view, [0, 0], [4096, 2160])?;
            assert_eq!(place.offset, [80, 80]);
            pix.save_png(root.join(format!("agent-{i}-{}.png", pulse as u8)))?;
        }
    }
    let view = View {
        custom: true,
        follow: true,
        ..View::default()
    };
    let renderer = Renderer::new(scale, &view);
    let (layer, place) = renderer.render(&view, [0, 0], [4096, 2160])?;
    let mut animation = Animation::new(crate::film_pointer::paint);
    animation.layer = Some(layer);
    let mut file = fs::File::create(root.join("pointer.rgba"))?;
    for i in 0..720 {
        let now = animation.start + Duration::from_secs_f64(i as f64 / 60.);
        let image = animation.frame(&place, [0, 0], scale, now);
        // Tight crop in logical coordinates [-8, 26) x [-7, 32).
        for row in image.data().chunks_exact(640 * 4).skip(250) {
            file.write_all(&row[240 * 4..580 * 4])?;
        }
    }
    Ok(())
}
