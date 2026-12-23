use anyhow::Result;
use cyberhand_config::{
    Api, AsrApi, Config, Cursor, Input, LanguageApi, Modality::*, Route, TtsApi, Vision,
};
use std::fs;
use tempfile::tempdir;

#[test]
fn skydive_audio_grants_are_separate_from_files_and_language_apis() -> Result<()> {
    let dir = tempdir()?;
    fs::write(
        dir.path().join("models.json"),
        r#"{"providers":{"lab":{"models":[
        {"id":"rtc","supports_skydive":true,"skydive_url":"https://example.invalid/rtc",
         "input":["text","live_video","live_audio"],"output":["text","live_audio"]}
    ]}}}"#,
    )?;
    let mut config = Config::read(dir.path())?;
    let model = config.models.get_mut("lab/rtc").unwrap();
    assert_eq!(model.route(Input::Coordinate, None)?, Route::Skydive);
    assert_eq!(
        model.skydive_call_endpoint(),
        Some("https://example.invalid/rtc")
    );
    for modality in [Video, Audio, LiveVideo, LiveAudio] {
        assert!(!model.supports_input(modality));
    }
    for (from, to) in [(LiveVideo, Video), (LiveAudio, Audio)] {
        let mut files = model.clone();
        files.input.retain(|m| *m != from);
        files.input.push(to);
        assert!(files.skydive_call_endpoint().is_none());
        if from == LiveVideo {
            assert!(files.route(Input::Coordinate, None).is_err());
        } else {
            assert_eq!(files.route(Input::Coordinate, None)?, Route::Skydive);
        }
    }
    model.output = vec![Text, Audio];
    assert!(model.skydive_call_endpoint().is_none());
    model.output.push(LiveAudio);
    model.supports_skydive = false;
    assert!(model.skydive_call_endpoint().is_none());
    model.supports_skydive = true;
    model.api = Api::Language(LanguageApi::QwenRealtime);
    assert!(model.skydive_call_endpoint().is_none());
    Ok(())
}

#[test]
fn skydive_discovery_is_separate_from_provider_credentials_and_fixed_routes() -> Result<()> {
    let dir = tempdir()?;
    let home = dir.path();
    fs::write(
        home.join("auth.json"),
        r#"{"lab":{"api_key":"provider-only"}}"#,
    )?;
    let file = home.join("models.json");
    let profile = serde_json::json!({
        "id":"work", "type":"skydive", "skydive_backend_url":"https://lab.invalid/api",
        "input":["text","live_video","live_audio"], "output":["text","live_audio"]
    });
    let save = |model| {
        fs::write(
            &file,
            serde_json::json!({"providers":{"lab":{
                "api_key_env":"UNRELATED_API_KEY", "models":[model]
            }}})
            .to_string(),
        )
    };
    save(profile.clone())?;
    let cfg = Config::read(home)?;
    let model = &cfg.models["lab/work"];
    assert_eq!(
        model.skydive_call_endpoint(),
        Some("https://lab.invalid/api")
    );
    assert!(model.key(home)?.is_none());
    assert!(model.api_key_env.is_none());
    assert!(!serde_json::to_string(model)?.contains("lab.invalid"));
    for (field, value) in [
        ("skydive_url", "https://lab.invalid/signal"),
        ("type", "omni"),
    ] {
        let mut other = profile.clone();
        other[field] = value.into();
        save(other)?;
        assert!(Config::read(home).is_err());
    }
    // Inline profiles pass through a separate catalog merge path.
    save(profile.clone())?;
    fs::write(
        home.join("config.json"),
        serde_json::json!({"models":{"lab":profile}}).to_string(),
    )?;
    assert!(Config::read(home)?.models["lab"].key(home)?.is_none());
    Ok(())
}

