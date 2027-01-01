use super::{
    Language,
    form::{Form, Tier},
    store::Catalog,
};
use crate::controls::Controls;
use anyhow::Result;
use cyberhand_config::{Config, LanguageApi, Modality};
use std::fs;

const EN: Language = Language(false);

#[test]
fn custom_channel_and_deployment_round_trip_through_real_configuration() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path();
    let mut live = Controls::default();
    live.load(home)?;
    let c = Catalog::open(home)?;
    let mut p = Form::provider(&c, None);
    p.set("id", "lab".into());
    p.set("base_url", "http://127.0.0.1:8000/v1".into());
    p.set("api", "openai-responses".into());
    p.secret.push_str("only-in-auth");
    c.save("", &p, false, &live, EN)?;
    let c = Catalog::open(home)?;
    assert!(c.names.contains("lab") && c.keys.contains("lab"));
    assert!(!fs::read_to_string(home.join("models.json"))?.contains("only-in-auth"));
    let mut m = Form::model(&c, "lab", None);
    m.set("id", "vendor/fancy".into());
    m.set("name", "中文名称".into());
    m.toggle("input", "image");
    assert!(m.can_offer_persistent());
    m.toggle("supports_persistent", "");
    m.toggle_effort("low");
    m.toggle_effort("high");
    m.set("default_effort", "high".into());
    m.toggle_tier(Tier::Speed, "standard");
    m.toggle_tier(Tier::Speed, "fast");
    m.set("default_speed", "fast".into());
    m.drafts.insert(Tier::Speed, "on_demand".into());
    m.add_custom_tier(Tier::Speed, EN)?;
    m.set("cost_input", "0.5".into());
    m.set("context_window", "40000".into());
    let (_, next) = c.save("lab", &m, false, &live, EN)?;
    let name = "lab/vendor/fancy";
    live.adopt_profiles(next.unwrap());
    assert!(live.profile_ids().contains(&name));
    let cfg = Config::read(home)?;
    let model = &cfg.models[name];
    assert_eq!(model.name, "中文名称");
    assert_eq!(model.language_api()?, LanguageApi::OpenaiResponses);
    assert!(model.supports_persistent);
    assert_eq!(model.speeds, ["standard", "fast", "on_demand"]);
    assert_eq!(model.default_speed.as_deref(), Some("fast"));
    let mut changed = Form::model(&Catalog::open(home)?, "lab", Some(model));
    assert!(changed.enabled("supports_persistent"));
    changed.toggle_tier(Tier::Speed, "fast");
    assert_eq!(changed.get("default_speed"), "");
    assert_eq!(changed.get("default_effort"), "high");
    changed.toggle_tier(Tier::Speed, "fast");
    assert_eq!(changed.speeds, model.speeds);
    changed.toggle("tools", "");
    assert!(!changed.can_offer_persistent());
    let saved = changed.fields(serde_json::json!({"supports_persistent":true}), EN)?;
    assert!(saved.get("supports_persistent").is_none());
    changed.toggle("tools", "");
    changed.set("api", "openai-completions".into());
    assert!(!changed.can_offer_persistent());
    assert_eq!(model.key(home)?.as_deref(), Some("only-in-auth"));
    assert_eq!(model.default_effort.as_deref(), Some("high"));
    assert_eq!(model.cost.as_ref().unwrap().input, Some(0.5));
    assert_eq!(model.context_window, Some(40000));
    assert!(model.input.contains(&Modality::Image));

    let c = Catalog::open(home)?;
    let mut edit = Form::provider(&c, Some("lab"));
    assert!(edit.secret.is_empty());
    edit.set("base_url", "https://other.example/v1".into());
    assert!(c.save("lab", &edit, false, &live, EN).is_err());
    edit.clear_key = true;
    live.adopt_profiles(c.save("lab", &edit, false, &live, EN)?.1.unwrap());
    assert_eq!(Config::read(home)?.models[name].key(home)?, None);
    let c = Catalog::open(home)?;
    let m = Form::model(&c, "lab", Some(model));
    fs::write(home.join("app.json"), r#"{"model":"lab/vendor/fancy"}"#)?;
    assert!(c.save("lab", &m, true, &live, EN).is_err());
    fs::write(home.join("app.json"), "{}")?;
    live.adopt_profiles(c.save("lab", &m, true, &live, EN)?.1.unwrap());
    let c = Catalog::open(home)?;
    assert!(c.models("lab").next().is_none());
    c.save("lab", &Form::provider(&c, Some("lab")), true, &live, EN)?;
    assert!(!Catalog::open(home)?.names.contains("lab"));
    Ok(())
}

