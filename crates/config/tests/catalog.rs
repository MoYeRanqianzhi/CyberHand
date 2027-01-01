use anyhow::Result;
use cyberhand_config::{
    Api, AsrApi, Config, Cursor, FileAccess, Input, LanguageApi, Modality::*, Route, ShellProgram,
    TtsApi, Vision,
};
use std::fs;
use tempfile::tempdir;

#[test]
fn speed_requires_a_declared_http_tier_and_does_not_follow_model_overrides() -> Result<()> {
    let dir = tempdir()?;
    fs::write(
        dir.path().join("config.json"),
        r#"{"agent":{"model":"p/a","speed":"standard"},"exec":{"model":"p/b","speed":"fast"}}"#,
    )?;
    let catalog = |model| serde_json::json!({"providers":{"p":{"models":[model,{"id":"b","speeds":["fast"]}]}}});
    let model = serde_json::json!({"id":"a","speeds":["standard","fast","ultrafast","on_demand"],"default_speed":"standard"});
    let cfg = Config::with_catalog(dir.path(), catalog(model.clone()))?;
    let a = &cfg.models["p/a"];
    assert_eq!(cfg.agent.speed.as_deref(), Some("standard"));
    assert_eq!(cfg.exec_speed(None, None), Some("fast"));
    assert_eq!(
        cfg.exec_speed(Some("p/b"), Some("standard")),
        Some("standard")
    );
    assert_eq!(cfg.exec_speed(Some("p/a"), None), None);
    assert_eq!(a.resolve_speed(None)?, Some("standard"));
    assert_eq!(a.resolve_speed(Some("ultrafast"))?, Some("ultrafast"));
    assert!(a.resolve_speed(Some("flex")).is_err());
    assert_eq!(cfg.models["p/b"].resolve_speed(None)?, None);
    for (key, value) in [
        ("speeds", serde_json::json!(["standard", "standard"])),
        ("speeds", serde_json::json!(["standard", "fast speed"])),
        ("speeds", serde_json::json!(["standard", "default"])),
        ("default_speed", serde_json::json!("flex")),
        ("api", serde_json::json!("qwen-realtime")),
    ] {
        let mut bad = model.clone();
        bad[key] = value;
        assert!(Config::with_catalog(dir.path(), catalog(bad)).is_err());
    }
    Ok(())
}

#[test]
fn persistent_capability_is_explicit_and_independent_of_effort() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path();
    fs::write(
        path.join("config.json"),
        r#"{"agent":{"persistent":true,"effort":"max","model":"lab/first"}}"#,
    )?;
    let model =
        serde_json::json!({"id":"first","supports_persistent":true,"efforts":["low","max"]});
    let catalog = |m| serde_json::json!({"providers":{"lab":{"api":"openai-responses","models":[m,{"id":"gpt-6.3-astra"}]}}});
    let config = Config::with_catalog(path, catalog(model.clone()))?;
    assert!(config.agent.persistent && config.models["lab/first"].supports_persistent);
    assert_eq!(config.agent.effort.as_deref(), Some("max"));
    assert!(!config.models["lab/gpt-6.3-astra"].supports_persistent);
    for (key, value) in [
        ("api", serde_json::json!("openai-completions")),
        ("tools", serde_json::json!(false)),
        ("efforts", serde_json::json!(["persistent"])),
    ] {
        let mut bad = model.clone();
        bad[key] = value;
        assert!(Config::with_catalog(path, catalog(bad)).is_err());
    }
    Ok(())
}

#[test]
fn configuration_keys_are_unique_in_each_object_before_maps_are_built() -> Result<()> {
    let dir = tempdir()?;
    let models = dir.path().join("models.jsonc");
    for duplicate in [
        r#"{"providers":{"lab":{}, "l\u0061b":{}}}"#,
        r#"{"providers":{"lab":{"models":[{"id":"a", "id" /* note */ : "b"}]}}}"#,
        r#"{"providers":{"lab":{"models":[{"id":"a", "web_search":true, "web_search":false}]}}}"#,
    ] {
        fs::write(&models, format!("\u{feff}// header\n{duplicate}"))?;
        let err = Config::read(dir.path()).err().expect("duplicate key");
        let message = format!("{err:#}");
        assert!(
            message.contains("models") && message.contains("duplicate"),
            "{message}"
        );
        assert!(
            message.contains("line 2") && message.contains("column"),
            "{message}"
        );
    }
    fs::write(
        &models,
        r#"{"providers":{"lab":{"models":[{"id":"a"},{"id":"b"}]}}}"#,
    )?;
    assert_eq!(Config::read(dir.path())?.models.len(), 2);
    fs::write(
        dir.path().join("auth.json"),
        r#"{"private-key":"a", "private-key":"b"}"#,
    )?;
    let err = cyberhand_config::read_jsonc::<serde_json::Value>(dir.path(), "auth").unwrap_err();
    assert!(!format!("{err:#}").contains("private-key"));
    Ok(())
}

