//! Runtime install/uninstall/activate/deactivate, driven through `PluginHost`.
//!
//! These cover the operations `arkd` exposes over HTTP; the point is that a
//! plugin installed after startup reaches the buses exactly like a startup one,
//! and that every withdrawal path leaves nothing behind.

use super::*;
use ark_ports::{LogService, NotifyService, TraceService};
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

/// A host whose plugin root is a temp dir, plus a source dir to install from.
struct Fixture {
    root: tempfile::TempDir,
    source: tempfile::TempDir,
    host: PluginHost,
    mcp: Arc<McpBus>,
}

impl Fixture {
    fn new() -> Self {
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
        let handles = HostHandles {
            http: Arc::clone(&http) as Arc<dyn ark_ports::HttpCapability>,
            mcp: Arc::clone(&mcp) as Arc<dyn ark_ports::McpCapability>,
            ui: Arc::new(UiBus::new()) as Arc<dyn ark_ports::UiCapability>,
            ui_bus: None,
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
        let host = load_host(root.path(), handles, http, diagnostics).unwrap();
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

#[test]
fn installing_a_directory_publishes_its_tools_without_a_restart() {
    let fixture = Fixture::new();
    assert!(fixture.tool_names().is_empty());

    let source = fixture.write_source(MINIMAL, "ark.test.installed");
    fixture.host.install(&source).unwrap();

    assert_eq!(fixture.tool_names(), vec!["greet"]);
    // The source is copied, not moved.
    assert!(source.is_dir());
    assert!(fixture.root.path().join("ark.test.installed").is_dir());
}

#[test]
fn a_relative_or_missing_source_is_rejected() {
    let fixture = Fixture::new();
    assert!(fixture.host.install(Path::new("relative/dir")).is_err());
    assert!(fixture
        .host
        .install(&fixture.source.path().join("nope"))
        .is_err());
    assert!(fixture.tool_names().is_empty());
}

#[test]
fn a_broken_manifest_leaves_no_directory_behind() {
    let fixture = Fixture::new();
    let source = fixture.write_source("{ not json", "ark.test.broken");
    assert!(fixture.host.install(&source).is_err());
    assert!(!fixture.root.path().join("ark.test.broken").exists());
}

#[test]
fn installing_the_same_id_twice_is_a_conflict() {
    let fixture = Fixture::new();
    let source = fixture.write_source(MINIMAL, "ark.test.installed");
    fixture.host.install(&source).unwrap();
    let error = fixture.host.install(&source).unwrap_err();
    assert_eq!(error.code, ark_common::ArkErrorCode::Conflict);
}

#[test]
fn uninstall_withdraws_tools_and_deletes_the_directory() {
    let fixture = Fixture::new();
    let source = fixture.write_source(MINIMAL, "ark.test.installed");
    fixture.host.install(&source).unwrap();
    assert_eq!(fixture.tool_names(), vec!["greet"]);

    fixture.host.uninstall("ark.test.installed").unwrap();

    assert!(fixture.tool_names().is_empty());
    assert!(!fixture.root.path().join("ark.test.installed").exists());
}

#[test]
fn uninstalling_an_absent_plugin_is_not_found() {
    let fixture = Fixture::new();
    let error = fixture.host.uninstall("ark.test.absent").unwrap_err();
    assert_eq!(error.code, ark_common::ArkErrorCode::NotFound);
}

#[test]
fn deactivate_unloads_and_survives_a_reload_of_the_host() {
    let fixture = Fixture::new();
    let source = fixture.write_source(MINIMAL, "ark.test.installed");
    fixture.host.install(&source).unwrap();

    fixture.host.deactivate("ark.test.installed").unwrap();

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

#[test]
fn activate_clears_the_marker_and_loads_again() {
    let fixture = Fixture::new();
    let source = fixture.write_source(MINIMAL, "ark.test.installed");
    fixture.host.install(&source).unwrap();
    fixture.host.deactivate("ark.test.installed").unwrap();
    assert!(fixture.tool_names().is_empty());

    fixture.host.activate("ark.test.installed").unwrap();

    assert_eq!(fixture.tool_names(), vec!["greet"]);
    assert!(fixture.host.disabled_ids().is_empty());
}

#[test]
fn reload_picks_up_an_edited_manifest() {
    let fixture = Fixture::new();
    let source = fixture.write_source(MINIMAL, "ark.test.installed");
    fixture.host.install(&source).unwrap();
    assert_eq!(fixture.tool_names(), vec!["greet"]);

    // Edit the installed copy, then reload it.
    let installed = fixture.root.path().join("ark.test.installed");
    let edited = MINIMAL.replace("greet", "salute");
    std::fs::write(installed.join(MANIFEST_FILE), edited).unwrap();

    fixture.host.reload("ark.test.installed").unwrap();
    assert_eq!(fixture.tool_names(), vec!["salute"]);
}

#[test]
fn reload_refuses_a_disabled_plugin() {
    let fixture = Fixture::new();
    let source = fixture.write_source(MINIMAL, "ark.test.installed");
    fixture.host.install(&source).unwrap();
    fixture.host.deactivate("ark.test.installed").unwrap();

    let error = fixture.host.reload("ark.test.installed").unwrap_err();
    assert_eq!(error.code, ark_common::ArkErrorCode::Conflict);
}

#[test]
fn a_relative_source_path_is_rejected_before_any_copy() {
    let fixture = Fixture::new();
    let error = fixture.host.install(Path::new("relative/dir")).unwrap_err();
    assert!(error.detail.as_deref() == Some("plugin_source_not_absolute"));
}
