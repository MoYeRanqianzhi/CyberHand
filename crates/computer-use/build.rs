//! Native bridges are part of the static Rust library. A cross build runs this
//! script on the host, so only Cargo's *target* may select Apple frameworks.
fn main() {
    println!("cargo::rerun-if-changed=src/macos");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let mut bridge = cc::Build::new();
    bridge
        .flag("-fobjc-arc")
        .flag("-fblocks")
        .file("src/macos/backdrop.m")
        .file("src/macos/desktop.m")
        .file("src/macos/access.m")
        .file("src/macos/overlay.m")
        .compile("cyberhand_desktop");
    for framework in [
        "AppKit",
        "ApplicationServices",
        "CoreGraphics",
        "CoreMedia",
        "CoreVideo",
        "Foundation",
        "QuartzCore",
        "ScreenCaptureKit",
    ] {
        println!("cargo::rustc-link-lib=framework={framework}");
    }
    println!("cargo::rustc-link-lib=objc");
}
