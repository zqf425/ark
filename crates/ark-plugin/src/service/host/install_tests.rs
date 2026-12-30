//! Runtime install/uninstall/activate/deactivate, driven through `PluginHost`.
//!
//! These cover the operations `arkd` exposes over HTTP; the point is that a
//! plugin installed after startup reaches the buses exactly like a startup one,
//! that every withdrawal path leaves nothing behind, and that the running set
//! follows the topology on disk rather than the last individual operation.

use super::*;
use crate::service::context::PluginContext;
use crate::service::plugin::{Plugin, Registration};
use ark_ports::{LogService, McpCallResult, McpToolSpec, NotifyService, TraceService};
use ark_ui::UiBus;

const MINIMAL: &str = r#"{
    "id": "ark.test.installed",
    "version": "1.0.0",
    "kind": "tool",
    "capabilities": ["tool"],
    "mcp": { "expose": ["greet"] },
    "tools": [
        { "name": "greet", "description": "d", "action": { "kind": "static", "content": {"text":"hi"} } }
    ]
}"#;

const BASE: &str = r#"{
    "id": "ark.test.base",
    "version": "1.0.0",
    "kind": "tool",
    "capabilities": ["tool"],
    "mcp": { "expose": ["greet"] },
    "tools": [
        { "name": "greet", "description": "d", "action": { "kind": "static", "content": {"text":"hi"} } }
    ]
}"#;

const DEPENDENT: &str = r#"{
    "id": "ark.test.dependent",
    "version": "1.0.0",
    "kind": "tool",
    "capabilities": ["tool"],
    "requires": { "ark.test.base": "^1" },
    "mcp": { "expose": ["salute"] },
    "tools": [
        { "name": "salute", "description": "d", "action": { "kind": "static", "content": {"text":"hi"} } }
    ]
}"#;

/// A directory that names a host-registered builtin: no contributions, because
/// the implementation publishes its own.
const BUILTIN: &str = r#"{
    "id": "ark.test.builtin",
    "version": "1.0.0",
    "kind": "tool",
    "capabilities": ["tool"],
    "mcp": { "expose": ["probe"] }
}"#;

struct NoLog;
impl LogService for NoLog {
    fn log(&self, _record: ark_ports::services::LogRecord) {}
}
struct NoTrace;
impl TraceService for NoTrace {
    fn span(&self, _n: &str, _f: BTreeMap<String, String>) {}
}
struct NoMetrics;
impl ark_ports::MetricService for NoMetrics {
    fn counter(&self, _n: &str, _v: u64) {}
}
struct NoNotify;
impl NotifyService for NoNotify {
    fn notify(&self, _t: &str, _b: &str) -> Result<()> {
        Ok(())
    }
}

/// The compiled implementation a directory may bind to.
struct BuiltinPlugin {
    manifest: PluginManifest,
}

impl BuiltinPlugin {
    fn new() -> Self {
        let mut manifest =
            PluginManifest::new("ark.test.builtin", "1.0.0", crate::domain::PluginKind::Tool)
                .unwrap();
        manifest.capabilities = vec![ark_contract::Capability::Tool];
        manifest.mcp.expose = vec!["probe".to_string()];
        Self { manifest }
    }
}

impl Plugin for BuiltinPlugin {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }

    fn register(&self, ctx: &mut PluginContext) -> Result<Registration> {
        let spec = McpToolSpec {
            plugin_id: "ark.test.builtin".to_string(),
            tool: "probe".to_string(),
            description: "d".to_string(),
            schema: serde_json::json!({ "type": "object" }),
        };
        let mut registration = Registration::new();
        registration.push_exposure(ctx.expose_tool_handlers(vec![(spec, Arc::new(ProbeHandler))])?);
        Ok(registration)
    }
}

struct ProbeHandler;

#[async_trait::async_trait]
impl ark_mcp::McpHandler for ProbeHandler {
    async fn call(
        &self,
        _ctx: &ark_mcp::CallContext,
        _args: serde_json::Value,
    ) -> Result<McpCallResult> {
        Ok(McpCallResult {
            ok: true,
            content: serde_json::json!({ "builtin": true }),
            trace_id: String::new(),
        })
    }
}

