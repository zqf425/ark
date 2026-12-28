use super::*;

const PLUGIN: &str = "ark.fixture.minimal";
const NAME: &str = "ark.fixture.minimal.greet";
const FIXTURE: &str = include_str!("../../../tests/fixtures/ark.fixture.minimal/plugin.json");

async fn runtime(root: &std::path::Path) -> Wiring {
    build(
        &ServeArgs {
            port: 0,
            data_dir: root.join("data"),
            workspace: root.to_owned(),
            auth_token: None,
        },
        true,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn dynamic_catalog_keeps_boot_plugin_purpose_outside_parameters() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("data/plugins").join(PLUGIN);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("plugin.json"), FIXTURE).unwrap();
    let wiring = runtime(root.path()).await;
    let schema = wiring
        .tools
        .schemas()
        .into_iter()
        .find(|v| v["name"] == NAME)
        .unwrap();
    assert_eq!(schema["description"], "returns a fixed greeting");
    assert!(schema["parameters"].get("description").is_none());
}
