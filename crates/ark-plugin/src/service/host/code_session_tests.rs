use super::*;
use ark_ports::PluginHostService;
use serde_json::{json, Value};
use std::fs;

const ID: &str = "test.app";
const HOME: &str = "test.app.home";
const ROLES: [&str; 6] = ["spec", "context", "design", "implement", "review", "fix"];

fn manifest() -> Value {
    let mut data: Value = serde_json::from_str(APPLICATION).unwrap();
    data.as_object_mut().unwrap().remove("agent");
    data["permissions"] = json!(["code.session"]);
    data["code"] = json!({
        "skill": "skills/demo/SKILL.md",
        "roles": ROLES.map(|role| (role, format!("skills/demo/agents/{role}.md")))
            .into_iter().collect::<BTreeMap<_, _>>(),
        "max_fixes": 3,
        "run_directory": ".demo/runs"
    });
    data
}

fn package(f: &Fixture) -> PathBuf {
    let source = f.write_source(&manifest().to_string(), "release");
    fs::write(source.join("app.html"), "<p>code</p>").unwrap();
    let skill = source.join("skills/demo");
    fs::create_dir_all(skill.join("agents")).unwrap();
    fs::write(skill.join("SKILL.md"), "Instructions").unwrap();
    for role in ROLES {
        fs::write(skill.join("agents").join(format!("{role}.md")), role).unwrap();
    }
    source
}

#[tokio::test]
async fn code_session_installs_without_exposing_agent_actions() {
    let f = Fixture::new();
    f.host.install(&package(&f)).await.unwrap();
    let page = f.host.app_page(HOME).unwrap();
    assert_eq!(page.permissions, ["code.session"]);
    assert!(page.actions.is_empty());
}

#[test]
fn code_session_requires_exclusive_permission_and_declared_resources() {
    let invalid = [
        ("permissions", json!([])),
        ("permissions", json!(["agent.run"])),
        ("permissions", json!(["code.session", "storage.private"])),
        ("permissions", json!(["code.session", "code.session"])),
        ("code", Value::Null),
        (
            "agent",
            json!({"actions":[{"id":"run","prompt":"prompt.md"}]}),
        ),
        ("kind", json!("tool")),
        ("capabilities", json!(["ui_page", "tool"])),
        ("http", json!({"allow":["example.org"]})),
        ("mcp", json!({"consume":["other.tool"]})),
        ("tools", json!([{"name":"greet"}])),
    ];
    for (field, value) in invalid {
        let mut data = manifest();
        data[field] = value;
        assert!(invalid_manifest(data), "{field}");
    }
}

fn invalid_manifest(value: Value) -> bool {
    match serde_json::from_value::<DirectoryManifest>(value) {
        Ok(manifest) => manifest.to_manifest().is_err(),
        Err(_) => true,
    }
}

#[test]
fn code_session_requires_one_app_page_and_all_roles() {
    let mut base = manifest();
    base["code"]["max_fixes"] = json!(0);
    assert!(!invalid_manifest(base.clone()));
    let page = base["ui"]["pages"][0].clone();
    for pages in [
        json!([]),
        json!([page, page]),
        json!([{"id":"else","route":"/code","title":"Office"}]),
    ] {
        let mut data = base.clone();
        data["ui"]["pages"] = pages;
        assert!(invalid_manifest(data));
    }
    let mut missing = base.clone();
    missing.as_object_mut().unwrap().remove("code");
    assert!(invalid_manifest(missing));
    for role in ROLES {
        let mut data = base.clone();
        data["code"]["roles"].as_object_mut().unwrap().remove(role);
        assert!(invalid_manifest(data));
    }
    for (pointer, value) in [
        ("/code", json!({"arbitrary":true})),
        ("/code/roles", json!({"other":"other.md"})),
        (
            "/code/roles/review",
            json!("skills/demo/agents/implement.md"),
        ),
        ("/code/roles/fix", json!("../fix.md")),
        ("/code/skill", json!("skills/../SKILL.md")),
        ("/code/max_fixes", json!(4)),
        ("/code/max_fixes", json!(-1)),
    ] {
        let mut data = base.clone();
        *data.pointer_mut(pointer).unwrap() = value;
        assert!(invalid_manifest(data), "{pointer}");
    }
    base["code"]["extra"] = json!(true);
    assert!(invalid_manifest(base));
    let mut extra = manifest();
    extra["code"]["roles"]["run"] = json!("skills/demo/agents/run.md");
    assert!(invalid_manifest(extra));
}