fn builtin_registry() -> BuiltinPlugins {
    let mut builtins = BuiltinPlugins::new();
    builtins
        .register(
            "ark.test.builtin",
            Arc::new(|| Ok(Arc::new(BuiltinPlugin::new()) as Arc<dyn Plugin>)),
        )
        .unwrap();
    builtins
}

/// A host whose plugin root is a temp dir, plus a source dir to install from.
pub(super) struct Fixture {
    root: tempfile::TempDir,
    source: tempfile::TempDir,
    pub(super) host: PluginHost,
    mcp: Arc<McpBus>,
}

impl Fixture {
    pub(super) fn new() -> Self {
        Self::with_builtins(BuiltinPlugins::new())
    }

    fn with_builtins(builtins: BuiltinPlugins) -> Self {
        let root = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let mcp = Arc::new(McpBus::default());
        let http = Arc::new(
            HttpBus::new(
                ark_http::HttpPolicy::default(),
                Arc::new(ark_http::CredentialVault::new()),
                Arc::new(InMemoryDiagnosticSink::new(8)),
            )
            .unwrap(),
        );
        let ui = Arc::new(UiBus::new());
        let handles = HostHandles {
            http: Arc::clone(&http) as Arc<dyn ark_ports::HttpCapability>,
            mcp: Arc::clone(&mcp) as Arc<dyn ark_ports::McpCapability>,
            ui: ui.clone(),
            ui_bus: Some(ui),
            mcp_bus: Some(Arc::clone(&mcp)),
            vault: Arc::new(ark_http::CredentialVault::new()),
            log: Arc::new(NoLog),
            cfg_store: Arc::new(Mutex::new(BTreeMap::new())),
            kv_store: Arc::new(Mutex::new(BTreeMap::new())),
            plugins_root: root.path().to_path_buf(),
            trace: Arc::new(NoTrace),
            metrics: Arc::new(NoMetrics),
            notify: Arc::new(NoNotify),
            events: None,
        };
        let diagnostics = Arc::new(InMemoryDiagnosticSink::new(8));
        let host = load_host(root.path(), handles, http, diagnostics, builtins)
            .unwrap()
            .with_mcp_bus(Arc::clone(&mcp));
        Self {
            root,
            source,
            host,
            mcp,
        }
    }

    /// Write a source plugin directory and return its path.
    fn write_source(&self, body: &str, folder: &str) -> PathBuf {
        let dir = self.source.path().join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(MANIFEST_FILE), body).unwrap();
        dir
    }

    fn tool_names(&self) -> Vec<String> {
        self.mcp
            .catalog()
            .tools
            .into_iter()
            .map(|t| t.tool)
            .collect()
    }
}

#[tokio::test]
async fn installing_a_directory_publishes_its_tools_without_a_restart() {
    let fixture = Fixture::new();
    assert!(fixture.tool_names().is_empty());

    let source = fixture.write_source(MINIMAL, "ark.test.installed");
    fixture.host.install(&source).await.unwrap();

    assert_eq!(fixture.tool_names(), vec!["greet"]);
    // The source is copied, not moved.
    assert!(source.is_dir());
    assert!(fixture.root.path().join("ark.test.installed").is_dir());
    assert_eq!(fixture.host.report().loaded, vec!["ark.test.installed"]);
}

#[tokio::test]
async fn a_relative_or_missing_source_is_rejected() {
    let fixture = Fixture::new();
    assert!(fixture
        .host
        .install(Path::new("relative/dir"))
        .await
        .is_err());
    assert!(fixture
        .host
        .install(&fixture.source.path().join("nope"))
        .await
        .is_err());
    assert!(fixture.tool_names().is_empty());
}

#[tokio::test]
async fn a_broken_manifest_leaves_no_directory_behind() {
    let fixture = Fixture::new();
    let source = fixture.write_source("{ not json", "ark.test.broken");
    assert!(fixture.host.install(&source).await.is_err());
    assert!(!fixture.root.path().join("ark.test.broken").exists());
}

#[tokio::test]
async fn installing_the_same_id_twice_is_a_conflict() {
    let fixture = Fixture::new();
    let source = fixture.write_source(MINIMAL, "ark.test.installed");
    fixture.host.install(&source).await.unwrap();
    let error = fixture.host.install(&source).await.unwrap_err();
    assert_eq!(error.code, ark_common::ArkErrorCode::Conflict);
}

