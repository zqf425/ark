use super::*;
use ark_contract::{
    McpServerEntry, McpServerListResponse, McpServerTestResponse, McpTransportKind,
};
use async_trait::async_trait;
use std::collections::VecDeque;

/// Detect results pop per run so one runner can script detect-fail then
/// detect-ok around a successful install.
struct FakeRunner {
    detect_results: Mutex<VecDeque<bool>>,
    install_ok: bool,
}

impl CommandRunner for FakeRunner {
    fn run(&self, command: &str, _args: &[String], _timeout: Duration) -> RunOutcome {
        if command == "npm" {
            return RunOutcome {
                success: self.install_ok,
                detail: if self.install_ok {
                    String::new()
                } else {
                    "network unreachable".to_string()
                },
            };
        }
        let ok = self
            .detect_results
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .unwrap_or(true);
        RunOutcome {
            success: ok,
            detail: if ok {
                String::new()
            } else {
                "detect-cmd not found".to_string()
            },
        }
    }
}

pub(crate) struct FakeMcp {
    upserts: Mutex<Vec<McpServerEntry>>,
    pub(crate) deletes: Mutex<Vec<String>>,
    owners: Mutex<Vec<String>>,
    pub(crate) refuse_delete: Mutex<bool>,
    disconnected: Mutex<bool>,
}

impl FakeMcp {
    pub(crate) fn new() -> Self {
        Self {
            upserts: Mutex::new(Vec::new()),
            deletes: Mutex::new(Vec::new()),
            owners: Mutex::new(Vec::new()),
            refuse_delete: Mutex::new(false),
            disconnected: Mutex::new(false),
        }
    }
}

#[async_trait]
impl McpServerService for FakeMcp {
    fn list(&self) -> McpServerListResponse {
        McpServerListResponse {
            servers: Vec::new(),
        }
    }

    async fn upsert(&self, _: McpServerEntry) -> Result<McpServerListResponse> {
        panic!("plugin must not edit an unscoped server")
    }

    async fn delete(&self, _: &str) -> Result<McpServerListResponse> {
        panic!("plugin must not delete an unscoped server")
    }

    async fn upsert_for_plugin(
        &self,
        plugin_id: &str,
        entry: McpServerEntry,
    ) -> Result<McpServerListResponse> {
        let connected = !*self.disconnected.lock().unwrap();
        let view = ark_contract::McpServerView {
            id: entry.id.clone(),
            transport: entry.transport,
            enabled: true,
            command: entry.command.clone(),
            args: entry.args.clone(),
            url: None,
            allow_tools: vec![],
            has_env: false,
            has_headers: false,
            connected,
            tool_count: 0,
            last_error: (!connected).then(|| "connection refused".to_string()),
        };
        self.owners.lock().unwrap().push(plugin_id.to_owned());
        self.upserts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(entry);
        Ok(McpServerListResponse {
            servers: vec![view],
        })
    }

    async fn delete_for_plugin(&self, plugin_id: &str, id: &str) -> Result<McpServerListResponse> {
        if *self.refuse_delete.lock().unwrap() {
            return Err(ArkError::store("temporary write failure"));
        }
        self.owners.lock().unwrap().push(plugin_id.to_owned());
        self.deletes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(id.to_string());
        Ok(McpServerListResponse {
            servers: Vec::new(),
        })
    }

    async fn test(&self, _id: &str) -> McpServerTestResponse {
        McpServerTestResponse::default()
    }

    async fn connect_all(&self) -> Vec<Arc<dyn ark_ports::Tool>> {
        Vec::new()
    }
}

fn spec(dir: &Path) -> ProvisionSpec {
    ProvisionSpec {
        plugin_id: "ark.plugins.test".to_string(),
        plugin_dir: dir.to_path_buf(),
        section: ProvisionSection {
            detect: CommandDecl {
                command: "detect-cmd".to_string(),
                args: vec!["status".to_string()],
            },
            install: CommandDecl {
                command: "npm".to_string(),
                args: vec![
                    "install".to_string(),
                    "-g".to_string(),
                    "agent-desktop".to_string(),
                ],
            },
            mcp_server: crate::domain::directory::McpServerProvision {
                id: "test-tool".to_string(),
                command: "detect-cmd".to_string(),
                args: vec!["mcp".to_string()],
                allow_tools: vec![],
            },
        },
    }
}