#[test]
fn skydive_native_login_cannot_borrow_a_provider_key_or_leak_registration() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path();
    let auth = serde_json::json!({
        "issuer":"https://identity.invalid", "client_id":"lab-native", "scope":"screen offline_access"
    });
    let model = serde_json::json!({
        "id":"sky", "type":"skydive", "skydive_url":"https://lab.invalid/session",
        "input":["text","live_video"], "skydive_oauth":auth
    });
    let save = |entry| {
        fs::write(home.join("models.json"),
        serde_json::json!({"providers":{"lab":{"api_key_env":"LAB_PROVIDER","models":[entry]}}}).to_string())
    };
    save(model.clone())?;
    let cfg = Config::read(home)?;
    let sky = &cfg.models["lab/sky"];
    assert!(sky.api_key_env.is_none());
    assert_eq!(sky.skydive_oauth.as_ref().unwrap().redirect_port, 0);
    let public = serde_json::to_string(sky)?;
    assert!(!public.contains("lab-native") && !public.contains("issuer"));
    for (field, value) in [
        ("client_id", ""),
        ("client_secret", "bad"),
        ("issuer", "two words"),
        ("scope", "a  b"),
        ("scope", "a\nb"),
        ("scope", "a\\b"),
    ] {
        let mut entry = model.clone();
        entry["skydive_oauth"][field] = value.into();
        save(entry)?;
        assert!(Config::read(home).is_err());
    }
    for (field, value) in [("type", "omni"), ("api_key_env", "UNRELATED")] {
        let mut entry = model.clone();
        entry[field] = value.into();
        save(entry)?;
        assert!(Config::read(home).is_err());
    }
    Ok(())
}