#[tokio::test]
async fn uninstall_withdraws_tools_and_deletes_the_directory() {
    let fixture = Fixture::new();
    let source = fixture.write_source(MINIMAL, "ark.test.installed");
    fixture.host.install(&source).await.unwrap();
    assert_eq!(fixture.tool_names(), vec!["greet"]);

    fixture.host.uninstall("ark.test.installed").await.unwrap();

    assert!(fixture.tool_names().is_empty());
    assert!(!fixture.root.path().join("ark.test.installed").exists());
    assert!(fixture.host.report().loaded.is_empty());
}

#[tokio::test]
async fn uninstalling_an_absent_plugin_is_not_found() {
    let fixture = Fixture::new();
    let error = fixture.host.uninstall("ark.test.absent").await.unwrap_err();
    assert_eq!(error.code, ark_common::ArkErrorCode::NotFound);
}

#[tokio::test]
async fn deactivate_unloads_and_survives_a_reload_of_the_host() {
    let fixture = Fixture::new();
    let source = fixture.write_source(MINIMAL, "ark.test.installed");
    fixture.host.install(&source).await.unwrap();

    fixture.host.deactivate("ark.test.installed").await.unwrap();

    assert!(fixture.tool_names().is_empty());
    assert_eq!(fixture.host.disabled_ids(), vec!["ark.test.installed"]);
    // The directory and its marker stay on disk.
    let dir = fixture.root.path().join("ark.test.installed");
    assert!(dir.join(DISABLED_MARKER).is_file());
    // And a fresh scan skips it instead of reporting a failure.
    let (scanned, diagnostics) = scan(fixture.root.path());
    assert!(scanned.is_empty());
    assert!(diagnostics.is_empty());
}

#[tokio::test]
async fn activate_clears_the_marker_and_loads_again() {
    let fixture = Fixture::new();
    let source = fixture.write_source(MINIMAL, "ark.test.installed");
    fixture.host.install(&source).await.unwrap();
    fixture.host.deactivate("ark.test.installed").await.unwrap();
    assert!(fixture.tool_names().is_empty());

    fixture.host.activate("ark.test.installed").await.unwrap();

    assert_eq!(fixture.tool_names(), vec!["greet"]);
    assert!(fixture.host.disabled_ids().is_empty());
}

#[tokio::test]
async fn reload_picks_up_an_edited_manifest() {
    let fixture = Fixture::new();
    let source = fixture.write_source(MINIMAL, "ark.test.installed");
    fixture.host.install(&source).await.unwrap();
    assert_eq!(fixture.tool_names(), vec!["greet"]);

    // Edit the installed copy, then reload it.
    let installed = fixture.root.path().join("ark.test.installed");
    let edited = MINIMAL.replace("greet", "salute");
    std::fs::write(installed.join(MANIFEST_FILE), edited).unwrap();

    fixture.host.reload("ark.test.installed").await.unwrap();
    assert_eq!(fixture.tool_names(), vec!["salute"]);
}

#[tokio::test]
async fn reload_refuses_a_disabled_plugin() {
    let fixture = Fixture::new();
    let source = fixture.write_source(MINIMAL, "ark.test.installed");
    fixture.host.install(&source).await.unwrap();
    fixture.host.deactivate("ark.test.installed").await.unwrap();

    let error = fixture.host.reload("ark.test.installed").await.unwrap_err();
    assert_eq!(error.code, ark_common::ArkErrorCode::Conflict);
}

#[tokio::test]
async fn a_relative_source_path_is_rejected_before_any_copy() {
    let fixture = Fixture::new();
    let error = fixture
        .host
        .install(Path::new("relative/dir"))
        .await
        .unwrap_err();
    assert!(error.detail.as_deref() == Some("plugin_source_not_absolute"));
}

#[tokio::test]
async fn installing_a_dependency_starts_the_plugin_that_was_skipped_for_it() {
    let fixture = Fixture::new();
    // A directory that is already in the root but whose dependency is missing
    // stays unloaded, exactly like a plugin skipped at boot.
    let installed = fixture.root.path().join("ark.test.dependent");
    std::fs::create_dir_all(&installed).unwrap();
    std::fs::write(installed.join(MANIFEST_FILE), DEPENDENT).unwrap();

    let base = fixture.write_source(BASE, "ark.test.base");
    fixture.host.install(&base).await.unwrap();

    assert_eq!(fixture.tool_names(), vec!["greet", "salute"]);
    assert_eq!(
        fixture.host.report().loaded,
        vec!["ark.test.base", "ark.test.dependent"]
    );
}

