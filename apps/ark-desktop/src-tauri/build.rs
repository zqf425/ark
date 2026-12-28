#[path = "../../../scripts/product_version.rs"]
mod product_version;

fn main() {
    product_version::emit("../../../package.json");
    #[cfg(target_os = "macos")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        build_dictation();
    }
    tauri_build::build();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // The library test harness needs the same manifest as the desktop binary.
        let out = std::env::var("OUT_DIR").expect("Cargo build output directory");
        println!("cargo:rustc-link-search=native={out}");
    }
}

#[cfg(target_os = "macos")]
fn build_dictation() {
    let bridge = "src/dictation/macos.m";
    println!("cargo:rerun-if-changed={bridge}");
    println!("cargo:rerun-if-changed=Info.plist");
    println!("cargo:rerun-if-changed=Entitlements.plist");
    cc::Build::new()
        .file(bridge)
        .flag("-fobjc-arc")
        .flag("-fobjc-arc-exceptions")
        .flag("-fobjc-exceptions")
        .flag("-fblocks")
        .compile("ark_dictation");
    for framework in ["Foundation", "AVFoundation", "Speech"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
    println!("cargo:rustc-link-lib=objc");
}