#[test]
fn code_session_rejects_unsafe_artifact_paths() {
    for path in [
        "demo/runs",
        "..",
        "./runs",
        "../runs",
        "/.demo/runs",
        ".demo\\runs",
        ".demo/runs/",
        "C:/.demo/runs",
        ".demo/runs/file",
        ".demo/../runs",
        ".demo/args",
        ".a:b/runs",
        ".ssh/runs",
        ".git/runs",
        ".Git/runs",
        ".github/runs",
        ".ark-data/runs",
        ".env/runs",
        ".env.local/runs",
        ".config/runs",
        ".codex/runs",
        ".idea/runs",
        ".vscode/runs",
    ] {
        let mut data = manifest();
        data["code"]["run_directory"] = json!(path);
        assert!(invalid_manifest(data), "{path}");
    }
}

#[tokio::test]
async fn code_session_bad_assets_never_publish_a_partial_page() {
    let f = Fixture::new();
    for (path, bytes) in [
        ("SKILL.md", b"  ".to_vec()),
        ("agents/spec.md", vec![b'a'; 8193]),
        ("agents/review.md", vec![0xff]),
        ("agents/fix.md", b"one\0two".to_vec()),
    ] {
        let source = package(&f);
        fs::write(source.join("skills/demo").join(path), bytes).unwrap();
        assert!(f.host.install(&source).await.is_err());
        assert!(!f.root.path().join(ID).exists());
        assert!(f.host.app_page(HOME).is_none());
    }
    let source = package(&f);
    fs::remove_file(source.join("skills/demo/agents/context.md")).unwrap();
    assert!(f.host.install(&source).await.is_err());
    assert!(f.host.app_page(HOME).is_none());
}

