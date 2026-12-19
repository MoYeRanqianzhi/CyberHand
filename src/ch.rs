//! Compile the full CLI under its short name. In particular, child processes
//! started through current_exe() must keep working with only ch installed.
#[path = "main.rs"]
mod cli;

fn main() {
    cli::main();
}