fn flow(
    dir: &Path,
    detect_results: Vec<bool>,
    install_ok: bool,
    mcp: Arc<FakeMcp>,
) -> ProvisionFlow {
    let flow = ProvisionFlow::load(
        vec![spec(dir)],
        Arc::new(FakeRunner {
            detect_results: Mutex::new(detect_results.into()),
            install_ok,
        }),
    );
    flow.attach_mcp_servers(mcp as Arc<dyn McpServerService>);
    flow
}

#[tokio::test]
async fn detect_ok_registers_mcp_without_install() {
    let dir = tempfile::tempdir().unwrap();
    let mcp = Arc::new(FakeMcp::new());
    let flow = flow(dir.path(), vec![true], false, Arc::clone(&mcp));

    let view = flow
        .enable("ark.plugins.test", PluginEnableRequest { install: false })
        .await
        .unwrap();

    assert_eq!(view.state, "enabled");
    assert_eq!(view.mcp_server_id, "test-tool");
    let upserts = mcp.upserts.lock().unwrap();
    assert_eq!(upserts.len(), 1);
    assert_eq!(upserts[0].id, "test-tool");
    assert_eq!(upserts[0].transport, McpTransportKind::Stdio);
    assert_eq!(upserts[0].command.as_deref(), Some("detect-cmd"));
}

#[tokio::test]
async fn revoke_a_registered_server_if_discovery_did_not_connect() {
    let dir = tempfile::tempdir().unwrap();
    let service = Arc::new(FakeMcp::new());
    *service.disconnected.lock().unwrap() = true;
    let flow = flow(dir.path(), vec![true], false, service.clone());
    let result = flow
        .enable("ark.plugins.test", PluginEnableRequest { install: false })
        .await
        .unwrap();
    assert_eq!(result.state, "failed");
    assert!(result.detail.contains("connection refused"));
    assert!(flow.enabled_servers().is_empty());
    assert_eq!(service.deletes.lock().unwrap().as_slice(), ["test-tool"]);
}

#[tokio::test]
async fn revoke_failure_during_reconnection_keeps_the_old_grant_inert() {
    let dir = tempfile::tempdir().unwrap();
    let service = Arc::new(FakeMcp::new());
    let flow = flow(dir.path(), vec![true, true], false, service.clone());
    let id = "ark.plugins.test";
    flow.enable(id, PluginEnableRequest { install: false })
        .await
        .unwrap();
    *service.disconnected.lock().unwrap() = true;
    *service.refuse_delete.lock().unwrap() = true;
    assert!(flow
        .enable(id, PluginEnableRequest { install: false })
        .await
        .is_err());
    assert!(flow.enabled_servers().is_empty());
    assert_eq!(flow.status(id).unwrap().state, "failed");
    *service.refuse_delete.lock().unwrap() = false;
    flow.sync(vec![spec(dir.path())]).await.unwrap();
    assert_eq!(flow.status(id).unwrap().state, "disabled");
}