#[test]
fn levels_keep_custom_ids_order_and_explicit_defaults_on_edit_and_copy() -> Result<()> {
    use super::form::{AUTO, SERVICE};

    let home = tempfile::tempdir()?;
    let path = home.path().join("models.jsonc");
    fs::write(
        &path,
        r#"{
      // Preserve this deployment's order and punctuation.
      "providers":{"lab":{"base_url":"https://example.com/v1","models":[
        {"id":"one","efforts":["X,1","low","max"],"default_effort":"max"},
        {"id":"two","efforts":["high"],"default_effort":null}
      ]}}}"#,
    )?;
    let mut live = Controls::default();
    live.load(home.path())?;
    let c = Catalog::open(home.path())?;
    let mut f = Form::model(&c, "lab", Some(&c.config.models["lab/one"]));
    f.toggle_effort("X,1");
    f.toggle_effort("X,1");
    assert!(!f.dirty());
    f.toggle_effort("max");
    assert_eq!(f.get("default_effort"), AUTO);
    for draft in ["  ", "invalid\nlevel"] {
        f.drafts.insert(Tier::Effort, draft.into());
        assert!(f.add_custom_tier(Tier::Effort, EN).is_err());
    }
    for draft in ["  X,1 ", "X，2", "X，2"] {
        f.drafts.insert(Tier::Effort, draft.into());
        f.add_custom_tier(Tier::Effort, EN)?;
        assert!(f.drafts.is_empty());
    }
    assert_eq!(f.efforts, ["X,1", "low", "X，2"]);
    live.adopt_profiles(c.save("lab", &f, false, &live, EN)?.1.unwrap());
    let c = Catalog::open(home.path())?;
    assert!(fs::read_to_string(path)?.contains("// Preserve"));
    assert!(c.definition("lab", "one").get("default_effort").is_none());
    let mut f = Form::model(&c, "lab", Some(&c.config.models["lab/one"]));
    f.duplicate();
    f.set("id", "copy".into());
    c.save("lab", &f, false, &live, EN)?;
    assert_eq!(
        Config::read(home.path())?.models["lab/copy"].efforts,
        ["X,1", "low", "X，2"]
    );
    let mut g = Form::model(&c, "lab", Some(&c.config.models["lab/two"]));
    g.toggle_effort("high");
    assert_eq!(g.get("default_effort"), SERVICE);
    Ok(())
}

#[test]
fn saving_commits_visible_tiers_and_never_requires_a_hidden_speed() -> Result<()> {
    use super::page::{Action, Effect, Geometry, Page};

    let home = tempfile::tempdir()?;
    fs::write(
        home.path().join("models.json"),
        r#"{"providers":{"lab":{"api":"openai-responses","models":[{"id":"one","speeds":["fast"],"default_speed":"fast"}]}}}"#,
    )?;
    let mut page = Page::new(Catalog::open(home.path())?, EN, "lab/one");
    let geo = Geometry::default();
    page.choose(Action::Edit("lab/one".into()), &geo);
    let f = page.form.as_mut().unwrap();
    f.drafts.insert(Tier::Effort, "Vendor,1".into());
    f.drafts.insert(Tier::Speed, "NOT VALID".into());
    assert!(matches!(page.choose(Action::Save, &geo), Effect::None));
    assert_eq!(page.field(), Some("custom_speed"));
    assert_eq!(page.edit.value(), "NOT VALID");
    assert!(page.form.as_ref().unwrap().has_effort("Vendor,1"));
    page.form.as_mut().unwrap().set("api", "openai-asr".into());
    assert!(matches!(
        page.choose(Action::Save, &geo),
        Effect::Save(false)
    ));
    let raw = page.catalog.definition("lab", "one").clone();
    let f = page.form.as_mut().unwrap();
    let saved = f.fields(raw.clone(), EN)?;
    assert!(saved.get("speeds").is_none());
    assert!(saved.get("default_speed").is_none());
    assert!(saved.get("custom_speed").is_none());

    // A cancelled confirmation or an unrelated validation error can keep
    // the editor open. Switching back must recover the unfinished value.
    f.set("api", "openai-responses".into());
    assert_eq!(page.text("custom_speed"), "NOT VALID");
    let f = page.form.as_mut().unwrap();
    f.drafts.insert(Tier::Speed, "turbo-1".into());
    f.drafts.insert(Tier::Effort, "custom".into());
    assert!(matches!(
        page.choose(Action::Save, &geo),
        Effect::Save(false)
    ));
    let f = page.form.as_ref().unwrap();
    assert!(f.drafts.is_empty());
    let saved = f.fields(raw, EN)?;
    assert_eq!(saved["efforts"], serde_json::json!(["Vendor,1", "custom"]));
    assert_eq!(saved["speeds"], serde_json::json!(["fast", "turbo-1"]));
    assert_eq!(saved["default_speed"], "fast");
    Ok(())
}