#[tokio::test]
async fn installing_a_plugin_whose_dependency_is_missing_leaves_nothing_behind() {
    let fixture = Fixture::new();
    let source = fixture.write_source(DEPENDENT, "ark.test.dependent");

    let error = fixture.host.install(&source).await.unwrap_err();

    assert_eq!(error.detail.as_deref(), Some("plugin_dependency_missing"));
    assert!(fixture.tool_names().is_empty());
    assert!(!fixture.root.path().join("ark.test.dependent").exists());
}

#[tokio::test]
async fn uninstalling_a_dependency_withdraws_its_dependent() {
    let fixture = Fixture::new();
    let base = fixture.write_source(BASE, "ark.test.base");
    let dependent = fixture.write_source(DEPENDENT, "ark.test.dependent");
    fixture.host.install(&base).await.unwrap();
    fixture.host.install(&dependent).await.unwrap();
    assert_eq!(fixture.tool_names(), vec!["greet", "salute"]);

    fixture.host.uninstall("ark.test.base").await.unwrap();

    assert!(
        fixture.tool_names().is_empty(),
        "a plugin whose dependency is gone must not keep serving"
    );
    assert!(fixture.host.report().loaded.is_empty());
}

#[tokio::test]
async fn ownership_dependency_loss_tears_down_the_dependent_server() {
    let fixture = Fixture::new();
    let base = fixture.write_source(BASE, "base");
    let dependent = fixture.write_source(&with_server(DEPENDENT), "dependent");
    fixture.host.install(&base).await.unwrap();
    fixture.host.install(&dependent).await.unwrap();
    std::fs::write(
        fixture
            .root
            .path()
            .join("ark.test.dependent/provision-state.json"),
        r#"{"state":"enabled"}"#,
    )
    .unwrap();
    let service = Arc::new(crate::service::provision::tests::FakeMcp::new());
    fixture.host.attach_mcp_servers(service.clone());
    fixture.host.uninstall("ark.test.base").await.unwrap();
    assert_eq!(service.deletes.lock().unwrap().as_slice(), ["test-tool"]);
}

fn with_server(manifest: &str) -> String {
    let mut value: serde_json::Value = serde_json::from_str(manifest).unwrap();
    value["provision"] = serde_json::json!({
        "detect":{"command":"test-tool"}, "install":{"command":"npm"},
        "mcp_server":{"id":"test-tool","command":"test-tool"}
    });
    value.to_string()
}

#[tokio::test]
async fn revoke_dependents_even_if_the_target_server_cannot_be_deleted() {
    for uninstall in [true, false] {
        let fixture = Fixture::new();
        let base = fixture.write_source(&with_server(BASE), "base");
        let dep = fixture.write_source(DEPENDENT, "dep");
        fixture.host.install(&base).await.unwrap();
        std::fs::write(
            fixture
                .root
                .path()
                .join("ark.test.base/provision-state.json"),
            r#"{"state":"enabled"}"#,
        )
        .unwrap();
        fixture.host.install(&dep).await.unwrap();
        let service = Arc::new(crate::service::provision::tests::FakeMcp::new());
        *service.refuse_delete.lock().unwrap() = true;
        fixture.host.attach_mcp_servers(service.clone());
        let id = "ark.test.base";
        let result = if uninstall {
            fixture.host.uninstall(id).await
        } else {
            fixture.host.deactivate(id).await
        };
        assert!(result.is_err());
        assert!(
            fixture.tool_names().is_empty(),
            "dependency survived: {:?}",
            fixture.tool_names()
        );
        assert!(fixture.host.report().loaded.is_empty());
        assert_eq!(fixture.host.disabled_ids(), [id]);
        *service.refuse_delete.lock().unwrap() = false;
        fixture.host.uninstall(id).await.unwrap();
        assert!(!fixture.root.path().join(id).exists());
    }
}

