// Tauri-Build-Skript: liest tauri.conf.json und bindet das Frontend + die
// Command-Metadaten zur Compile-Zeit ein.
#[path = "../native/build-admin.rs"]
mod admin;
fn main() {
    admin::build();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=../native/macos-file-icons.m");
        cc::Build::new()
            .file("../native/macos-file-icons.m")
            .flag("-fobjc-arc")
            .compile("file_icons");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=framework=ImageIO");
        println!("cargo:rustc-link-lib=framework=CoreGraphics");
        println!("cargo:rustc-link-lib=framework=UniformTypeIdentifiers");
    }
    tauri_build::build()
}