#[test]
fn editing_a_single_model_preserves_user_defaults_and_neighbors() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path();
    let mut live = Controls::default();
    let path = home.join("models.jsonc");
    let id = "lab/fast";
    fs::write(
        &path,
        "\u{feff}{// 注释\n\"providers\":{\"lab\":{\"base_url\":\"https://example.com/v1\",\"api\":\"openai-responses\",\"session_header\":\"x-test\",\"models\":[{\"id\":\"fast\"},{\"id\":\"other\"},],},},}",
    )?;
    live.load(home)?;
    let c = Catalog::open(home)?;
    let mut form = Form::model(&c, "lab", Some(&c.config.models[id]));
    form.set("name", "Fast".into());
    live.adopt_profiles(c.save("lab", &form, false, &live, EN)?.1.unwrap());
    let doc = fs::read_to_string(&path)?;
    assert!(doc.contains("// 注释") && doc.starts_with('\u{feff}'));
    assert!(!doc.contains("input") && !doc.contains("cost"));
    assert_eq!(doc.matches("openai-responses").count(), 1);
    let c = Catalog::open(home)?;
    assert_eq!(c.config.models[id].name, "Fast");
    assert_eq!(c.models("lab").count(), 2);
    let form = Form::model(&c, "lab", Some(&c.config.models[id]));
    c.save("lab", &form, true, &live, EN)?;
    let c = Catalog::open(home)?;
    assert!(!c.config.models.contains_key(id));
    assert_eq!(
        c.config.models["lab/other"].session_header.as_deref(),
        Some("x-test")
    );
    assert!(!home.join("models.json").exists());
    Ok(())
}

#[test]
fn fresh_installation_has_no_providers_or_models() -> Result<()> {
    use super::page::{Action, Geometry, Page};
    use crate::{Command, input::Task, palette::Panel};
    let home = tempfile::tempdir()?;
    fs::write(
        home.path().join("auth.json"),
        r#"{"unused":{"api_key":"test-only"}}"#,
    )?;
    let catalog = Catalog::open(home.path())?;
    assert!(catalog.names.is_empty() && catalog.config.models.is_empty());
    let mut page = Page::new(catalog, EN, "");
    assert!(page.provider.is_empty());
    let controls = Controls::default();
    for query in ["model", "providers"] {
        assert_eq!(
            Panel::query(&controls, Task::Idle, query).accept(),
            Some(Command::Providers)
        );
    }
    page.choose(Action::NewModel, &Geometry::default());
    assert!(!page.form.unwrap().model);
    assert!(!home.path().join("models.json").exists());
    Ok(())
}

#[test]
fn a_provider_never_claims_an_inline_profile_with_the_same_name() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path();
    let file = home.join("config.jsonc");
    let inline = r#"{/* keep */"models":{"lab":{"id":"m","base_url":"https://example.org/path?version=1"}}}"#;
    fs::write(&file, inline)?;
    let mut live = Controls::default();
    live.load(home)?;
    let c = Catalog::open(home)?;
    let mut form = Form::provider(&c, None);
    form.set("id", "lab".into());
    form.set("base_url", "https://another.example.org/v1".into());
    c.save("", &form, false, &live, EN)?;
    let c = Catalog::open(home)?;
    assert!(c.models("lab").next().is_none());
    assert_eq!(fs::read_to_string(file)?, inline);
    Ok(())
}

