//! Exercise the installed entry point with no model configuration or
//! external interpreter. A data-only run must not need a desktop session.
use anyhow::Result;
use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Stdio},
};

fn command(home: &std::path::Path) -> Command {
    let mut cmd = Command::new(
        std::env::var_os("CYBERHAND_TEST_BINARY")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_cyberhand").into()),
    );
    cmd.arg("run")
        .env("CYBERHAND_HOME", home)
        .env_remove("CYBERHAND_SESSION")
        .env("PATH", "");
    cmd
}

#[test]
fn scripts_share_one_json_protocol_and_do_not_interpolate_inputs() -> Result<()> {
    let root = tempfile::tempdir()?;
    let input = json!({"label":"'; throw Error('quoted'); // 测试"});
    let code =
        "console.log('private'); return [args.label, Object.keys(tools).sort(), typeof workflow]";
    let path = root.path().join("nested spaces.js");
    std::fs::write(&path, code)?;
    for source in [
        vec![code],
        vec!["--file", path.to_str().unwrap()],
        vec!["--file", "-"],
    ] {
        let stdin = source.last() == Some(&"-");
        let mut process = command(root.path())
            .args(source)
            .arg("--args")
            .arg(input.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        if stdin {
            process.stdin.take().unwrap().write_all(code.as_bytes())?;
        }
        let output = process.wait_with_output()?;
        let value: Value = serde_json::from_slice(&output.stdout)?;
        assert!(output.status.success(), "{value}");
        assert_eq!(
            value,
            json!({"status":"ok","result":[input["label"],["annotate","browser","computer_use"],"undefined"],"calls":0,"executed":0})
        );
    }
    assert!(!root.path().join("sessions").exists());
    Ok(())
}

#[test]
fn run_links_browser_imports_without_an_external_runtime() -> Result<()> {
    let root = tempfile::tempdir()?;
    let entry = root.path().join("entry.ts");
    std::fs::write(root.path().join("helper.ts"), "export const value:number=3")?;
    std::fs::write(
        &entry,
        r#"
        import { chromium as engine } from 'playwright';
        import { expect } from '@playwright/test';
        import { value } from './helper.js';
        import path from 'node:path';
        import { fileURLToPath } from 'url';
        const {Buffer} = require('node:buffer');
        expect(fileURLToPath(import.meta.url)).toBe(__filename);
        expect(path.join(__dirname, 'x', '..', 'entry.ts')).toBe(__filename);
        expect(Buffer.from('abc').toString('hex')).toBe('616263');
        const other = require('playwright-core');
        const api = await import('playwright');
        expect(value).toBe(3);
        const released = [];
        const resource = n => ({[Symbol.asyncDispose]: async () => { released.push(n) }});
        async function work() {
            await using first=resource(1), second=resource(2);
            return value;
        }
        expect(await work()).toBe(3);
        expect(released).toEqual([2, 1]);
        return [engine.name(),other.firefox.name(),api.default.webkit.name(),typeof require]
    "#,
    )?;
    let args = ["--file", entry.to_str().unwrap()];
    let blocked = command(root.path()).args(args).output()?;
    assert!(!blocked.status.success());
    let result = command(root.path())
        .args(args)
        .arg("--module-root")
        .arg(root.path())
        .output()?;
    let data: Value = serde_json::from_slice(&result.stdout)?;
    assert_eq!(
        data["result"],
        json!(["chromium", "firefox", "webkit", "undefined"]),
        "{data}"
    );
    // Standalone codegen scripts rely on a trailing async invocation.
    // A clean exit before that promise settles hides the original error.
    let failure = command(root.path())
        .arg("const {chromium}=require('playwright'); (async()=>{await Promise.resolve(); throw Error(chromium.name()+' failed')})();")
        .output()?;
    assert!(!failure.status.success());
    assert!(String::from_utf8_lossy(&failure.stdout).contains("chromium failed"));
    Ok(())
}

#[test]
fn unsupported_capabilities_and_oversize_input_fail_before_any_action() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("large.js");
    std::fs::write(&path, " ".repeat((128 << 10) + 1))?;
    for source in [
        vec!["--file", path.to_str().unwrap()],
        vec!["return await tools.shell({})"],
        vec!["return require('node:fs')"],
        vec!["return await import('node:fs')"],
        vec!["return await tools.subagent({task:'unavailable'})"],
    ] {
        let output = command(root.path()).args(source).output()?;
        let value: Value = serde_json::from_slice(&output.stdout)?;
        assert!(!output.status.success(), "{value}");
        assert_eq!(value["status"], "error");
        assert!(value["error"].is_string());
    }
    assert!(!root.path().join("sessions").exists());
    Ok(())
}

#[test]
#[ignore = "requires a desktop session for the passive stop listener"]
fn desktop_queries_stay_in_process_and_a_bad_batch_stops_the_script() -> Result<()> {
    let root = tempfile::tempdir()?;
    let output = command(root.path())
        .arg(
            r#"
        const d = await tools.computer_use({observe:"list-displays"})
        const p = await tools.computer_use({observe:"pointer"})
        return [d.data.displays.length, p.data.at]
    "#,
        )
        .output()?;
    let value: Value = serde_json::from_slice(&output.stdout)?;
    assert!(output.status.success(), "{value}");
    assert_eq!(value["calls"], 2);
    assert!(value["result"][0].as_u64().unwrap() > 0);
    assert_eq!(value["result"][1].as_array().unwrap().len(), 2);
    assert!(value.get("session").is_none());
    let output = command(root.path())
        .arg(
            r#"
        await tools.computer_use({actions:[{type:"wait",ms:1},{type:"private-invalid-value"}]})
        return await tools.computer_use({observe:"pointer"})
    "#,
        )
        .output()?;
    let value: Value = serde_json::from_slice(&output.stdout)?;
    assert!(!output.status.success(), "{value}");
    assert_eq!(value["calls"], 1);
    assert_eq!(value["executed"], 0);
    assert_eq!(value["failed_index"], 1);
    assert_eq!(value["error_code"], "invalid_action");
    assert!(!value.to_string().contains("private-invalid-value"));
    assert!(!root.path().join("sessions").exists());
    Ok(())
}