#[test]
fn agent_settings_are_independent_and_shell_defaults_on() -> Result<()> {
    let dir = tempdir()?;
    let home = dir.path();
    let config = home.join("config.json");
    assert!(Config::read(home)?.agent.shell);
    fs::write(
        &config,
        r#"{"exec":{"model":"lab/fast"},"agent":{"skills":["skills"]}}"#,
    )?;
    let settings = Config::read(home)?;
    assert!(settings.agent.shell && settings.agent.model.is_empty());
    assert_eq!(settings.agent.skills, [home.join("skills")]);
    fs::write(
        &config,
        r#"{"agent":{"model":"lab/main","shell":false,
        "search":{"base_url":"https://example.org/v1/tools","api_key_env":"KEY"},
        "mcp":{"docs":{"command":"docs"}}}}"#,
    )?;
    fs::write(
        home.join("models.json"),
        r#"{"providers":{"lab":{"models":[
        {"id":"main","web_search":true},{"id":"fast"}]}}}"#,
    )?;
    let settings = Config::read(home)?;
    assert!(!settings.agent.shell && settings.exec.model.is_empty());
    assert!(settings.models[&settings.agent.model].web_search);
    assert!(!settings.models["lab/fast"].web_search);
    assert!(settings.agent.mcp["docs"].args.is_empty());
    assert_eq!(settings.agent.search.unwrap().api_key_env, "KEY");
    for invalid in [
        r#"{"mcp":{"x":{"command":" "}}}"#,
        r#"{"fetch":{"base_url":"x"}}"#,
        r#"{"shell":"true"}"#,
        r#"{"skills": [""]}"#,
    ] {
        fs::write(&config, format!(r#"{{"agent":{invalid}}}"#))?;
        assert!(Config::read(home).is_err());
    }
    Ok(())
}

#[test]
fn direct_and_model_tasks_read_the_same_stop_policy() -> Result<()> {
    use cyberhand_config::{DesktopSettings, Stop};
    let dir = tempdir()?;
    let read = || DesktopSettings::read(dir.path());
    let config = dir.path().join("config.jsonc");
    let defaults = read()?.stop;
    assert_eq!(defaults.keys, ["esc", "esc"]);
    assert_eq!(defaults.interval_ms, 400);
    assert_eq!(Config::read(dir.path())?.stop, defaults);
    fs::write(
        &config,
        r#"{"stop":{"keys":["f8","F9","f8"],"interval_ms":270,}}"#,
    )?;
    let custom = Config::read(dir.path())?.stop;
    assert_eq!(custom, read()?.stop);
    assert_eq!(custom.keys, ["f8", "F9", "f8"]);
    assert_eq!(custom.interval_ms, 270);
    fs::write(&config, r#"{"stop":{"keys":["F8"]}}"#)?;
    assert_eq!(read()?.stop.interval_ms, Stop::default().interval_ms);
    for invalid in [
        r#""keys":[]"#,
        r#""keys":[" "]"#,
        r#""keys":["ctrl+esc"]"#,
        r#""interval_ms":0"#,
        r#""interval_ms":-1"#,
        r#""interval":1"#,
    ] {
        fs::write(&config, format!(r#"{{"stop":{{{invalid}}}}}"#))?;
        assert!(read().is_err() && Config::read(dir.path()).is_err());
    }
    Ok(())
}

#[test]
fn independent_modalities_and_effort_precedence() -> Result<()> {
    let dir = tempdir()?;
    let home = dir.path();
    fs::write(
        home.join("config.jsonc"),
        r#"{
        // Settings do not contain the model catalog.
        "exec":{"model":"lab/vision","effort":"medium","vision":"single"},
        "cursor":{"required":true},
    }"#,
    )?;
    fs::write(home.join("app.json"), b"unrelated desktop settings")?;
    fs::write(
        home.join("models.json"),
        r#"{"providers":{"lab":{
        "api":"openai-completions", "base_url":"https://private.invalid/v1",
        "models":[
            {"id":"vision","input":["text","image"],"efforts":["medium","fast","thorough"],"default_effort":"fast"},
            {"id":"tts","type":"tts","api":"openai-tts","output":["audio"]},
            {"id":"film","type":"video","input":["text","image","audio"],"output":["video","audio"]},
            {"id":"paint","type":"image","output":["image"]},
            {"id":"chooser","type":"decision","input":["text","image"],"output":["text"]},
            {"id":"omni","type":"omni","input":["text","live_video","audio","image"],"output":["text","audio","video","image"],
             "api":"anthropic-messages","base_url":"https://other.invalid","supports_skydive":true}
        ]}}}"#,
    )?;
    let cfg = Config::read(home)?;
    assert_eq!(cfg.exec.vision, Vision::Single);
    assert!(Cursor::read(home)?.visible(true).is_err());
    assert_eq!(cfg.select(None, None)?.1, Some("medium"));
    assert_eq!(cfg.select(None, Some("thorough"))?.1, Some("thorough"));
    assert!(cfg.select(None, Some("low")).is_err());
    let model = &cfg.models["lab/vision"];
    assert_eq!(model.route(Input::Coordinate, None)?, Route::Jpeg);
    assert_eq!(model.language_api()?, LanguageApi::OpenaiCompletions);
    assert_eq!(cfg.models["lab/film"].output, [Video, Audio]);
    for name in ["lab/tts", "lab/paint", "lab/film", "lab/chooser"] {
        assert!(cfg.models[name].route(Input::Coordinate, None).is_err());
        assert!(cfg.models[name].route(Input::Accessibility, None).is_err());
    }
    let omni = &cfg.models["lab/omni"];
    assert_eq!(omni.output, [Text, Audio, Video, Image]);
    assert_eq!(omni.language_api()?, LanguageApi::AnthropicMessages);
    assert_eq!(omni.base_url, "https://other.invalid");
    assert_eq!(omni.route(Input::Coordinate, None)?, Route::Skydive);
    assert_eq!(
        omni.route(Input::Coordinate, Some(Vision::Single))?,
        Route::Single
    );
    assert!(!serde_json::to_string(&cfg.models)?.contains("private.invalid"));
    Ok(())
}

