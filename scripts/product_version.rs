//! Shared only by the two application build scripts. Libraries keep stable package identities.

/// Read the root manifest at `path: &str` and emit the product version to Cargo, returning `()`.
pub(crate) fn emit(path: &str) {
    println!("cargo:rerun-if-changed={path}");
    let file = std::fs::read(path).expect("read root package.json");
    let manifest: serde_json::Value =
        serde_json::from_slice(&file).expect("parse root package.json");
    // Never let a manifest string inject another build-script directive.
    let version = manifest["version"]
        .as_str()
        .filter(|value| !value.is_empty() && value.bytes().all(|b| b.is_ascii_graphic()))
        .expect("invalid version in root package.json");
    println!("cargo:rustc-env=ARK_PRODUCT_VERSION={version}");
}