#[tokio::test]
async fn detect_fail_without_consent_stays_unusable() {
    let dir = tempfile::tempdir().unwrap();
    let mcp = Arc::new(FakeMcp::new());
    let flow = flow(dir.path(), vec![false], false, Arc::clone(&mcp));

    let view = flow
        .enable("ark.plugins.test", PluginEnableRequest { install: false })
        .await
        .unwrap();

    assert_eq!(view.state, "needs_install");
    assert!(view
        .install_command
        .contains("npm install -g agent-desktop"));
    assert!(mcp.upserts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn consent_installs_then_enables() {
    let dir = tempfile::tempdir().unwrap();
    let mcp = Arc::new(FakeMcp::new());
    // detect fails, install succeeds, re-detect succeeds.
    let flow = flow(dir.path(), vec![false, true], true, Arc::clone(&mcp));

    let view = flow
        .enable("ark.plugins.test", PluginEnableRequest { install: true })
        .await
        .unwrap();

    assert_eq!(view.state, "enabled");
    assert_eq!(mcp.upserts.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn install_failure_leaves_the_plugin_unusable() {
    let dir = tempfile::tempdir().unwrap();
    let mcp = Arc::new(FakeMcp::new());
    let flow = flow(dir.path(), vec![false, false], false, Arc::clone(&mcp));

    let view = flow
        .enable("ark.plugins.test", PluginEnableRequest { install: true })
        .await
        .unwrap();

    assert_eq!(view.state, "failed");
    assert!(view.detail.contains("install failed"));
    assert!(mcp.upserts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn state_persists_across_reload_and_revalidation_downgrades() {
    let dir = tempfile::tempdir().unwrap();
    let mcp = Arc::new(FakeMcp::new());
    let boot = flow(dir.path(), vec![true], false, Arc::clone(&mcp));
    let view = boot
        .enable("ark.plugins.test", PluginEnableRequest { install: false })
        .await
        .unwrap();
    assert_eq!(view.state, "enabled");

    // A fresh flow reads the state file; loading must not probe, so the
    // state survives without consuming a detect result.
    let reloaded = flow(dir.path(), vec![true], false, Arc::clone(&mcp));
    assert_eq!(
        reloaded.status("ark.plugins.test").unwrap().state,
        "enabled"
    );

    // The binary is gone: revalidation downgrades the stale success.
    let degraded = flow(dir.path(), vec![false], false, Arc::clone(&mcp));
    degraded.revalidate().await;
    assert_eq!(
        degraded.status("ark.plugins.test").unwrap().state,
        "needs_install"
    );
}

#[tokio::test]
async fn teardown_withdraws_the_registered_server_and_the_spec() {
    let dir = tempfile::tempdir().unwrap();
    let mcp = Arc::new(FakeMcp::new());
    let flow = flow(dir.path(), vec![true], false, Arc::clone(&mcp));
    flow.enable("ark.plugins.test", PluginEnableRequest { install: false })
        .await
        .unwrap();
    assert_eq!(mcp.upserts.lock().unwrap().len(), 1);

    flow.teardown("ark.plugins.test").await.unwrap();

    assert_eq!(
        mcp.deletes.lock().unwrap().as_slice(),
        ["test-tool".to_string()],
        "an uninstalled plugin must not leave its external server registered"
    );
    assert!(flow.status("ark.plugins.test").is_none());
    assert!(flow.ids().is_empty());
}

#[tokio::test]
async fn ownership_recheck_withdraws_a_missing_installation() {
    let dir = tempfile::tempdir().unwrap();
    let mcp = Arc::new(FakeMcp::new());
    let flow = flow(dir.path(), vec![true, false], false, Arc::clone(&mcp));
    flow.enable("ark.plugins.test", PluginEnableRequest { install: false })
        .await
        .unwrap();
    flow.revalidate().await;
    assert_eq!(mcp.deletes.lock().unwrap().as_slice(), ["test-tool"]);
    assert_eq!(
        flow.status("ark.plugins.test").unwrap().state,
        "needs_install"
    );
}

#[tokio::test]
async fn ownership_teardown_does_not_restore_a_stale_enabled_state() {
    let dir = tempfile::tempdir().unwrap();
    let mcp = Arc::new(FakeMcp::new());
    let registry = flow(dir.path(), vec![true], false, Arc::clone(&mcp));
    registry
        .enable("ark.plugins.test", PluginEnableRequest { install: false })
        .await
        .unwrap();
    registry.teardown("ark.plugins.test").await.unwrap();
    let reloaded = flow(dir.path(), vec![], false, mcp);
    assert_eq!(
        reloaded.status("ark.plugins.test").unwrap().state,
        "disabled"
    );
}

#[tokio::test]
async fn ownership_teardown_is_retryable_after_storage_failure() {
    let dir = tempfile::tempdir().unwrap();
    let mcp = Arc::new(FakeMcp::new());
    let flow = flow(dir.path(), vec![true], false, mcp.clone());
    let id = "ark.plugins.test";
    flow.enable(id, PluginEnableRequest { install: false })
        .await
        .unwrap();
    *mcp.refuse_delete.lock().unwrap() = true;
    assert!(flow.teardown(id).await.is_err());
    assert!(flow.status(id).is_some());
    *mcp.refuse_delete.lock().unwrap() = false;
    flow.teardown(id).await.unwrap();
    assert!(flow.status(id).is_none());
    assert_eq!(mcp.owners.lock().unwrap().as_slice(), [id, id]);
}

#[tokio::test]
async fn ownership_repeat_detection_failure_retracts_a_previously_enabled_server() {
    let dir = tempfile::tempdir().unwrap();
    let mcp = Arc::new(FakeMcp::new());
    let flow = flow(dir.path(), vec![true, false], false, mcp.clone());
    let id = "ark.plugins.test";
    flow.enable(id, PluginEnableRequest { install: false })
        .await
        .unwrap();
    let view = flow
        .enable(id, PluginEnableRequest { install: false })
        .await
        .unwrap();
    assert_eq!(view.state, "needs_install");
    assert_eq!(mcp.deletes.lock().unwrap().as_slice(), ["test-tool"]);
}

#[tokio::test]
async fn ownership_changed_manifest_keeps_a_failed_withdrawal_inert_until_retry() {
    let dir = tempfile::tempdir().unwrap();
    let mcp = Arc::new(FakeMcp::new());
    let flow = flow(dir.path(), vec![true], false, mcp.clone());
    let id = "ark.plugins.test";
    flow.enable(id, PluginEnableRequest { install: false })
        .await
        .unwrap();
    let mut next = spec(dir.path());
    next.section.mcp_server.id = "different".into();
    *mcp.refuse_delete.lock().unwrap() = true;
    assert!(flow.sync(vec![next.clone()]).await.is_err());
    assert!(flow.enabled_servers().is_empty());
    assert!(flow
        .enable(id, PluginEnableRequest { install: false })
        .await
        .is_err());
    *mcp.refuse_delete.lock().unwrap() = false;
    flow.sync(vec![next]).await.unwrap();
    assert_eq!(flow.status(id).unwrap().state, "disabled");
    assert_eq!(flow.status(id).unwrap().mcp_server_id, "different");
    assert_eq!(mcp.deletes.lock().unwrap().as_slice(), ["test-tool"]);
}

#[tokio::test]
async fn sync_forgets_a_plugin_that_is_no_longer_served() {
    let dir = tempfile::tempdir().unwrap();
    let mcp = Arc::new(FakeMcp::new());
    let flow = flow(dir.path(), vec![true], false, Arc::clone(&mcp));
    assert_eq!(flow.ids(), vec!["ark.plugins.test".to_string()]);

    flow.sync(Vec::new()).await.unwrap();

    assert!(flow.ids().is_empty());
    assert!(flow.status("ark.plugins.test").is_none());
}

#[tokio::test]
async fn a_plugin_that_appears_later_is_enableable() {
    let dir = tempfile::tempdir().unwrap();
    let mcp = Arc::new(FakeMcp::new());
    let flow = ProvisionFlow::load(
        Vec::new(),
        Arc::new(FakeRunner {
            detect_results: Mutex::new(vec![true].into()),
            install_ok: false,
        }),
    );
    flow.attach_mcp_servers(Arc::clone(&mcp) as Arc<dyn McpServerService>);
    assert!(flow.status("ark.plugins.test").is_none());

    flow.sync(vec![spec(dir.path())]).await.unwrap();

    let view = flow
        .enable("ark.plugins.test", PluginEnableRequest { install: false })
        .await
        .unwrap();
    assert_eq!(view.state, "enabled");
}

#[test]
fn unknown_plugin_id_is_a_validation_error() {
    let dir = tempfile::tempdir().unwrap();
    let mcp = Arc::new(FakeMcp::new());
    let flow = flow(dir.path(), vec![true], false, Arc::clone(&mcp));
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(flow.enable("other.plugin", PluginEnableRequest { install: false }))
        .unwrap_err();
    assert!(err.message.contains("declares no provision section"));
}

#[test]
fn section_validation_rejects_paths_and_unknown_installers() {
    let mut section = spec(Path::new("/tmp")).section;
    section.detect.command = "/usr/bin/agent-desktop".to_string();
    assert!(section.validate().is_err());

    section = spec(Path::new("/tmp")).section;
    section.install.command = "curl".to_string();
    assert!(section.validate().is_err());

    section = spec(Path::new("/tmp")).section;
    section.mcp_server.id = "has space".to_string();
    assert!(section.validate().is_err());

    section = spec(Path::new("/tmp")).section;
    assert!(section.validate().is_ok());
}

/// `install.command` is allowlisted down to `cargo`, and `cargo` on PATH is
/// a rustup proxy: without these three it falls back to
/// `%USERPROFILE%\.rustup`, which on a machine whose toolchain lives
/// elsewhere is an interrupted install. The env is cleared before spawning,
/// so dropping them from the allowlist breaks `cargo install` outright.
#[test]
fn the_environment_allowlist_keeps_the_rustup_toolchain_resolvers() {
    for name in ["RUSTUP_HOME", "CARGO_HOME", "RUSTUP_TOOLCHAIN"] {
        assert!(
            ENV_PASSTHROUGH.contains(&name),
            "{name} must survive env_clear for cargo installs to resolve a toolchain"
        );
    }
}
