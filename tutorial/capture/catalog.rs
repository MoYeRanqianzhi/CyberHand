// This hook is appended to providers.rs in the throwaway recording tree.
// Exercise the same layout, form edits, catalogue writes and main model
// selection as the native window, without opening a desktop or a network.
#[cfg(test)]
pub(crate) fn course_catalog(
    cases: &serde_json::Value,
    scale: f32,
    saved: &mut serde_json::Map<String, serde_json::Value>,
    mut save: impl FnMut(&str, &crate::input::Line, &[u8], serde_json::Value) -> Result<()>,
) -> Result<()> {
    use draw::{Fonts, Painter};
    use page::{Action, Geometry, Page};
    use store::Catalog;
    let (w, h) = (1060., 724.);
    let mut pixels = tiny_skia::Pixmap::new((w * scale) as u32, (h * scale) as u32).unwrap();

    for language in ["zh", "en"] {
        let lang = Language(language == "zh");
        let mut line = crate::input::Line::new(pixels.width(), scale);
        line.chinese = lang.0;
        let mut fonts = Fonts::new(line);
        for item in cases.as_array().unwrap() {
            let id = item["id"].as_str().unwrap();
            let url = item["base"].as_str().unwrap();
            let model = item["model"].as_str().unwrap();
            let api = item["api"].as_str().unwrap();
            let full = item["detail"].as_bool().unwrap_or(false);
            let temp = tempfile::tempdir()?;
            let home = temp.path();
            let mut controls = Controls::default();
            controls.load(home)?;
            let mut page = Page::new(Catalog::open(home)?, lang, "");
            let mut expose = |p: &Page, key: &str| -> Result<Geometry> {
                let mut painter = Painter {
                    pix: &mut pixels, fonts: &mut fonts, maximized: false, scale, clip: [0., h],
                };
                let geo = layout::paint(&mut painter, p, w, h, false);
                if full || (id == "claude" && key == "menu")
                    || matches!(
                        key, "channel" | "deployed" | "image" | "audio" | "video" | "added" | "active"
                    )
                {
                    let mut regions = serde_json::Map::new();
                    for hit in &geo.hits {
                        let r = hit.rect;
                        // Cache only live targets. For example a modal
                        // menu invalidates the buttons below it.
                        if geo.hit([r.x + r.w * 0.5, r.y + r.h * 0.5]).as_ref() == Some(&hit.action) {
                            let action = format!("{:?}", hit.action);
                            regions.insert(action, serde_json::json!([r.x, r.y, r.w, r.h]));
                        }
                    }
                    save(&format!("{language}/{id}-{key}"), &fonts.line, pixels.data(), regions.into())?;
                }
                Ok(geo)
            };
            // A deliberate missed hit must fail the shoot rather than
            // leave the camera pointing at a disabled or covered widget.
            let click = |p: &mut Page, g: &Geometry, a: Action| -> Result<Effect> {
                let r = g.hits.iter().find(|hit| hit.action == a).with_context(|| format!("{id} {a:?}"))?.rect;
                let hit = g.hit([r.x + r.w * 0.5, r.y + r.h * 0.5]);
                ensure!(hit.as_ref() == Some(&a), "unreachable {a:?} at {r:?}, hit {hit:?}");
                // The native pointer focuses a field on press. choose()
                // alone handles button actions when the pointer lifts.
                if matches!(a, Action::Field(_)) {
                    p.focus(Some(a.clone()), false);
                }
                Ok(p.choose(a, g))
            };
            let field = |p: &mut Page, g: &Geometry, name: &'static str, value: &str| -> Result<()> {
                click(p, g, Action::Field(name))?;
                if name == "secret" {
                    p.secret(value, None);
                } else {
                    ensure!(p.edit.insert_plain(value));
                    p.typed();
                    ensure!(p.text(name) == value, "field {name} did not receive the requested text");
                }
                Ok(())
            };
            let store = |p: &mut Page, g: &Geometry, live: &mut Controls| -> Result<()> {
                ensure!(matches!(click(p, g, Action::Save)?, Effect::Save(false)));
                let (name, next) = p.catalog.save(&p.provider, p.form.as_ref().unwrap(), false, live, lang)?;
                p.refresh(Catalog::open(home)?, &live.selected, &name);
                live.adopt_profiles(next.context("incomplete model")?);
                p.current.clone_from(&live.selected);
                p.notice = Some((lang.tr("已保存", "Saved").into(), false));
                Ok(())
            };

            let g = expose(&page, "start")?;
            click(&mut page, &g, Action::NewProvider)?;
            let g = expose(&page, "blank")?;
            field(&mut page, &g, "id", id)?;
            let g = expose(&page, "name")?;
            click(&mut page, &g, Action::Select("api"))?;
            let g = expose(&page, "menu")?;
            let index = page.menu.as_ref().unwrap().items.iter().position(|(value, _)| value == api).unwrap();
            click(&mut page, &g, Action::Pick(index))?;
            let g = expose(&page, "protocol")?;
            field(&mut page, &g, "base_url", url)?;
            let g = expose(&page, "address")?;
            if id == "openai" {
                // Photograph the alternative without storing an environment
                // name in the main example. No variable is ever resolved.
                field(&mut page, &g, "api_key_env", "OPENAI_API_KEY")?;
                expose(&page, "variable")?;
                // Discard this unsaved draft instead of simulating the
                // confirmation sheet when leaving a dirty form.
                page = Page::new(Catalog::open(home)?, lang, "");
                let reset = expose(&page, "start")?;
                click(&mut page, &reset, Action::NewProvider)?;
                field(&mut page, &g, "id", id)?;
                click(&mut page, &g, Action::Select("api"))?;
                let menu = expose(&page, "menu")?;
                click(&mut page, &menu, Action::Pick(index))?;
                field(&mut page, &g, "base_url", url)?;
            }
            if item["auth"] == "key" {
                // Deliberately invalid dummy string. Only the masked
                // result passes through the application's glyph system.
                field(&mut page, &g, "secret", "not-a-credential")?;
            } else if let Some(variable) = item["env"].as_str() {
                field(&mut page, &g, "api_key_env", variable)?;
            }
            if let Some(header) = item["session_header"].as_str() {
                // The application supplies its task ID at send time.
                // Only record the header name, never a session value.
                let g = expose(&page, "missing")?;
                field(&mut page, &g, "session_header", header)?;
            }
            let g = expose(&page, "channel")?;
            store(&mut page, &g, &mut controls)?;
            let g = expose(&page, "saved")?;
            click(&mut page, &g, Action::NewModel)?;
            let g = expose(&page, "empty")?;
            field(&mut page, &g, "id", model)?;
            let mut g = expose(&page, "deployed")?;
            // A model ID never conveys its input capabilities to the form.
            // Hit each real checkbox and photograph every intermediate state.
            // This also handles a future build that changes a default.
            for mode in ["image", "audio", "video"] {
                let wanted = item["input"].as_array().unwrap().iter().any(|m| m == mode);
                if page.form.as_ref().unwrap().has_mode("input", mode) != wanted {
                    click(&mut page, &g, Action::Toggle("input", mode))?;
                }
                if wanted {
                    g = expose(&page, mode)?;
                }
            }
            store(&mut page, &g, &mut controls)?;
            let g = expose(&page, "added")?;
            let selection = format!("{id}/{model}");
            let Effect::Use(wire) = click(&mut page, &g, Action::Use(selection.clone()))? else {
                anyhow::bail!("no use action");
            };
            page.catalog.check()?;
            controls.loaded.check(&page.catalog.config, &wire)?;
            controls.select(&Setting::Model(wire), Some(home))?;
            page.current.clone_from(&controls.selected);
            page.notice = Some((lang.tr("已设为 Harness 主模型", "Selected as the Harness model.").into(), false));
            expose(&page, "active")?;
            let mut reread = Controls::default();
            reread.load(home)?;
            ensure!(reread.selected == selection);
            // Check the resolved model after a fresh read. Defaults and
            // inheritance may leave a field absent in the JSON on disk.
            // Retain only the public properties needed to verify the film.
            let disk = cyberhand_config::Config::read(home)?;
            let model = &disk.models[&selection];
            let summary = serde_json::json!({
                "selection": reread.selected,
                "input": model.input,
                "output": model.output,
                "tools": model.tools,
                "api": model.api,
            });
            for field in ["input", "output", "tools", "api"] {
                ensure!(summary[field] == item[field], "{id}/{field}: {summary}");
            }
            saved.insert(format!("{language}/{id}"), summary);
            let snapshot: serde_json::Value = serde_json::from_slice(
                &std::fs::read(home.join("models.json"))?
            )?;
            ensure!(snapshot["providers"][id]["session_header"] == item["session_header"]);
            ensure!(!std::fs::read_to_string(home.join("models.json"))?.contains("not-a-credential"));
        }
    }
    Ok(())
}