#[test]
fn model_recommendations_respect_overrides_capabilities_and_profile_switches() -> Result<()> {
    let home = tempdir()?;
    fs::write(
        home.path().join("config.json"),
        r#"{"exec":{"model":"lab/gpt-6-sol","effort":"high"}}"#,
    )?;
    fs::write(
        home.path().join("models.jsonc"),
        r#"{"providers":{"lab":{"api":"openai-responses","models":[
          {"id":"gpt-6.3-astra","efforts":["high","low"]},
          {"id":"gpt-6-sol","efforts":["high","medium"]},
          {"id":"gpt-6.2-astra","efforts":["low","high"],"default_effort":"high"},
          {"id":"gpt-6-astra","efforts":["low","high"],"default_effort":null},
          {"id":"gpt-6.1-sol","efforts":["high"]},
          {"id":"gpt-6.1-terra","efforts":["low"],"supports_skydive":true},
          {"id":"gpt-6.3-astra-custom","efforts":["low"]},
          {"id":"gpt-5.5","api":"anthropic-messages","efforts":["medium"]}
        ]}}}"#,
    )?;
    let cfg = Config::read(home.path())?;
    let astra = Some("lab/gpt-6.3-astra");
    assert_eq!(cfg.select(None, None)?.1, Some("high"));
    assert_eq!(cfg.select(Some("lab/gpt-6-sol"), None)?.1, Some("high"));
    assert_eq!(
        cfg.models["lab/gpt-6-sol"].default_effort.as_deref(),
        Some("medium")
    );
    assert_eq!(cfg.select(astra, None)?.1, Some("low"));
    assert_eq!(cfg.select(astra, Some("high"))?.1, Some("high"));
    assert_eq!(cfg.select(Some("lab/gpt-6.2-astra"), None)?.1, Some("high"));
    for id in [
        "gpt-6-astra",
        "gpt-6.1-sol",
        "gpt-6.1-terra",
        "gpt-6.3-astra-custom",
        "gpt-5.5",
    ] {
        assert_eq!(
            cfg.select(Some(&format!("lab/{id}")), None)?.1,
            None,
            "{id}"
        );
    }
    Ok(())
}

#[test]
fn overlay_catalog_and_resolve_credentials_only_for_dispatch() -> Result<()> {
    let dir = tempdir()?;
    let home = dir.path();
    fs::write(
        home.join("models.json"),
        r#"{"providers":{"opencode-go":{
        "api":"openai-responses","api_key_env":"CYBERHAND_TEST_MISSING_52A28","models":[
        {"id":"deepseek-v4.1-flash","default_effort":"max"},
        {"id":"text"}]}}}"#,
    )?;
    fs::write(
        home.join("auth.json"),
        r#"{"opencode-go":{"api_key":"local-canary"}}"#,
    )?;
    let cfg = Config::read(home)?;
    let (m, level) = cfg.select(Some("opencode-go/deepseek-v4.1-flash"), None)?;
    assert_eq!(m.language_api()?, LanguageApi::OpenaiResponses);
    assert_eq!(level, Some("max"));
    assert_eq!(m.input, [Text, Image]);
    assert_eq!(m.key(home)?.as_deref(), Some("local-canary"));
    let text = &cfg.models["opencode-go/text"];
    assert!(
        text.route(Input::Coordinate, Some(Vision::OnDemand))
            .is_err()
    );
    assert_eq!(
        text.route(Input::Accessibility, None)?,
        Route::Accessibility
    );
    assert!(
        text.route(Input::Accessibility, Some(Vision::Continuous))
            .is_err()
    );
    fs::write(
        home.join("auth.json"),
        r#"{"opencode-go":"private-canary"}"#,
    )?;
    assert!(Config::read(home).is_ok());
    assert!(!format!("{:#}", m.key(home).unwrap_err()).contains("canary"));
    Ok(())
}

