#![cfg_attr(windows, windows_subsystem = "windows")]

//! The short command runs the same event loop in process. It can be installed
//! alone and uses the same tray and second-launch channel as the long name.
fn main() -> anyhow::Result<()> {
    cyberhand_harness::run()
}
