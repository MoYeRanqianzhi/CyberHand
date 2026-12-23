//! Account commands must work without a display, a resident instance or a
//! second executable. The selected profile and a one-off override stay separate.
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{fs, process::Command};

#[test]
fn account_commands_are_local_and_redact_connection_settings() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    fs::write(
        home.join("models.json"),
        json!({"providers":{"test":{"models":[
            {"id":"work","type":"skydive","skydive_backend_url":"https://private.invalid/api",
            "skydive_oauth":{"issuer":"https://issuer.invalid","client_id":"private-registration"},
            "input":["text","live_video","live_audio"],"output":["text","live_audio"]},
            {"id":"home","type":"skydive","skydive_url":"https://private.invalid/session",
            "api_key_env":"LOCAL_SKYDIVE_FIXTURE","input":["text","live_video"]}
        ]}}})
        .to_string(),
    )?;
    let app = r#"{"skydive":"test/work"}"#;
    fs::write(home.join("app.json"), app)?;
    fs::write(home.join("auth.json"), "must not be read")?;
    let run = |args: &[&str], success: bool| -> Result<Value> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cyberhand-harness"));
        command
            .env("CYBERHAND_HOME", home)
            .env("PATH", "")
            .env("LOCAL_SKYDIVE_FIXTURE", "synthetic-private")
            .env_remove("LOCAL_SKYDIVE_FIXTURE_MISSING")
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DBUS_SESSION_BUS_ADDRESS");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let output = command.arg("skydive").args(args).output()?;
        for bytes in [&output.stdout, &output.stderr] {
            let text = String::from_utf8_lossy(bytes);
            ensure!(
                !text.contains("private")
                    && !text.contains("issuer.invalid")
                    && !text.contains("LOCAL_SKYDIVE_FIXTURE")
            );
        }
        ensure!(
            output.status.success() == success,
            "unexpected status for {args:?}"
        );
        Ok(if success {
            serde_json::from_slice(&output.stdout)?
        } else {
            Value::Null
        })
    };
    let profiles = run(&["list"], true)?;
    ensure!(profiles["profiles"].as_array().unwrap().len() == 2);
    ensure!(profiles["profiles"][1]["selected"] == true);
    let work = run(&["status"], true)?;
    ensure!(
        work["state"] == "signed_out" && work["authentication"] == "oauth" && work["call"] == true
    );
    let personal = run(&["status", "--model", "test/home"], true)?;
    ensure!(personal["state"] == "environment" && personal["call"] == false);
    ensure!(run(&["--model", "test/home", "status"], true)? == personal);
    run(&["login", "--manual", "--device"], false)?;
    run(&["probe", "--all", "--model", "test/work"], false)?;
    run(&["--model", "test/home", "login"], false)?;
    run(&["--model", "test/home", "logout"], false)?;
    run(&["probe"], false)?;
    ensure!(run(&["probe", "--all"], true)?["profiles"][0]["error"] == "Skydive sign-in required");
    ensure!(run(&["logout"], true)? == work);
    // A failed key lookup must not expose the configured variable or
    // inherit a provider's credentials when checking multiple profiles.
    let mut catalog: Value = serde_json::from_slice(&fs::read(home.join("models.json"))?)?;
    catalog["providers"]["test"]["models"][1] = json!({
        "id":"home","type":"skydive","skydive_backend_url":"https://private.invalid/backend",
        "api_key_env":"LOCAL_SKYDIVE_FIXTURE_MISSING","input":["text","live_video"]
    });
    fs::write(home.join("models.json"), catalog.to_string())?;
    ensure!(run(&["status", "--model", "test/home"], true)?["state"] == "missing_key");
    ensure!(
        run(&["probe", "--all"], true)?["profiles"][0]["error"] == "Skydive API key unavailable"
    );
    ensure!(fs::read_to_string(home.join("app.json"))? == app);
    ensure!(!home.join("sessions").exists() && !home.join("agent").exists());
    Ok(())
}
