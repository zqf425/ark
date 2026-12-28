//! Lifecycle of MCP registrations contributed by running directory plugins.
//! Keep network awaits outside the synchronous locks on specs and states.

use super::{ProvisionFlow, ProvisionSpec, ProvisionState, StoredState, STATE_FILE};
use ark_common::{ArkError, Result};
use ark_contract::{McpServerEntry, McpTransportKind, PluginProvisionView};
use std::collections::BTreeSet;

impl ProvisionSpec {
    fn server_entry(&self) -> McpServerEntry {
        let server = &self.section.mcp_server;
        McpServerEntry {
            id: server.id.clone(),
            transport: McpTransportKind::Stdio,
            enabled: true,
            command: Some(server.command.clone()),
            args: server.args.clone(),
            env: Default::default(),
            url: None,
            headers: Default::default(),
            allow_tools: server.allow_tools.clone(),
        }
    }
}

impl ProvisionFlow {
    /// Withdraw stale declarations before replacing them with the running
    /// `specs: Vec<ProvisionSpec>`. Returns `Result<()>`, retaining failed
    /// withdrawals for a later retry.
    pub async fn sync(&self, specs: Vec<ProvisionSpec>) -> Result<()> {
        let _guard = self.gate.lock().await;
        let stale: Vec<_> = self
            .lock_specs()
            .values()
            .filter(|old| {
                self.withdrawing(&old.plugin_id)
                    || !specs
                        .iter()
                        .any(|new| old.plugin_id == new.plugin_id && old.section == new.section)
            })
            .cloned()
            .collect();
        let mut failure = None;
        for spec in stale {
            if let Err(err) = self.teardown_locked(&spec).await {
                failure.get_or_insert(err);
            }
        }
        if let Some(err) = failure {
            return Err(err);
        }
        self.seed(specs);
        Ok(())
    }

    pub(in crate::service) fn seed(&self, specs: Vec<ProvisionSpec>) {
        let mut current = self.lock_specs();
        let mut states = self.lock_states();
        let wanted: BTreeSet<String> = specs.iter().map(|spec| spec.plugin_id.clone()).collect();
        current.retain(|id, _| wanted.contains(id));
        states.retain(|id, _| wanted.contains(id));
        for spec in specs {
            if !states.contains_key(&spec.plugin_id) {
                states.insert(spec.plugin_id.clone(), StoredState::load(&spec.plugin_dir));
            }
            current.insert(spec.plugin_id.clone(), spec);
        }
    }

    /// Withdraw everything one plugin registered outside its own directory.
    ///
    /// Without this an uninstall would leave the declared external MCP server
    /// registered, and its tools would keep answering for a plugin that is gone.
    pub async fn teardown(&self, plugin_id: &str) -> Result<()> {
        let _guard = self.gate.lock().await;
        let Some(spec) = self.spec_of(plugin_id) else {
            return Ok(());
        };
        self.teardown_locked(&spec).await
    }

    async fn teardown_locked(&self, spec: &ProvisionSpec) -> Result<()> {
        if let Err(err) = self.remove_registration(spec).await {
            return Err(self.withdrawal_failed(spec, err));
        }
        self.lock_specs().remove(&spec.plugin_id);
        self.lock_states().remove(&spec.plugin_id);
        Ok(())
    }

    fn withdrawal_failed(&self, spec: &ProvisionSpec, error: ArkError) -> ArkError {
        self.persist(
            spec,
            &StoredState {
                state: ProvisionState::Withdrawing,
                detail: error.message.clone(),
            },
        );
        error
    }

    async fn remove_registration(&self, spec: &ProvisionSpec) -> Result<()> {
        self.withdraw(spec).await?;
        if spec.plugin_dir.join(STATE_FILE).is_file() {
            StoredState::default().save(&spec.plugin_dir)?;
        }
        Ok(())
    }

    pub(super) async fn withdraw(&self, spec: &ProvisionSpec) -> Result<()> {
        let Some(service) = self.mcp_servers.get() else {
            // During startup the registry reconciles the entire verified set
            // before connecting any persisted plugin server.
            return Ok(());
        };
        let id = &spec.section.mcp_server.id;
        match service.delete_for_plugin(&spec.plugin_id, id).await {
            Ok(_) => Ok(()),
            // A matching legacy/manual name proves no registration belongs to
            // this plugin. Leave it intact without trapping the plugin forever.
            Err(err) if err.detail.as_deref() == Some("mcp_server_owner_conflict") => Ok(()),
            Err(err) => Err(ArkError::store(format!(
                "cannot withdraw mcp server {id}: {}",
                err.message
            ))
            .with_detail("plugin_mcp_server_withdraw_failed")),
        }
    }

    pub(in crate::service) fn enabled_servers(&self) -> Vec<(String, McpServerEntry)> {
        let specs = self.lock_specs();
        let states = self.lock_states();
        specs
            .iter()
            .filter(|(id, _)| {
                states
                    .get(*id)
                    .is_some_and(|s| s.state == ProvisionState::Enabled)
            })
            .map(|(id, spec)| (id.clone(), spec.server_entry()))
            .collect()
    }

    /// Upsert the declared external MCP server; success enables the plugin.
    pub(super) async fn register(&self, spec: &ProvisionSpec) -> Result<PluginProvisionView> {
        let Some(service) = self.mcp_servers.get() else {
            let state = StoredState {
                state: ProvisionState::Failed,
                detail: "mcp server registry is not attached in this build".to_string(),
            };
            self.persist(spec, &state);
            return Ok(self.view(spec, state));
        };
        match service
            .upsert_for_plugin(&spec.plugin_id, spec.server_entry())
            .await
            .and_then(|response| {
                let id = &spec.section.mcp_server.id;
                let server = response
                    .servers
                    .into_iter()
                    .find(|server| server.id == *id)
                    .ok_or_else(|| ArkError::store(format!("missing MCP registration for {id}")))?;
                // A healthy server may legitimately publish zero tools.
                if server.enabled && server.connected && server.last_error.is_none() {
                    return Ok(());
                }
                Err(ArkError::store(server.last_error.unwrap_or_else(|| {
                    format!("MCP server {id} did not connect")
                })))
            }) {
            Ok(()) => {
                let state = StoredState {
                    state: ProvisionState::Enabled,
                    detail: String::new(),
                };
                self.persist(spec, &state);
                Ok(self.view(spec, state))
            }
            Err(err) => {
                // Persistence may have succeeded before tool publication failed.
                // A different owner's row is protected by delete_for_plugin.
                if self.is_enabled(&spec.plugin_id)
                    || err.detail.as_deref() != Some("mcp_server_owner_conflict")
                {
                    self.withdraw(spec)
                        .await
                        .map_err(|err| self.withdrawal_failed(spec, err))?;
                }
                let state = StoredState {
                    state: ProvisionState::Failed,
                    detail: format!("mcp registration failed: {}", err.message),
                };
                self.persist(spec, &state);
                Ok(self.view(spec, state))
            }
        }
    }
}
