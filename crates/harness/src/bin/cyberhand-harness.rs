//! Run the desktop application without opening a console on Windows.
#![cfg_attr(windows, windows_subsystem = "windows")]

use cyberhand_harness::run as main;
