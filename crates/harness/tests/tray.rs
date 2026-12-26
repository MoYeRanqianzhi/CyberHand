//! Exercise the real panel connection, including a replacement watcher.
//! Run only on Xvfb. Each test creates its own disposable D-Bus session.
#![cfg(target_os = "linux")]

use anyhow::{Context, Result, ensure};
use dbus::{
    MessageType,
    arg::{PropMap, Variant},
    blocking::{Connection, stdintf::org_freedesktop_dbus::RequestNameReply},
};
use serde_json::Value;
use std::{
    env, fs,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const LIMIT: Duration = Duration::from_secs(10);

// A fresh bus connection models an entirely new panel process. Accept
// requests only from the same item across two complete owner changes.
fn watcher() -> Result<Connection> {
    let conn = Connection::new_session()?;
    ensure!(conn.request_name(WATCHER, false, false, true)? == RequestNameReply::PrimaryOwner);
    Ok(conn)
}

fn registration(conn: &Connection) -> Result<String> {
    let bus = conn.channel();
    let until = Instant::now() + LIMIT;
    loop {
        let msg = bus
            .blocking_pop_message(until.saturating_duration_since(Instant::now()))?
            .context("no tray registration")?;
        if msg.msg_type() == MessageType::MethodCall {
            ensure!(msg.interface().as_deref() == Some(WATCHER));
            ensure!(msg.member().as_deref() == Some("RegisterStatusNotifierItem"));
            ensure!(msg.read1::<&str>()? == "/StatusNotifierItem");
            bus.send(msg.method_return())
                .map_err(|_| anyhow::anyhow!("cannot acknowledge item"))?;
            return Ok(msg.sender().context("missing item sender")?.to_string());
        }
        ensure!(Instant::now() < until, "watcher timeout");
    }
}

#[test]
#[ignore = "requires Xvfb and dbus-run-session"]
fn resident_rejoins_a_restarted_status_notifier_watcher() -> Result<()> {
    let display = env::var("DISPLAY")?;
    let number: u32 = display
        .strip_prefix(':')
        .context("expected local display")?
        .parse()?;
    let pid: u32 = fs::read_to_string(format!("/tmp/.X{number}-lock"))?
        .trim()
        .parse()?;
    ensure!(fs::read_link(format!("/proc/{pid}/exe"))?.ends_with("Xvfb"));
    // Xvfb isolates the windows but may inherit a real user's panel bus.
    // Even a full workspace test must create a separate bus before taking
    // the watcher name. Its lifetime ends with this one test process.
    const CHILD: &str = "CYBERHAND_TEST_PRIVATE_TRAY_BUS";
    if env::var_os(CHILD).is_none() {
        let status = Command::new("dbus-run-session")
            .arg("--")
            .arg(env::current_exe()?)
            .args([
                "--ignored",
                "--exact",
                "resident_rejoins_a_restarted_status_notifier_watcher",
                "--nocapture",
            ])
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .env(CHILD, "1")
            .status()?;
        ensure!(status.success(), "private tray test failed with {status}");
        return Ok(());
    }
    ensure!(env::var("DBUS_SESSION_BUS_ADDRESS")?.starts_with("unix:"));
    let home = tempfile::tempdir()?;
    let binary = env::var_os("CYBERHAND_TEST_HARNESS")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_cyberhand-harness").into());
    ensure!(Path::new(&binary).is_absolute());
    let conn = watcher()?;
    let app = |arg: &str| {
        let mut cmd = Command::new(&binary);
        cmd.arg(arg)
            .env("PATH", "")
            .env("CYBERHAND_HOME", home.path())
            .env("HOME", home.path());
        cmd
    };
    let mut child = app("--background").spawn()?;
    let check = || -> Result<()> {
        let sender = registration(&conn)?;
        // A panel activation belongs to this desktop. A second launch
        // also has a configuration identity and must not reveal another
        // home's parked editor, even on the same session bus.
        let mismatch = app("--background")
            .env("CYBERHAND_HOME", home.path().join("other"))
            .output()?;
        ensure!(!mismatch.status.success());
        ensure!(String::from_utf8_lossy(&mismatch.stderr).contains("CYBERHAND_HOME"));
        let hidden: Value = serde_json::from_slice(&app("status").output()?.stdout)?;
        ensure!(hidden["pid"] == child.id() && hidden["visible"] == false);
        ensure!(app("--background").output()?.status.success());
        let recalled: Value = serde_json::from_slice(&app("status").output()?.stdout)?;
        ensure!(recalled["pid"] == child.id() && recalled["visible"] == true);
        ensure!(app("hide").output()?.status.success());
        let mut current = conn;
        for _ in 0..2 {
            drop(current);
            current = watcher()?;
            ensure!(registration(&current)? == sender);
            let proxy = current.with_proxy(sender.as_str(), "/StatusNotifierItem", LIMIT);
            let (props,): (PropMap,) =
                proxy.method_call("org.freedesktop.DBus.Properties", "GetAll", (ITEM,))?;
            ensure!(props["Id"].0.as_str() == Some("cyberhand"));
            ensure!(props["Status"].0.as_str() == Some("Active"));
            let menu = current.with_proxy(sender.as_str(), "/MenuBar", LIMIT);
            type Node = (i32, PropMap, Vec<Variant<Box<dyn dbus::arg::RefArg>>>);
            let (_, node): (u32, Node) = menu.method_call(
                "com.canonical.dbusmenu",
                "GetLayout",
                (0i32, -1i32, Vec::<String>::new()),
            )?;
            ensure!(!node.2.is_empty());
            proxy.method_call::<(), _, _, _>(ITEM, "Activate", (0i32, 0i32))?;
            let until = Instant::now() + LIMIT;
            loop {
                let status: Value = serde_json::from_slice(&app("status").output()?.stdout)?;
                ensure!(status["pid"] == child.id(), "different desktop process");
                if status["visible"] == true {
                    break;
                }
                ensure!(Instant::now() < until, "activation did not open the editor");
                std::thread::sleep(Duration::from_millis(20));
            }
            let hidden: Value = serde_json::from_slice(&app("hide").output()?.stdout)?;
            ensure!(hidden["visible"] == false);
        }
        Ok(())
    }();
    // The helper must not leave a resident in the test session on failure.
    ensure!(app("quit").output()?.status.success());
    ensure!(child.wait()?.success());
    check
}