#[test]
fn saving_an_unrelated_provider_cannot_activate_an_external_route_change() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let settings = home.join("config.json");
    let models = home.join("models.json");
    let original = r#"{"providers":{"lab":{"base_url":"https://lab.example"}}}"#;
    fs::write(&models, original)?;
    fs::write(
        &settings,
        r#"{"agent":{"model":"main"},"models":{"main":{"id":"m","base_url":"https://first.example"}}}"#,
    )?;
    let mut live = Controls::default();
    live.load(home)?;
    let open = Catalog::open(home)?;
    fs::write(
        &settings,
        r#"{"agent":{"model":"main"},"models":{"main":{"id":"m","base_url":"https://second.example"}}}"#,
    )?;
    let recent = Catalog::open(home)?;
    let mut form = Form::model(&open, "lab", None);
    form.set("id", "new".into());
    // Both timing windows matter. A change after opening must not slip
    // into the draft. Opening a window alone never authorizes a reload.
    for catalog in [&open, &recent] {
        assert!(catalog.save("lab", &form, false, &live, EN).is_err());
        assert_eq!(fs::read_to_string(&models)?, original);
        assert!(live.loaded.for_turn(home, "main").is_err());
    }
    live.adopt_profiles(recent.check_profiles(&recent.config, &live, EN)?.unwrap());
    live.adopt_profiles(recent.save("lab", &form, false, &live, EN)?.1.unwrap());
    assert_eq!(
        live.loaded.for_turn(home, "main")?.models["main"].base_url,
        "https://second.example"
    );
    assert!(live.profile_ids().contains(&"lab/new"));
    Ok(())
}

#[test]
fn inline_aliases_are_searchable_selectable_and_read_only() -> Result<()> {
    use super::{
        draw::{Fonts, Painter},
        layout,
        page::{Action, Page},
    };
    let home = tempfile::tempdir()?;
    fs::write(
        home.path().join("config.jsonc"),
        r#"{"models":{"mine":{"id":"one","base_url":"https://example.test/v1"},
                      "other":{"id":"two","base_url":"https://example.test/v1"}}}"#,
    )?;
    fs::write(
        home.path().join("models.json"),
        r#"{"providers":{"mine":{}}}"#,
    )?;
    let mut page = Page::new(Catalog::open(home.path())?, EN, "mine");
    assert!(page.provider.is_empty());
    assert_eq!(page.catalog.names.len(), 1);
    let mut fonts = Fonts::new(crate::input::Line::new(800, 1.));
    let mut pix = tiny_skia::Pixmap::new(800, 520).unwrap();
    let mut p = Painter {
        pix: &mut pix,
        maximized: false,
        fonts: &mut fonts,
        scale: 1.,
        clip: [0., 520.],
    };
    for search in ["", "other", "two", "config.jsonc"] {
        page.filter = search.into();
        let geo = layout::paint(&mut p, &page, 800., 520., false);
        assert!(
            geo.hits
                .iter()
                .any(|h| h.action == Action::Use("other".into()))
        );
        assert!(geo.hits.iter().any(|h| h.action == Action::NewProvider));
        assert!(!geo.hits.iter().any(|h| matches!(
            h.action,
            Action::Edit(_) | Action::EditProvider | Action::NewModel
        )));
    }
    Ok(())
}

#[test]
fn changing_a_destination_needs_consent_for_a_models_own_key_variable() -> Result<()> {
    use super::page::{Action, Effect, Geometry, Page};
    let home = tempfile::tempdir()?;
    fs::write(
        home.path().join("models.json"),
        r#"{"providers":{"a":{"base_url":"https://old.example","models":[{"id":"m","api_key_env":"MODEL_KEY","input":["audio","text"]}]}}}"#,
    )?;
    let mut page = Page::new(Catalog::open(home.path())?, EN, "");
    let geo = Geometry::default();
    page.choose(Action::EditProvider, &geo);
    page.form
        .as_mut()
        .unwrap()
        .set("base_url", "https://new.example".into());
    assert!(matches!(page.choose(Action::Save, &geo), Effect::None));
    assert_eq!(page.confirm, Some(Action::Save));
    assert!(matches!(
        page.choose(Action::Confirm, &geo),
        Effect::Save(false)
    ));
    let mut form = Form::model(&page.catalog, "a", Some(&page.catalog.config.models["a/m"]));
    form.set("type", "omni".into());
    assert!(form.has_mode("input", "audio"));
    form.duplicate();
    assert_eq!(form.get("id"), "");
    assert_eq!(form.get("api_key_env"), "");
    assert!(form.has_mode("input", "audio"));
    Ok(())
}

