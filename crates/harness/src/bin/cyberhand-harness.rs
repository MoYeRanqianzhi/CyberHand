#![cfg_attr(windows, windows_subsystem = "windows")]

//! Keep the Windows subsystem on the executable so starting the desktop
//! application from a shortcut does not create a console window.
fn main() -> anyhow::Result<()> {
    cyberhand_harness::run()
}
