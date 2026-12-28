//! Validate production edges against the policy shared with change navigation.
//! Cargo resolves inherited, renamed and platform-specific declarations. The
//! test must inspect all platforms, even when it runs on a single CI host.

use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Dependency {
    // Cargo reports the original package name even when the import is renamed.
    name: String,
    kind: Option<String>,
}

fn allowed_dependencies() -> BTreeMap<&'static str, Vec<&'static str>> {
    serde_json::from_str(include_str!("../../../scripts/dependency-policy.json"))
        .expect("invalid dependency policy")
}

fn production_edges(root: &Path) -> BTreeMap<String, BTreeSet<String>> {
    let output = Command::new(env!("CARGO"))
        .current_dir(root)
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .output()
        .expect("run cargo metadata");
    assert!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: Metadata = serde_json::from_slice(&output.stdout).expect("Cargo metadata v1");
    let members: BTreeSet<_> = metadata.packages.iter().map(|p| p.name.as_str()).collect();
    assert!(!members.is_empty(), "Cargo returned no workspace packages");
    metadata
        .packages
        .iter()
        .map(|package| {
            let edges = package
                .dependencies
                .iter()
                .filter(|dep| dep.kind.is_none() && members.contains(dep.name.as_str()))
                .map(|dep| dep.name.clone())
                .collect();
            (package.name.clone(), edges)
        })
        .collect()
}

#[test]
fn every_crate_matches_the_design_dependency_table() {
    let actual = production_edges(Path::new(env!("CARGO_MANIFEST_DIR")));
    let allowed = allowed_dependencies();
    assert_eq!(
        actual.keys().map(String::as_str).collect::<Vec<_>>(),
        allowed.keys().copied().collect::<Vec<_>>(),
        "workspace and dependency-policy.json disagree"
    );
    let mut violations = Vec::new();
    for (name, dependencies) in actual {
        let permitted = &allowed[name.as_str()];
        for dependency in dependencies {
            if !permitted.contains(&dependency.as_str()) && !permitted.contains(&"*") {
                violations.push(format!(
                    "{name} -> {dependency} is not permitted (allowed: {permitted:?})"
                ));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "dependency directions drifted from the design table:\n{}",
        violations.join("\n")
    );
}

#[test]
fn platform_declarations_use_the_real_package_and_only_production_edges() {
    let root =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ark-edge-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    for name in ["ark-one", "ark-two", "ark-three", "ark-four", "arkd"] {
        let dir = root.join(name);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "").unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        )
        .unwrap();
    }
    std::fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"ark-*\", \"arkd\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    let member = root.join("ark-one");
    let manifest = member.join("Cargo.toml");
    let package = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(
        manifest,
        package
            + r#"
[target.'cfg(unix)'.dependencies]
alias = { package = "ark-two", path = "../ark-two" }
[dependencies]
runtime = { package = "arkd", path = "../arkd" }
[dev-dependencies]
ark-three = { path = "../ark-three" }
[build-dependencies]
ark-four = { path = "../ark-four" }
"#,
    )
    .unwrap();
    let edges = production_edges(&root);
    std::fs::remove_dir_all(&root).unwrap();
    assert_eq!(edges.len(), 5);
    assert_eq!(
        edges["ark-one"],
        BTreeSet::from(["ark-two".to_string(), "arkd".to_string()])
    );
}

#[test]
fn server_cannot_link_the_store_outside_tests() {
    assert!(!allowed_dependencies()["ark-server"].contains(&"ark-store"));
}