#[test]
fn an_empty_or_partial_catalog_never_invents_deployments() -> Result<()> {
    let dir = tempdir()?;
    let home = dir.path();
    let id = "opencode-go/deepseek-v4.1-flash";
    fs::write(
        home.join("auth.json"),
        r#"{"deepseek":{"api_key":"unused"}}"#,
    )?;
    fs::write(
        home.join("config.json"),
        serde_json::json!({"agent":{"model":id}}).to_string(),
    )?;
    let config = Config::read(home)?;
    assert!(config.models.is_empty());
    assert!(config.select(Some(id), None).is_err());

    // Choosing an ID that also appeared in a test fixture must not add
    // the test server, key variable, modalities or token limits.
    let explicit = Config::with_catalog(
        home,
        serde_json::json!({"providers":{
            "deepseek":{}, "opencode-go":{"models":[{"id":"deepseek-v4.1-flash"}]}
        }}),
    )?;
    assert_eq!(explicit.models.len(), 1);
    let (m, effort) = explicit.select(Some(id), None)?;
    assert!(m.base_url.is_empty() && m.api_key_env.is_none());
    assert_eq!(m.input, [Text]);
    assert!(effort.is_none() && m.context_window.is_none() && m.cost.is_none());
    Ok(())
}

#[test]
fn only_inline_capture_protocols_imply_visual_input() -> Result<()> {
    let dir = tempdir()?;
    fs::write(
        dir.path().join("config.json"),
        r#"{"models":{
            "plain":{"id":"m","base_url":"https://example.test"},
            "empty":{"id":"m","image_url":"","jpeg_stream_url":""},
            "image":{"model":"m","image_url":"https://example.test/chat"},
            "jpeg":{"id":"m","jpeg_stream_url":"wss://example.test/live"},
            "video":{"id":"m","supports_skydive":true,"skydive_url":"https://example.test/rtc"},
            "explicit":{"id":"m","input":["text","audio"],"base_url":"https://example.test"}
        }}"#,
    )?;
    let config = Config::read(dir.path())?;
    for (key, expected) in [
        ("plain", vec![Text]),
        ("empty", vec![Text]),
        ("image", vec![Text, Image]),
        ("jpeg", vec![Text, Image]),
        ("video", vec![Text, Image, Video]),
        ("explicit", vec![Text, Audio]),
    ] {
        assert_eq!(config.models[key].input, expected, "{key}");
    }
    Ok(())
}

