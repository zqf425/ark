//! Project the runtime report from current registrations and bounded diagnostics.

use super::{InMemoryHookAudit, PluginHost, PluginHostReport, PluginRegistry};
use crate::service::hook_audit::HookAuditRecord;
use ark_contract::{PluginDiagnosticView, PluginEntry};
use std::sync::Arc;

impl PluginHost {
    /// Build the `PluginHostReport` for `GET /v1/runtime/plugins` without arguments.
    ///
    /// Contributions are read from the handles the plugin still owns, so an
    /// unloaded plugin cannot appear here with a stale page or tool.
    pub fn host_report(&self) -> PluginHostReport {
        let registry = self.lock();
        let plugins = registry
            .loaded_ids()
            .into_iter()
            .filter_map(|id| self.entry(&registry, &id))
            .collect();
        drop(registry);
        let report = self.report();
        PluginHostReport {
            plugins,
            failed: report.failed,
            skipped: report.skipped,
            diagnostics: self
                .diagnostics
                .records()
                .into_iter()
                .map(|record| PluginDiagnosticView {
                    kind: record.kind,
                    plugin_id: record.plugin_id,
                    version: record.version,
                    detail: record.detail,
                })
                .collect(),
            http_denials: self.http_denials(),
            hook_audit: self
                .hook_audit
                .records()
                .into_iter()
                .map(hook_audit_view)
                .collect(),
            disabled: self.disabled_ids(),
        }
    }

    /// Return the host's `Arc<InMemoryHookAudit>` without arguments. A plugin can read
    /// its own decisions on the wire report, never write the audit log.
    pub fn hook_audit_sink(&self) -> Arc<InMemoryHookAudit> {
        Arc::clone(&self.hook_audit)
    }

    /// Refused outbound requests, newest last.
    ///
    /// Only denials are exported: successful spans are ordinary telemetry and
    /// would bury the one record an operator actually needs.
    fn http_denials(&self) -> Vec<PluginDiagnosticView> {
        self.http_diagnostics
            .records()
            .into_iter()
            .filter(|record| record.kind == "http_denied")
            .map(|record| PluginDiagnosticView {
                kind: record.kind,
                plugin_id: record.plugin_id,
                version: String::new(),
                detail: match record.reason {
                    Some(reason) => format!(
                        "{} {}: {}",
                        reason.as_str(),
                        record.redacted_url,
                        record.detail.unwrap_or_default()
                    ),
                    None => record.detail.unwrap_or_default(),
                },
            })
            .collect()
    }

    /// One report row, or `None` when the manifest vanished from the registry.
    fn entry(&self, registry: &PluginRegistry, plugin_id: &str) -> Option<PluginEntry> {
        let manifest = registry.manifest(plugin_id)?;
        let registration = registry.registration(plugin_id);
        Some(PluginEntry {
            id: manifest.id.clone(),
            version: manifest.version.to_string(),
            kind: manifest.kind.as_str().to_string(),
            capabilities: manifest.capabilities.clone(),
            pages: registration.map(|r| r.page_ids()).unwrap_or_default(),
            panels: registration.map(|r| r.panel_ids()).unwrap_or_default(),
            tools: self.published_tools(&manifest.id),
            // The declared request, not the grant: a user reads here what the
            // plugin asked for (requirements/plugin-hook-bus.md, 权限与安全).
            hook_points: manifest.hook_points(),
            provision: self.provision.status(&manifest.id),
        })
    }

    /// Qualified tool names the bus actually serves for `plugin_id`.
    fn published_tools(&self, plugin_id: &str) -> Vec<String> {
        let Some(mcp) = self.mcp.as_ref() else {
            return Vec::new();
        };
        mcp.catalog()
            .tools
            .into_iter()
            .filter(|spec| spec.plugin_id == plugin_id)
            .map(|spec| ark_mcp::qualify(&spec.plugin_id, &spec.tool))
            .collect()
    }
}

/// Fold one audit record into its wire view.
fn hook_audit_view(record: HookAuditRecord) -> ark_contract::HookAuditView {
    ark_contract::HookAuditView {
        kind: record.kind,
        plugin_id: record.plugin_id,
        hook_point: record.hook_point,
        decision: record.decision,
        detail: record.detail,
        duration_ms: record.duration_ms,
    }
}