#[test]
fn protocols_are_per_deployment_and_never_inferred_from_provider_names() -> Result<()> {
    let dir = tempdir()?;
    let file = dir.path().join("models.json");
    fs::write(
        &file,
        r#"{"providers":{"lab":{"api":"openai-responses","models":[
        {"id":"assistant","type":"omni","input":["text","audio"],"output":["text","audio"]},
        {"id":"s1","type":"tts","api":"deepseek-tts","output":["audio"]},
        {"id":"s2","type":"asr","api":"elevenlabs-asr","input":["audio"]}
    ]},"listener":{"api":"openai-asr","models":[{"id":"file","type":"asr","input":["audio"]}]}}}"#,
    )?;
    let config = Config::read(dir.path())?;
    let models = config.models;
    assert_eq!(
        models["lab/assistant"].language_api()?,
        LanguageApi::OpenaiResponses
    );
    assert_eq!(models["lab/s1"].api, Api::Tts(TtsApi::Deepseek));
    assert_eq!(models["lab/s2"].api, Api::Asr(AsrApi::Elevenlabs));
    assert_eq!(models["listener/file"].api, Api::Asr(AsrApi::Openai));
    assert!(models["lab/s1"].language_api().is_err());
    for (api, expected) in [
        ("chat", "openai-completions"),
        ("openai", "openai-responses"),
        ("anthropic", "anthropic-messages"),
    ] {
        let err = serde_json::from_value::<Api>(serde_json::json!(api)).unwrap_err();
        assert!(err.to_string().contains(expected));
    }
    for name in [
        "openai-completions",
        "openai-responses",
        "anthropic-messages",
        "openai-tts",
        "openai-asr",
        "deepseek-tts",
        "deepseek-asr",
        "elevenlabs-tts",
        "elevenlabs-asr",
    ] {
        let parsed: Api = serde_json::from_value(serde_json::json!(name))?;
        assert_eq!(serde_json::to_value(parsed)?, name);
    }
    Ok(())
}

#[test]
fn malformed_models_fail_closed_but_do_not_disable_direct_control() -> Result<()> {
    let dir = tempdir()?;
    for models in [
        r#"[{"id":"a","default_effort":"low"}]"#,
        r#"[{"id":"a","input":["text","text"]}]"#,
        r#"[{"id":"a","output":[]}]"#,
        r#"[{"id":"a","api":"unsupported"}]"#,
        r#"[{"id":"a","api":"chat"}]"#,
        r#"[{"id":"a","api":"openai"}]"#,
        r#"[{"id":"a","api":"anthropic"}]"#,
        r#"[{"id":"a","api":"deepseek-tts"}]"#,
        r#"[{"id":"a","type":"asr","api":"elevenlabs-tts"}]"#,
        r#"[{"id":"a","type":"tts","api":"openai-responses"}]"#,
        r#"[{"id":"a","image_url":"https://test.invalid/chat"}]"#,
        r#"[{"id":"a"},{"id":"a"}]"#,
    ] {
        fs::write(
            dir.path().join("models.json"),
            format!(r#"{{"providers":{{"x":{{"models":{models}}}}}}}"#),
        )?;
        assert!(Config::read(dir.path()).is_err());
        assert!(Cursor::read(dir.path())?.visible(false)?);
    }
    Ok(())
}

#[test]
fn changed_destinations_do_not_inherit_secrets() -> Result<()> {
    let dir = tempdir()?;
    let home = dir.path();
    fs::write(
        home.join("auth.json"),
        r#"{
        "deepseek":{"api_key":"speech-only"},
        "opencode-go":{"api_key":"original-only"},
        "lab":{"api_key":"provider-only"}
    }"#,
    )?;
    fs::write(
        home.join("models.json"),
        r#"{"providers":{
        "deepseek":{"base_url":"http://127.0.0.1:9001/v1"},
        "opencode-go":{"base_url":"http://127.0.0.1:9000/v1"},
        "lab":{"base_url":"https://lab.invalid/v1","api_key_env":"CYBERHAND_TEST_MISSING_52A28",
            "models":[{"id":"default"},{"id":"other","base_url":"https://other.invalid/v1"},
                      {"id":"video","skydive_url":"https://video.invalid/signal"},
                      {"id":"relay","base_url":"https://other.invalid/v1","api_key_env":"CYBERHAND_TEST_MISSING_52A29"}]}
    }}"#,
    )?;
    let cfg = Config::read(home)?;
    for name in [
        "deepseek/asr",
        "deepseek/tts",
        "opencode-go/deepseek-v4.1-flash",
        "lab/other",
        "lab/video",
    ] {
        assert!(cfg.models[name].api_key_env.is_none());
        assert!(cfg.models[name].key(home)?.is_none());
    }
    assert_eq!(
        cfg.models["lab/default"].key(home)?.as_deref(),
        Some("provider-only")
    );
    assert!(cfg.models["lab/relay"].key(home).is_err());
    Ok(())
}
