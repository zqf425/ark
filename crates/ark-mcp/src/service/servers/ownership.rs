//! Host-issued ownership is internal to the registry. The HTTP DTO cannot
//! assign an owner or turn a manual edit into plugin authorization.

use super::{server_entry, McpServerEntry, McpServerListResponse, McpServerRegistry, State};
use crate::domain::namespace::validate_plugin_id;
use ark_common::{ArkError, Result};
use std::collections::BTreeSet;

impl State {
    pub(super) fn require_owner(&self, id: &str, requested: Option<&str>) -> Result<()> {
        if self.owners.get(id).map(String::as_str) != requested {
            return Err(
                ArkError::conflict(format!("MCP server {id} belongs to another owner"))
                    .with_detail("mcp_server_owner_conflict"),
            );
        }
        Ok(())
    }
}

impl McpServerRegistry {
    /// Create or update a registration for a host-issued `plugin_id: &str`.
    /// Accepts an `entry: McpServerEntry` and returns a redacted
    /// `Result<McpServerListResponse>`. Unowned legacy entries cannot be claimed.
    pub fn upsert_for_plugin(
        &self,
        plugin_id: &str,
        entry: McpServerEntry,
    ) -> Result<McpServerListResponse> {
        validate_plugin_id(plugin_id)?;
        self.upsert_as(Some(plugin_id), entry)
    }

    /// Withdraw a registration by host-issued `plugin_id: &str` and server
    /// `id: &str`. Returns `Result<McpServerListResponse>`; retries are idempotent.
    pub fn delete_for_plugin(&self, plugin_id: &str, id: &str) -> Result<McpServerListResponse> {
        validate_plugin_id(plugin_id)?;
        server_entry::validate_id(id)?;
        self.delete_as(Some(plugin_id), id)
    }

    /// Reconcile persisted registrations before startup discovery. The host
    /// passes `desired: &[(String, McpServerEntry)]` from enabled plugins that
    /// passed detection. Returns `Result<()>` without creating or claiming rows.
    pub fn reconcile_plugin_servers(&self, desired: &[(String, McpServerEntry)]) -> Result<()> {
        let desired: Vec<_> = desired
            .iter()
            .filter_map(|(owner, entry)| {
                server_entry::normalize(entry.clone())
                    .ok()
                    .map(|entry| (owner, entry))
            })
            .collect();
        let mut state = self.lock()?;
        let stale: BTreeSet<_> = state
            .entries
            .iter()
            .filter_map(|entry| {
                let owner = state.owners.get(&entry.id)?;
                let valid = desired
                    .iter()
                    .any(|(id, spec)| *id == owner && spec == entry);
                (!valid).then(|| entry.id.clone())
            })
            .collect();
        if !stale.is_empty() {
            let mut next = state.entries.clone();
            let mut owners = state.owners.clone();
            next.retain(|entry| !stale.contains(&entry.id));
            owners.retain(|id, _| !stale.contains(id));
            // Revoke before writing: a storage failure must not extend an expired grant.
            for id in &stale {
                state.pending.insert(id.clone());
                state.runtime.remove(id);
                self.withdraw(id);
            }
            self.store.save(&state, &next, &owners)?;
            state.entries = next;
            state.owners = owners;
        }
        state.pending.clear();
        Ok(())
    }
}