#[test]
fn a_dangling_selection_can_be_repaired_without_inventing_a_provider() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path();
    let path = home.join("app.jsonc");
    fs::write(
        &path,
        r#"{/* keep */"model":"missing/old","smooth_pointer":false}"#,
    )?;
    let mut live = Controls::default();
    live.load(home)?;
    assert!(!live.valid());
    let catalog = Catalog::open(home)?;
    assert!(catalog.names.is_empty());
    let mut provider = Form::provider(&catalog, None);
    provider.set("id", "custom".into());
    provider.set("base_url", "https://example.org/v1".into());
    live.adopt_profiles(catalog.save("", &provider, false, &live, EN)?.1.unwrap());
    assert!(!live.valid() && live.profile_ids().is_empty());
    let catalog = Catalog::open(home)?;
    let mut form = Form::model(&catalog, "custom", None);
    form.set("id", "new".into());
    live.adopt_profiles(catalog.save("custom", &form, false, &live, EN)?.1.unwrap());
    assert!(!live.valid());
    assert_eq!(live.profile_ids(), ["custom/new"]);
    let catalog = Catalog::open(home)?;
    assert_eq!(catalog.config.models.len(), 1);
    assert!(catalog.recover_selection("missing/old").is_err());
    assert!(fs::read_to_string(&path)?.contains("missing/old"));
    catalog.recover_selection("custom/new")?;
    live.load(home)?;
    assert_eq!(live.selected, "custom/new");
    assert!(!live.app.smooth_pointer);
    assert!(fs::read_to_string(path)?.contains("/* keep */"));
    Ok(())
}

#[test]
fn editing_does_not_drop_a_temporary_selection_or_break_other_roles() -> Result<()> {
    use crate::settings::Setting;
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    fs::write(
        home.join("models.json"),
        r#"{"providers":{"p":{
        "base_url":"https://example.org/v1",
        "models":[{"id":"saved","efforts":["low","high"]},{"id":"temporary","efforts":["low","high"]},
        {"id":"worker"},{"id":"voice","api":"openai-tts","type":"tts","output":["audio"]},
        {"id":"hear","api":"openai-asr","type":"asr","input":["audio"]}]
    }}}"#,
    )?;
    fs::write(
        home.join("app.json"),
        r#"{"model":"p/saved","speech":{"model":"p/voice","voice":"test"},"transcription":{"model":"p/hear"}}"#,
    )?;
    fs::write(home.join("config.json"), r#"{"exec":{"model":"p/worker"}}"#)?;
    let mut live = Controls::default();
    live.load(home)?;
    live.select(&Setting::Effort("p/saved".into(), Some("low".into())), None)?;
    let id = "p/temporary";
    live.select(&Setting::Model(id.into()), None)?;
    live.select(&Setting::Effort(id.into(), Some("high".into())), None)?;
    let c = Catalog::open(home)?;
    for (id, reason) in [
        ("saved", "Harness"),
        ("temporary", "Harness"),
        ("worker", "exec.model"),
        ("voice", "speech"),
        ("hear", "transcription"),
    ] {
        let form = Form::model(&c, "p", Some(&c.config.models[&format!("p/{id}")]));
        let err = c.save("p", &form, true, &live, EN).err().unwrap();
        assert!(err.to_string().contains(reason), "{err}");
    }
    let mut f = Form::provider(&c, Some("p"));
    f.set("base_url", String::new());
    assert!(c.save("p", &f, false, &live, EN).is_err());
    let mut m = Form::model(&c, "p", None);
    m.set("id", "another".into());
    live.adopt_profiles(c.save("p", &m, false, &live, EN)?.1.unwrap());
    assert_eq!(live.selected, id);
    assert_eq!(live.level.as_deref(), Some("high"));
    assert!(live.profile_ids().contains(&"p/another"));
    live.select(&Setting::Model("p/saved".into()), None)?;
    assert_eq!(live.level.as_deref(), Some("low"));
    let fresh = Catalog::open(home)?;
    live.adopt_profiles(fresh.check_profiles(&fresh.config, &live, EN)?.unwrap());
    live.select(&Setting::Model(id.into()), None)?;
    assert_eq!(live.level.as_deref(), Some("high"));
    live.load(home)?;
    assert_eq!(live.selected, "p/saved");
    assert!(live.level.is_none());
    Ok(())
}