#[tokio::test]
async fn revoke_transitive_dependents_when_a_valid_manifest_fails_publication() {
    use ark_ports::{Tool, ToolPublisher, ToolSource};
    use std::collections::BTreeSet;
    use std::sync::atomic::{AtomicBool, Ordering};
    #[derive(Default)]
    struct Publisher {
        reject: AtomicBool,
        ids: Mutex<BTreeSet<String>>,
    }
    impl ToolPublisher for Publisher {
        fn publish(&self, source: ToolSource<'_>, _: Vec<Arc<dyn Tool>>) -> Result<()> {
            if let ToolSource::Plugin(id) = source {
                if id == "ark.test.base" && self.reject.load(Ordering::SeqCst) {
                    return Err(ArkError::conflict("synthetic publication conflict"));
                }
                self.ids.lock().unwrap().insert(id.to_string());
            }
            Ok(())
        }
        fn withdraw(&self, source: ToolSource<'_>) {
            if let ToolSource::Plugin(id) = source {
                self.ids.lock().unwrap().remove(id);
            }
        }
    }
    let fixture = Fixture::new();
    let service = Arc::new(crate::service::provision::tests::FakeMcp::new());
    fixture.host.attach_mcp_servers(service.clone());
    let publisher = Arc::new(Publisher::default());
    fixture
        .host
        .attach_tool_publisher(publisher.clone())
        .unwrap();
    let leaf = DEPENDENT
        .replace("ark.test.dependent", "ark.test.leaf")
        .replace("ark.test.base", "ark.test.dependent")
        .replace("salute", "probe");
    for (name, manifest) in [
        ("base", BASE.to_string()),
        ("dep", with_server(DEPENDENT)),
        ("leaf", leaf),
        ("other", MINIMAL.to_string()),
    ] {
        let source = fixture.write_source(&manifest, name);
        fixture.host.install(&source).await.unwrap();
    }
    assert_eq!(fixture.tool_names().len(), 4);
    publisher.reject.store(true, Ordering::SeqCst);
    fixture.host.reload("ark.test.base").await.unwrap_err();
    assert_eq!(fixture.host.report().loaded, ["ark.test.installed"]);
    assert_eq!(fixture.tool_names(), ["greet"]);
    assert_eq!(publisher.ids.lock().unwrap().len(), 1);
    assert_eq!(service.deletes.lock().unwrap().as_slice(), ["test-tool"]);
}

#[tokio::test]
async fn a_host_registered_builtin_serves_a_matching_directory() {
    let fixture = Fixture::with_builtins(builtin_registry());
    let source = fixture.write_source(BUILTIN, "ark.test.builtin");

    fixture.host.install(&source).await.unwrap();

    assert_eq!(fixture.tool_names(), vec!["probe"]);
    let result = fixture
        .mcp
        .dispatch(
            "ark.test.builtin",
            "ark.test.builtin",
            "probe",
            serde_json::json!({}),
        )
        .await
        .unwrap();
    assert_eq!(
        result.content["builtin"], true,
        "the compiled handler must answer, not a declarative action"
    );
}

#[tokio::test]
async fn a_directory_that_disagrees_with_the_builtin_is_refused() {
    let fixture = Fixture::with_builtins(builtin_registry());
    let source = fixture.write_source(&BUILTIN.replace("1.0.0", "2.0.0"), "ark.test.builtin");

    let error = fixture.host.install(&source).await.unwrap_err();

    assert_eq!(error.detail.as_deref(), Some("plugin_declaration_mismatch"));
    assert!(fixture.tool_names().is_empty());
    assert!(
        !fixture.root.path().join("ark.test.builtin").exists(),
        "a refused install must not leave a directory behind"
    );
}

#[tokio::test]
async fn a_builtin_directory_may_not_declare_contributions() {
    let fixture = Fixture::with_builtins(builtin_registry());
    let body = BUILTIN.replace(
        r#""mcp": { "expose": ["probe"] }"#,
        r#""mcp": { "expose": ["probe"] },
    "tools": [{ "name": "probe", "action": { "kind": "static", "content": {} } }]"#,
    );
    let source = fixture.write_source(&body, "ark.test.builtin");

    let error = fixture.host.install(&source).await.unwrap_err();

    assert_eq!(error.detail.as_deref(), Some("plugin_declaration_mismatch"));
    assert!(fixture.tool_names().is_empty());
}

