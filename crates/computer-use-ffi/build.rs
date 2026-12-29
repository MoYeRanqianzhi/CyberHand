//! A Mach-O client records the library's install name at link time.
//! Never copy a Cargo build path into the client. Its own run paths
//! decide where to look, including beside a standalone example.
fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!(
            "cargo::rustc-link-arg-cdylib=-Wl,-install_name,@rpath/libcyberhand_computer_use.dylib"
        );
    }
}