#[tokio::test]
async fn code_session_snapshot_binds_manifest_html_skill_and_every_role() {
    let f = Fixture::new();
    let source = package(&f);
    fs::write(source.join("skills/demo/SKILL.md"), "x".repeat(8192)).unwrap();
    f.host.install(&source).await.unwrap();
    let page = || f.host.app_page(HOME).unwrap();
    let first = page();
    let code = first.code.as_ref().unwrap();
    assert_eq!(code.version, "1.0.0");
    assert_eq!(code.skill.len(), 8192);
    assert_eq!(code.max_fixes, 3);
    assert_eq!(code.run_directory, ".demo/runs");
    assert_eq!(code.roles.len(), ROLES.len());
    assert_eq!(code.digest.len(), 64);
    assert!(code
        .digest
        .bytes()
        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
    for role in ROLES {
        assert_eq!(&*code.roles[role], role);
    }

    let root = f.root.path().join(ID);
    fs::write(root.join("unrelated.txt"), "user data").unwrap();
    f.host.reload(ID).await.unwrap();
    assert_eq!(page().code.unwrap().digest, code.digest);
    assert!(first.revoked.is_cancelled());
    let paths = ["app.html", "skills/demo/SKILL.md", MANIFEST_FILE]
        .map(String::from)
        .into_iter()
        .chain(ROLES.map(|name| format!("skills/demo/agents/{name}.md")));
    for path in paths {
        let current = page();
        let asset = root.join(&path);
        let mut value = fs::read_to_string(&asset).unwrap();
        if value.len() == 8192 {
            value.pop();
        }
        value.push(' ');
        fs::write(&asset, value).unwrap();
        let before = &current.code.as_ref().unwrap().digest;
        assert_eq!(&page().code.unwrap().digest, before);
        f.host.reload(ID).await.unwrap();
        assert!(current.revoked.is_cancelled());
        assert_ne!(&page().code.unwrap().digest, before, "{path}");
    }
}

#[tokio::test]
async fn code_session_upgrade_needs_authorization_and_valid_assets() {
    use ark_contract::PluginUpgradeRequest;
    let f = Fixture::new();
    let old = f.write_source(APPLICATION, "old");
    fs::write(old.join("app.html"), "ordinary").unwrap();
    fs::write(old.join("prompt.md"), "hi").unwrap();
    f.host.install(&old).await.unwrap();
    let original = f.host.app_page(HOME).unwrap();
    let source = package(&f);
    fs::remove_file(source.join("skills/demo/SKILL.md")).unwrap();
    assert!(f.host.preview_upgrade(ID, &source).await.is_err());
    assert!(!original.revoked.is_cancelled());

    let review = f.host.preview_upgrade(ID, &package(&f)).await.unwrap();
    assert!(review.added_permissions.iter().any(|p| p == "code.session"));
    assert!(review.removed_permissions.iter().any(|p| p == "agent.run"));
    let change = PluginUpgradeRequest {
        ticket: review.ticket,
        confirm: review.kind,
        accept_permissions: false,
    };
    assert!(f.host.upgrade(ID, change.clone()).await.is_err());
    assert!(!original.revoked.is_cancelled());
    f.host
        .upgrade(
            ID,
            PluginUpgradeRequest {
                accept_permissions: true,
                ..change
            },
        )
        .await
        .unwrap();
    assert!(original.revoked.is_cancelled());
    let current = f.host.app_page(HOME).unwrap();
    assert!(current.actions.is_empty());
    assert!(current.code.is_some());
}

#[tokio::test]
async fn code_session_legacy_ownership_keeps_private_siblings() {
    let f = Fixture::new();
    let source = package(&f);
    f.host.install(&source).await.unwrap();
    let root = f.root.path().join(ID);
    fs::remove_file(root.join(".ark-package-files.json")).unwrap();
    fs::write(root.join("skills/demo/prefs.txt"), "private").unwrap();
    f.host.uninstall(ID).await.unwrap();
    fs::write(source.join("skills/demo/SKILL.md"), "updated").unwrap();
    fs::write(source.join("skills/demo/agents/fix.md"), "fix updated").unwrap();
    f.host.install(&source).await.unwrap();
    assert_eq!(
        fs::read_to_string(root.join("skills/demo/prefs.txt")).unwrap(),
        "private"
    );
    let code = f.host.app_page(HOME).unwrap().code.unwrap();
    assert_eq!(&*code.skill, "updated");
    assert_eq!(&*code.roles["fix"], "fix updated");
}

#[test]
fn code_session_rejects_positional_fields_and_null_declarations() {
    let mut data = manifest();
    let roles = data["code"]["roles"].clone();
    data["code"]["roles"] = json!(ROLES.map(|role| roles[role].clone()));
    assert!(invalid_manifest(data.clone()));
    data["code"] = json!(["skills/demo/SKILL.md", roles, 3, ".demo/runs"]);
    assert!(invalid_manifest(data));
    let mut ordinary: Value = serde_json::from_str(APPLICATION).unwrap();
    ordinary["code"] = Value::Null;
    assert!(invalid_manifest(ordinary));
}

#[test]
fn code_session_rejects_repeated_role_keys_in_raw_json() {
    let json = manifest().to_string();
    let repeated = json.replace(r#""spec":"#, r#""spec":"a","spec":"#);
    assert_ne!(repeated, json);
    assert!(serde_json::from_str::<DirectoryManifest>(&repeated).is_err());
}
