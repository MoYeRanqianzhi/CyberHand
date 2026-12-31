// Appended only to the archived tray module for the lesson. A fresh
// catalogue keeps the popup identical to a first launch with no accounts.
// Reuse production menu actions, Panel layout, icon shader and WGPU path.
#[cfg(test)]
pub(crate) fn course_tray(
    root: &std::path::Path,
    scale: f32,
    surface: &mut impl FnMut(&str, crate::input::Line, crate::render::Frame) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    use crate::controls::{Controls, Item};
    use crate::input::Line;
    use crate::palette::{Panel, ROW, TOP};
    use crate::render::Frame;
    use anyhow::{Context, ensure};

    // At shell size the close-up shader must reproduce the original
    // pixel for pixel, allowing only the last bit of f32 rounding.
    for i in 0..SIDE * SIDE {
        let x = (i % SIDE) as f32 + 0.5;
        let y = (i / SIDE) as f32 + 0.5;
        let expected = lens(x, y);
        let actual = lesson_lens(x, y, 1.);
        ensure!(actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1),
            "tray close-up changed the native icon at {x}, {y}");
    }
    const SIZE: usize = 1024;
    let scale_icon = SIZE as f32 / SIDE as f32;
    let at = |i: usize| (i as f32 + 0.5) / scale_icon;
    let icon: Vec<u8> = (0..SIZE * SIZE)
        .flat_map(|i| lesson_lens(at(i % SIZE), at(i / SIZE), scale_icon))
        .collect();
    std::fs::write(root.join("tray-icon.rgba"), icon)?;
    let mut rows = serde_json::Map::new();
    for lang in ["zh", "en"] {
        let temp = tempfile::tempdir()?;
        let mut controls = Controls::default();
        controls.load(temp.path())?;
        controls.chinese = lang == "zh";
        let mut menu = controls.menu(Task::Idle, false);
        // TrayMenu::open adds navigation hints before building the root.
        for item in &mut menu.items {
            if !item.children.is_empty() {
                item.hint = "›".into();
            } else if item.command.is_none() {
                item.hint = "—".into();
            }
        }
        let models = menu.items.iter().position(|i|
            i.children.iter().any(|c| c.command == Some(Command::Providers))
        ).context("no provider menu")?;
        let mut draw = |key: &str, mut panel: Panel, index: usize| -> anyhow::Result<()> {
            for _ in 0..index {
                panel.step(true);
            }
            let mut line = Line::new((338. * scale).round() as u32, scale);
            line.chinese = controls.chinese;
            let pixels = panel.contents(&mut line, scale, 338.);
            let y = TOP + ROW * (index as f32 + 0.5);
            ensure!(y * scale < pixels.height as f32, "tray item below the fold: {key}");
            let name = format!("{lang}/tray-{key}");
            rows.insert(name.clone(), serde_json::json!([TOP, ROW, y]));
            line.width = pixels.width;
            line.height = pixels.height;
            line.mask = pixels.mask;
            surface(&name, line, Frame {
                scale, info: pixels.info, appearance: controls.appearance(), ..Frame::default()
            })
        };
        let panel = || Panel::choices("CyberHand Harness", menu.items.clone());
        for (key, cmd) in [("show", Command::Show), ("settings", Command::Settings),
                           ("reload", Command::Reload)] {
            let index = menu.items.iter().position(|i| i.command.as_ref() == Some(&cmd))
                .context("missing tray action")?;
            draw(key, panel(), index)?;
        }
        draw("model", panel(), models)?;
        let menu = &menu.items[models];
        let mut children = vec![Item::new(controls.tr("←  返回", "←  Back"), Command::Cancel)];
        children.extend_from_slice(&menu.children);
        let manage = children.iter().position(|i| i.command == Some(Command::Providers))
            .context("no provider command")?;
        draw("back", Panel::choices(&menu.label, children.clone()), 0)?;
        draw("manage", Panel::choices(&menu.label, children), manage)?;
        // Open the same settings list as the tray command. Find the row
        // by action to keep the pointer on target if the order changes.
        let mut settings = controls.settings(false);
        let shortcut = (0..11).find(|_| {
            if settings.selected_item().and_then(|i| i.command.as_ref()) == Some(&Command::Shortcuts) {
                true
            } else {
                settings.step(true);
                false
            }
        }).context("no shortcut settings")?;
        draw("preferences", controls.settings(false), shortcut)?;
    }
    std::fs::write(root.join("tray.json"), serde_json::to_vec_pretty(&rows)?)?;
    Ok(())
}
