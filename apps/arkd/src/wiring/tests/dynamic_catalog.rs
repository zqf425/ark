use super::*;
use ark_ports::{SandboxDecision, ToolArgs, ToolContext};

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
async fn plugin_agent_isolated_from_code_catalog_and_local_echo() {
    let root = tempfile::tempdir().unwrap();
    let wiring = runtime(root.path()).await;
    let runner = &wiring.state.runner;
    let plain = runner
        .plugin_agent(ThreadId::new(), TurnId::new(), false)
        .unwrap();
    assert!(plain.model.is_none());
    assert!(plain.search.is_none());
    assert!(plain.seed.messages.is_empty() && plain.seed.tools.is_empty());
    let granted = runner
        .plugin_agent(ThreadId::new(), TurnId::new(), true)
        .unwrap();
    assert_eq!(granted.search.unwrap().name(), "web_search");
    assert!(!wiring.tools.contains("web_search"));
    assert!(!wiring.child_tools.contains("web_search"));
}

#[tokio::test]
#[ignore = "requires internet access to public search engines"]
async fn plugin_agent_live_search() {
    let root = tempfile::tempdir().unwrap();
    let wiring = runtime(root.path()).await;
    let ctx = context();
    let granted = wiring
        .state
        .runner
        .plugin_agent(ctx.thread_id, ctx.turn_id, true)
        .unwrap();
    let output = granted
        .search
        .unwrap()
        .execute(
            &ctx,
            ToolArgs(serde_json::json!({"query": "rust language"})),
        )
        .await
        .unwrap();
    assert!(output.ok, "{}", output.content);
    let results: Vec<serde_json::Value> = serde_json::from_str(&output.content).unwrap();
    assert!(results.iter().any(|item| item["url"]
        .as_str()
        .is_some_and(|url| url.starts_with("https://"))));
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

fn context() -> ToolContext {
    ToolContext {
        thread_id: ThreadId::new(),
        turn_id: TurnId::new(),
        workspace: std::path::PathBuf::from("."),
        sandbox: SandboxDecision::ReadOnly,
        env: Default::default(),
    }
}

#[tokio::test]
async fn dynamic_catalog_tracks_plugin_lifecycle_and_rejects_reused_names() {
    let root = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("plugin.json"), FIXTURE).unwrap();
    let wiring = runtime(root.path()).await;
    let plugins = wiring.state.base.plugins.as_ref().unwrap();
    let before = wiring.tools.version();
    let report = plugins.install(source.path()).await.unwrap();
    assert_eq!(report.plugins[0].tools, [NAME]);
    assert!(wiring.state.tools.names().contains(&NAME.to_string()));
    assert!(wiring.tools.version() > before);
    assert!(wiring.child_tools.contains(NAME));
    assert!(!wiring.child_tools.contains("delegate_task"));
    let old = wiring.tools.get(NAME).unwrap();
    assert!(
        old.execute(&context(), ToolArgs::default())
            .await
            .unwrap()
            .ok
    );
    plugins.deactivate(PLUGIN).await.unwrap();
    assert!(!wiring.tools.contains(NAME));
    assert!(!wiring.child_tools.contains(NAME));
    plugins.activate(PLUGIN).await.unwrap();
    assert!(wiring.tools.contains(NAME));
    assert!(
        !old.execute(&context(), ToolArgs::default())
            .await
            .unwrap()
            .ok
    );
    let updated = FIXTURE.replace("returns a fixed greeting", "new usage");
    std::fs::write(
        wiring.plugins.root().join(PLUGIN).join("plugin.json"),
        updated,
    )
    .unwrap();
    let fingerprint = wiring.tools.catalog_fingerprint();
    plugins.reload(PLUGIN).await.unwrap();
    assert_ne!(wiring.tools.catalog_fingerprint(), fingerprint);
    let schema = wiring
        .tools
        .schemas()
        .into_iter()
        .find(|v| v["name"] == NAME)
        .unwrap();
    assert_eq!(schema["description"], "new usage");
    plugins.uninstall(PLUGIN).await.unwrap();
    assert!(!wiring.tools.contains(NAME));
}

#[tokio::test]
async fn dynamic_catalog_withdraws_and_restores_dependents() {
    let root = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let path = source.path().join("plugin.json");
    let wiring = runtime(root.path()).await;
    let host = wiring.state.base.plugins.as_ref().unwrap();
    std::fs::write(&path, FIXTURE).unwrap();
    host.install(source.path()).await.unwrap();
    let mut dependent: serde_json::Value =
        serde_json::from_str(&FIXTURE.replace(PLUGIN, "ark.fixture.other")).unwrap();
    dependent["requires"] = serde_json::json!({ "ark.fixture.minimal":"^1" });
    std::fs::write(&path, dependent.to_string()).unwrap();
    host.install(source.path()).await.unwrap();
    let second = "ark.fixture.other.greet";
    assert!(wiring.tools.contains(second));
    host.deactivate(PLUGIN).await.unwrap();
    assert!(!wiring.tools.contains(second));
    assert!(!wiring.child_tools.contains(second));
    host.activate(PLUGIN).await.unwrap();
    assert!(wiring.tools.contains(second));
    assert!(wiring.child_tools.contains(second));
    std::fs::write(wiring.plugins.root().join(PLUGIN).join("plugin.json"), "{}").unwrap();
    assert!(host.reload(PLUGIN).await.is_err());
    assert!(!wiring.tools.contains(NAME));
    assert!(!wiring.child_tools.contains(NAME));
}