#[test]
fn copying_a_source_that_contains_the_root_is_refused() {
    let outer = tempfile::tempdir().unwrap();
    let root = outer.path().join("plugins");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(outer.path().join(MANIFEST_FILE), MINIMAL).unwrap();

    let error = copy_into_root(outer.path(), &root, "ark.test.installed").unwrap_err();

    assert_eq!(
        error.detail.as_deref(),
        Some("plugin_source_contains_root"),
        "copying a directory into itself must be refused, not attempted"
    );
}

#[test]
fn a_source_with_a_link_is_refused() {
    let source = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.txt"), b"secret").unwrap();
    std::fs::write(source.path().join(MANIFEST_FILE), MINIMAL).unwrap();

    #[cfg(unix)]
    let created = std::os::unix::fs::symlink(
        outside.path().join("secret.txt"),
        source.path().join("link.txt"),
    )
    .is_ok();
    #[cfg(windows)]
    let created = std::os::windows::fs::symlink_file(
        outside.path().join("secret.txt"),
        source.path().join("link.txt"),
    )
    .is_ok();
    if !created {
        // Creating a link needs privilege on Windows; the rule is still covered
        // by the containment check itself.
        eprintln!("skipping link rejection test: cannot create a symlink here");
        return;
    }

    let error = copy_into_root(source.path(), root.path(), "ark.test.installed").unwrap_err();

    assert_eq!(error.detail.as_deref(), Some("plugin_source_symlink"));
    assert!(
        !root.path().join("ark.test.installed").exists(),
        "a refused copy must not leave a directory behind"
    );
}

const APPLICATION: &str = r#"{
    "id": "test.app", "version":"1.0.0","kind":"ui_page",
    "capabilities":["ui_page"],"permissions":["agent.run"],
    "ui":{"pages":[{"id":"test.app.home","title":"App","route":"/apps/app","bundle":"app.html"}]},
    "agent":{"actions":[{"id":"discover","prompt":"prompt.md","tools":["web_search"]}]}
}"#;

#[tokio::test]
async fn application_snapshots_are_revoked_even_on_same_name_reload() {
    use ark_ports::PluginHostService;
    let f = Fixture::new();
    let source = f.write_source(APPLICATION, "test.app");
    std::fs::write(source.join("app.html"), "<p>v1</p>").unwrap();
    std::fs::write(source.join("prompt.md"), "Find sources").unwrap();
    f.host.install(&source).await.unwrap();
    let page = || f.host.app_page("test.app.home").unwrap();
    let first = page();
    assert_eq!(&*first.html, "<p>v1</p>");
    assert_eq!(first.plugin_id, "test.app");
    assert!(first.actions["discover"].search);
    assert!(first.code.is_none());
    assert!(f.tool_names().is_empty());
    std::fs::write(f.root.path().join("test.app/app.html"), "<p>v2</p>").unwrap();
    assert_eq!(&*page().html, "<p>v1</p>");
    f.host.reload("test.app").await.unwrap();
    assert!(first.revoked.is_cancelled());
    let next = page();
    assert_eq!(&*next.html, "<p>v2</p>");
    f.host.deactivate("test.app").await.unwrap();
    assert!(next.revoked.is_cancelled());
    assert!(f.host.app_page("test.app.home").is_none());
    f.host.activate("test.app").await.unwrap();
    let restored = page();
    f.host.uninstall("test.app").await.unwrap();
    assert!(restored.revoked.is_cancelled());
}

#[tokio::test]
async fn failed_application_install_never_publishes_assets() {
    use ark_ports::PluginHostService;
    let f = Fixture::new();
    for (from, to) in [
        ("app.html", "../app.html"),
        ("app.html", "https://example.org/page.html"),
        ("app.html", "missing.html"),
        ("prompt.md", "../prompt.md"),
        ("web_search", "bash"),
        ("agent.run", "agent.anything"),
        ("test.app.home", "somebody.home"),
    ] {
        let source = f.write_source(&APPLICATION.replace(from, to), "test.app");
        std::fs::write(source.join("app.html"), "<p>v1</p>").unwrap();
        std::fs::write(source.join("prompt.md"), "Find sources").unwrap();
        assert!(f.host.install(&source).await.is_err(), "{to}");
        assert!(!f.root.path().join("test.app").exists());
        assert!(f.host.app_page("test.app.home").is_none());
    }
}

#[path = "code_session_tests.rs"]
mod code_session;

#[path = "upgrade/tests.rs"]
mod upgrades;

#[path = "center_install/tests.rs"]
mod center_install_tests;