#[test]
fn failed_validation_or_an_external_edit_never_publishes_the_draft() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path();
    fs::write(
        home.join("models.json"),
        r#"{"providers":{"lab":{"base_url":"https://example.com/v1"}}}"#,
    )?;
    let c = Catalog::open(home)?;
    let live = Controls::default();
    let mut model = Form::model(&c, "lab", None);
    model.set("id", "new".into());
    model.set("type", "tts".into());
    assert_eq!(model.get("api"), "openai-tts");
    assert!(model.has_mode("output", "audio") && !model.enabled("tools"));
    model.set("default_effort", "unknown".into());
    assert!(c.save("lab", &model, false, &live, EN).is_err());
    model.set("default_effort", String::new());
    model.set("max_tokens", "-1".into());
    assert!(c.save("lab", &model, false, &live, EN).is_err());
    model.set("max_tokens", "128".into());
    fs::write(home.join("models.json"), "{\"providers\":{}}")?;
    assert!(c.save("lab", &model, false, &live, EN).is_err());
    assert_eq!(
        fs::read_to_string(home.join("models.json"))?,
        "{\"providers\":{}}"
    );
    Ok(())
}

#[test]
fn layout_keeps_fields_and_actions_reachable_in_both_languages() -> Result<()> {
    use super::{
        draw::{Fonts, Painter},
        layout,
        page::{Action, Geometry, Page},
    };
    let home = tempfile::tempdir()?;
    fs::write(
        home.path().join("models.json"),
        r#"{"providers":{"lab":{"models":[{"id":"one"}]}}}"#,
    )?;
    let mut fonts = Fonts::new(crate::input::Line::new(800, 1.));
    for (lang, w, h, maximized, traffic_lights) in [
        (EN, 780, 500, false, false),
        (EN, 780, 500, false, true),
        (Language(true), 1030, 705, true, false),
        (Language(true), 1030, 705, true, true),
    ] {
        let mut pix = tiny_skia::Pixmap::new(w, h).unwrap();
        let mut page = Page::new(Catalog::open(home.path())?, lang, "lab/one");
        let mut paint = |page: &Page| {
            let mut p = Painter {
                pix: &mut pix,
                maximized,
                fonts: &mut fonts,
                scale: 1.,
                clip: [0., h as f32],
            };
            layout::paint(&mut p, page, w as f32, h as f32, traffic_lights)
        };
        let reachable = |geo: &Geometry, action: Action| {
            let b = geo.hits.iter().find(|h| h.action == action).unwrap().rect;
            assert_eq!(geo.hit([b.x + b.w / 2., b.y + b.h / 2.]), Some(action));
        };
        let geo = paint(&page);
        for action in [Action::Minimize, Action::Maximize, Action::Close] {
            reachable(&geo, action);
        }
        let close = if traffic_lights {
            assert_eq!(geo.hit([61., 36.]), Some(Action::Minimize));
            assert_eq!(geo.hit([83., 36.]), Some(Action::Maximize));
            assert_ne!(geo.hit([w as f32 - 42., 41.]), Some(Action::Close));
            assert_eq!(geo.hit([39., 75.]), None);
            [39., 36.]
        } else {
            [w as f32 - 42., 41.]
        };
        assert_eq!(geo.hit(close), Some(Action::Close));
        assert!(geo.hit([w as f32 - 2., 2.]).is_none());
        reachable(&geo, Action::EditProvider);
        reachable(&geo, Action::NewModel);
        reachable(&geo, Action::NewProvider);
        page.choose(Action::NewModel, &geo);
        let geo = paint(&page);
        reachable(&geo, Action::Field("id"));
        reachable(&geo, Action::Save);
        page.choose(Action::Select("api"), &geo);
        let pick = paint(&page);
        reachable(&pick, Action::Pick(1));
        reachable(&pick, Action::Pick(10));
        // Clicking the caption first dismisses the menu. It must not
        // also submit a close event to the form under that menu.
        assert!(pick.hit(close).is_none());
        let save = geo
            .hits
            .iter()
            .find(|h| h.action == Action::Save)
            .unwrap()
            .rect;
        assert_eq!(pick.hit([save.x + 2., save.y + 2.]), None);
        page.choose(Action::Pick(1), &pick);
        // Use rendered hit rectangles, including at minimum window size.
        // Re-checking a row must not move or dismiss the multi-select.
        page.scroll[1] = geo.scroll[1].max;
        let geo = paint(&page);
        reachable(&geo, Action::Select("efforts"));
        page.choose(Action::Select("efforts"), &geo);
        let menu = page.menu.as_ref().unwrap();
        let off = lang.tr("关闭", "Off");
        let disabled = menu.items.iter().position(|(id, _)| id == "none").unwrap();
        assert_eq!(menu.items[disabled].1, off);
        let low = menu.items.iter().position(|(id, _)| id == "low").unwrap();
        let pick = paint(&page);
        reachable(&pick, Action::Pick(low));
        page.choose(Action::Pick(low), &pick);
        assert!(page.form.as_ref().unwrap().has_effort("low"));
        page.choose(Action::Pick(disabled), &pick);
        assert!(page.form.as_ref().unwrap().has_effort("none"));
        assert_eq!(page.menu.as_ref().unwrap().first, 0);
        let custom = page.menu.as_ref().unwrap().items.len() - 1;
        reachable(&pick, Action::Pick(custom));
        page.choose(Action::Pick(custom), &pick);
        assert_eq!(page.field(), Some("custom_effort"));
        page.edit.fill_text("Other");
        page.typed();

        // A user can leave an effort unfinished, open Custom speed,
        // and then click the checkmark in the *first* row. Both editors
        // must remain reachable and commit only their own draft.
        let edit = paint(&page);
        page.choose(Action::Select("speeds"), &edit);
        let last = page.menu.as_ref().unwrap().items.len() - 1;
        let speed_menu = paint(&page);
        reachable(&speed_menu, Action::Pick(last));
        page.choose(Action::Pick(last), &speed_menu);
        assert_eq!(page.field(), Some("custom_speed"));
        page.edit.fill_text("boost");
        page.typed();
        let edit = paint(&page);
        for tier in Tier::ALL {
            reachable(&edit, Action::Field(tier.field()));
            reachable(&edit, Action::AddTier(tier));
            reachable(&edit, Action::CancelTier(tier));
        }
        page.choose(Action::AddTier(Tier::Effort), &edit);
        assert!(page.form.as_ref().unwrap().has_effort("Other"));
        assert_eq!(page.text("custom_speed"), "boost");
        page.choose(Action::CancelTier(Tier::Speed), &edit);
        assert!(page.form.as_ref().unwrap().speeds.is_empty());
        assert_eq!(page.focus, Some(Action::Select("speeds")));
        // Save from the top of a short viewport. The error must bring
        // the invalid custom speed back on screen, ready to correct.
        page.choose(Action::Select("speeds"), &geo);
        page.choose(Action::Pick(last), &speed_menu);
        page.edit.fill_text("invalid tier");
        page.typed();
        page.scroll[1] = 0.;
        page.choose(Action::Save, &paint(&page));
        assert_eq!(page.field(), Some("custom_speed"));
        assert_eq!(page.edit.value(), "invalid tier");
        reachable(&paint(&page), Action::Field("custom_speed"));
        page.choose(Action::CancelTier(Tier::Speed), &edit);
        page.scroll[1] = geo.scroll[1].max;
        page.choose(Action::Select("default_effort"), &geo);
        let menu = page.menu.as_ref().unwrap();
        assert_eq!(menu.items[2].0, "low");
        assert_eq!(menu.items[3].0, "none");
        assert_eq!(menu.items[3].1, off);
        assert_eq!(menu.items[4].0, "Other");
        page.choose(Action::Pick(3), &pick);
        assert_eq!(page.form.as_ref().unwrap().get("default_effort"), "none");
        page.choose(Action::Select("default_effort"), &geo);
        page.choose(Action::Pick(4), &pick);
        assert_eq!(page.form.as_ref().unwrap().get("default_effort"), "Other");
        page.choose(Action::Select("efforts"), &geo);
        page.choose(Action::Pick(custom), &pick);
        assert_eq!(page.form.as_ref().unwrap().get("default_effort"), "");
        page.choose(Action::Cancel, &pick);
        reachable(&geo, Action::Select("speeds"));
        reachable(&geo, Action::Select("default_speed"));
        page.choose(Action::Select("speeds"), &geo);
        let fast = page
            .menu
            .as_ref()
            .unwrap()
            .items
            .iter()
            .position(|(v, _)| v == "fast")
            .unwrap();
        let speed_menu = paint(&page);
        reachable(&speed_menu, Action::Pick(fast));
        page.choose(Action::Pick(fast), &speed_menu);
        assert_eq!(page.form.as_ref().unwrap().speeds, ["fast"]);
        page.choose(Action::Cancel, &speed_menu);
        page.choose(Action::Select("default_speed"), &geo);
        assert_eq!(page.menu.as_ref().unwrap().items.len(), 2);
        page.choose(Action::Pick(1), &paint(&page));
        assert_eq!(page.form.as_ref().unwrap().get("default_speed"), "fast");
        page.choose(Action::Advanced, &geo);
        let geo = paint(&page);
        assert!(geo.scroll[1].max > 0.);
        page.scroll[1] = geo.scroll[1].max;
        let geo = paint(&page);
        reachable(&geo, Action::Field("cost_write"));
        reachable(&geo, Action::Save);
        page.choose(geo.hit(close).unwrap(), &geo);
        let geo = paint(&page);
        assert_eq!(page.confirm, Some(Action::Close));
        assert!(geo.hit(close).is_none());
        reachable(&geo, Action::Confirm);
        reachable(&geo, Action::Cancel);
    }
    Ok(())
}

