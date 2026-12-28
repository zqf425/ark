//! Verify the CLI identity even when the workspace package version is unchanged.
use std::process::Command;

#[test]
fn version_command_reports_the_root_product_version() {
    let manifest: serde_json::Value =
        serde_json::from_str(include_str!("../../../package.json")).unwrap();
    let version = manifest["version"].as_str().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_arkd"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        format!("arkd {version}")
    );
}