#[test]
fn preview_is_the_normal_resolver_without_publishing_a_draft() -> Result<()> {
    let dir = tempdir()?;
    let home = dir.path();
    fs::write(home.join("config.json"), r#"{"agent":{"model":"lab/new"}}"#)?;
    let proposal = serde_json::json!({"providers":{
        "lab":{"api":"openai-responses","models":[{"id":"new","input":["text","image"]}]}
    }});
    let preview = Config::with_catalog(home, proposal.clone())?;
    assert_eq!(
        preview.models[&preview.agent.model].language_api()?,
        LanguageApi::OpenaiResponses
    );
    assert!(preview.models["lab/new"].input.contains(&Image));
    assert!(!Config::read(home)?.models.contains_key("lab/new"));
    assert!(
        Config::with_catalog(
            home,
            serde_json::json!({"providers":{
                "lab":{"models":[{"id":"same"},{"id":"same"}]}
            }})
        )
        .is_err()
    );
    fs::write(home.join("models.json"), proposal.to_string())?;
    assert_eq!(
        serde_json::to_value(preview.models)?,
        serde_json::to_value(Config::read(home)?.models)?
    );
    Ok(())
}

#[test]
fn agent_settings_are_independent_and_shell_defaults_on() -> Result<()> {
    let dir = tempdir()?;
    let home = dir.path();
    let config = home.join("config.json");
    assert!(Config::read(home)?.agent.shell);
    fs::write(&config, r#"{"exec":{"model":"lab/fast"}}"#)?;
    let settings = Config::read(home)?;
    assert!(settings.agent.shell && settings.agent.model.is_empty());
    assert_eq!(settings.agent.max_subagents, 4);
    assert_eq!(settings.agent.file_access, FileAccess::Full);
    assert_eq!(settings.agent.shell_program, ShellProgram::Auto);
    assert!(settings.agent.skills.is_empty() && !settings.agent.disable_default_skills_dir);
    fs::write(
        &config,
        r#"{"agent":{"model":"lab/main","shell":false,"max_subagents":0,
        "file_access":"workspace","shell_program":"git-bash",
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
    assert_eq!(settings.agent.max_subagents, 0);
    assert_eq!(settings.agent.file_access, FileAccess::Workspace);
    assert_eq!(settings.agent.shell_program, ShellProgram::GitBash);
    assert!(settings.models[&settings.agent.model].web_search);
    assert!(!settings.models["lab/fast"].web_search);
    assert!(settings.agent.mcp["docs"].args.is_empty());
    assert_eq!(settings.agent.search.unwrap().api_key_env, "KEY");
    for invalid in [
        r#"{"mcp":{"x":{"command":" "}}}"#,
        r#"{"fetch":{"base_url":"x"}}"#,
        r#"{"shell":"true"}"#,
        r#"{"max_subagents":-1}"#,
        r#"{"max_subagents":1.5}"#,
        r#"{"file_access":"any"}"#,
        r#"{"shell_program":"pwsh -NoProfile"}"#,
        r#"{"shell_program":"./bin/sh"}"#,
        r#"{"shell_program":""}"#,
        r#"{"skills": [""]}"#,
        r#"{"disable_default_skills_dir":"true"}"#,
    ] {
        fs::write(&config, format!(r#"{{"agent":{invalid}}}"#))?;
        assert!(Config::read(home).is_err());
    }
    // Resolving a model catalog must work before an interpreter is installed.
    let path = home.join("custom shell");
    fs::write(
        &config,
        serde_json::json!({"agent":{"shell_program":path}}).to_string(),
    )?;
    assert_eq!(
        Config::read(home)?.agent.shell_program,
        ShellProgram::Path(path)
    );
    Ok(())
}

#[test]
fn skill_paths_require_an_absolute_base_and_expand_the_user_home() -> Result<()> {
    let dir = tempdir()?;
    let config = dir.path().join("config.jsonc");
    let profile = std::env::home_dir().unwrap();
    let shared = dir.path().join("shared skills");
    fs::write(
        &config,
        serde_json::json!({"agent":{
            "disable_default_skills_dir":true,
            "skills":[shared, "~/.agents/skills", "~"]
        }})
        .to_string(),
    )?;
    // Preview and normal loading must interpret ~ identically, even
    // when the configuration store and the user profile are different.
    for settings in [
        Config::read(dir.path())?,
        Config::with_catalog(dir.path(), serde_json::json!({}))?,
    ] {
        assert!(settings.agent.disable_default_skills_dir);
        assert_eq!(
            settings.agent.skills,
            [
                shared.clone(),
                profile.join(".agents/skills"),
                profile.clone()
            ]
        );
    }
    #[cfg(windows)]
    {
        fs::write(&config, r#"{"agent":{"skills":["~\\shared\\skills"]}}"#)?;
        assert_eq!(
            Config::read(dir.path())?.agent.skills,
            [profile.join("shared/skills")]
        );
    }
    for (path, reason) in [
        ("skills", "absolute"),
        ("./skills", "absolute"),
        ("../skills", "absolute"),
        ("~other/skills", "absolute"),
        ("C:skills", "absolute"),
        ("~/bad\npath", "line break"),
        #[cfg(windows)]
        ("~/D:/skills", "drive prefix"),
        #[cfg(windows)]
        (r"\skills", "absolute"),
    ] {
        fs::write(
            &config,
            serde_json::json!({"agent":{"skills":[shared, path]}}).to_string(),
        )?;
        let err = Config::read(dir.path()).err().expect("invalid skill path");
        let message = format!("{err:#}");
        assert!(
            message.contains("agent.skills[1]") && message.contains(reason),
            "{message}"
        );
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
            {"id":"vision","input":["text","image"],"efforts":["none","medium","fast","thorough"],"default_effort":"fast"},
            {"id":"tts","type":"tts","api":"openai-tts","output":["audio"]},
            {"id":"film","type":"video","input":["text","image","audio"],"output":["video","audio"]},
            {"id":"paint","type":"image","output":["image"]},
            {"id":"chooser","type":"decision","input":["text","image"],"output":["text"]},
            {"id":"omni","type":"omni","input":["text","video","audio","image"],"output":["text","audio","video","image"],
             "api":"anthropic-messages","base_url":"https://other.invalid","supports_skydive":true}
        ]}}}"#,
    )?;
    let cfg = Config::read(home)?;
    assert_eq!(cfg.exec.vision, Vision::Single);
    assert!(Cursor::read(home)?.visible(true).is_err());
    assert_eq!(cfg.select(None, None)?.1, Some("medium"));
    assert_eq!(cfg.select(None, Some("none"))?.1, Some("none"));
    assert_eq!(cfg.select(None, Some("thorough"))?.1, Some("thorough"));
    assert!(cfg.select(None, Some("low")).is_err());
    let err = cfg
        .select(Some("lab/omni"), Some("none"))
        .err()
        .expect("undeclared level");
    assert!(err.to_string().contains("no levels declared"));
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
fn inherit_channel_fields_and_resolve_credentials_only_for_dispatch() -> Result<()> {
    let dir = tempdir()?;
    let home = dir.path();
    fs::write(
        home.join("models.json"),
        r#"{"providers":{"lab":{
        "api":"openai-responses","api_key_env":"CYBERHAND_TEST_MISSING_52A28","models":[
        {"id":"vision","input":["text","image"],"efforts":["low","max"],"default_effort":"max"},
        {"id":"text"}]}}}"#,
    )?;
    fs::write(
        home.join("auth.json"),
        r#"{"lab":{"api_key":"local-canary"}}"#,
    )?;
    let cfg = Config::read(home)?;
    let (m, level) = cfg.select(Some("lab/vision"), None)?;
    assert_eq!(m.language_api()?, LanguageApi::OpenaiResponses);
    assert_eq!(level, Some("max"));
    assert_eq!(m.input, [Text, Image]);
    assert_eq!(m.key(home)?.as_deref(), Some("local-canary"));
    let text = &cfg.models["lab/text"];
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
    fs::write(home.join("auth.json"), r#"{"lab":"private-canary"}"#)?;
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
fn retired_worker_cannot_pick_up_a_replacement_providers_key() -> Result<()> {
    let dir = tempdir()?;
    let home = dir.path();
    let catalog = |port, name: &str| {
        fs::write(
            home.join("models.json"),
            serde_json::json!({"providers":{"local":{
                "base_url":format!("http://127.0.0.1:{port}/v1"),
                "models":[{"id":"task","name":name}]
            }}})
            .to_string(),
        )
    };
    catalog(8111, "Original")?;
    let original = Config::read(home)?;
    let old = &original.models["local/task"];
    fs::write(
        home.join("auth.json"),
        r#"{"local":{"api_key":"example-old"}}"#,
    )?;
    catalog(8111, "Changed display name")?;
    assert_eq!(old.key(home)?.as_deref(), Some("example-old"));
    catalog(8222, "Replacement")?;
    fs::write(
        home.join("auth.json"),
        r#"{"local":{"api_key":"example-new"}}"#,
    )?;
    let error = old.key(home).unwrap_err().to_string();
    assert!(error.contains("destination changed") && !error.contains("example-new"));
    assert_eq!(
        Config::read(home)?.models["local/task"]
            .key(home)?
            .as_deref(),
        Some("example-new")
    );
    Ok(())
}

#[test]
fn changed_destinations_do_not_inherit_secrets() -> Result<()> {
    let dir = tempdir()?;
    let home = dir.path();
    fs::write(
        home.join("auth.json"),
        r#"{
        "lab":{"api_key":"provider-only"}
    }"#,
    )?;
    fs::write(
        home.join("models.json"),
        r#"{"providers":{
        "lab":{"base_url":"https://lab.invalid/v1","api_key_env":"CYBERHAND_TEST_MISSING_52A28",
            "models":[{"id":"default"},{"id":"other","base_url":"https://other.invalid/v1"},
                      {"id":"video","skydive_url":"https://video.invalid/signal"},
                      {"id":"relay","base_url":"https://other.invalid/v1","api_key_env":"CYBERHAND_TEST_MISSING_52A29"}]}
    }}"#,
    )?;
    let cfg = Config::read(home)?;
    for name in ["lab/other", "lab/video"] {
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