#[test]
fn a_glass_menu_removes_underlying_controls_and_glyphs_only_inside_its_rim() {
    use super::draw::{Fonts, Painter, r};
    let mut fonts = Fonts::new(crate::input::Line::new(225, 1.25));
    let mut pix = tiny_skia::Pixmap::new(225, 140).unwrap();
    let mut p = Painter {
        pix: &mut pix,
        fonts: &mut fonts,
        scale: 1.25,
        maximized: false,
        clip: [0., 112.],
    };
    p.clear();
    p.wash(r(0., 0., 180., 112.), 0., 0xff0000, 210);
    p.fonts.line.mask.fill(233);
    p.popover(r(20., 20., 140., 72.), 22.);
    let at = |x: usize, y: usize| y * 225 + x;
    // A transparent fill alone would leave both old layers visible.
    // The new lens transmits the desktop, not the row behind the menu.
    let center = at(110, 65);
    assert_eq!(p.fonts.line.mask[center], 0);
    assert!((1..100).contains(&p.pix.pixels()[center].alpha()));
    for outside in [at(10, 10), at(25, 25)] {
        assert_eq!(p.fonts.line.mask[outside], 233);
        assert_eq!(p.pix.pixels()[outside].alpha(), 210);
    }
    p.clear();
    assert!(p.pix.data().iter().all(|&v| v == 0));
    assert!(p.fonts.line.mask.iter().all(|&v| v == 0));
}

#[test]
fn credential_typing_only_exposes_placeholders_to_layout() -> Result<()> {
    use super::page::{Action, Geometry, Page};
    let home = tempfile::tempdir()?;
    let mut p = Page::new(Catalog::open(home.path())?, EN, "");
    p.choose(Action::NewProvider, &Geometry::default());
    p.focus(Some(Action::Field("secret")), false);
    p.secret("sample", None);
    p.edit.place(3, false);
    p.secret("", Some(true));
    assert_eq!(p.text("secret"), "•••••");
    assert_eq!(p.edit.display_text().0, "•••••");
    assert_eq!(p.form.as_ref().unwrap().secret.as_str(), "smple");
    Ok(())
}
