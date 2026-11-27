//! Host-side plugin loader: the one place that turns a directory into a running
//! set of plugins (design 7.7.3).
//!
//! Three policies meet here, in this order:
//!
//! 1. [`scan`] reads `<root>/<plugin_id>/plugin.json` and validates each file.
//!    A broken file is a diagnostic, never a startup failure.
//! 2. [`plan_local_load`] partitions the survivors into a dependency order plus
//!    explained drops, so a cycle or a missing service takes down only the
//!    plugins that depend on it.
//! 3. [`PluginRegistry::load`] binds identity and runs `register`. A failing
//!    `register` skips that plugin and its dependents.
//!
//! Egress rights are declared *before* any plugin code runs and revoked for
//! every plugin that did not start, so a failed plugin cannot keep a live
//! allowlist entry behind.

use crate::domain::isolation::{plan_local_load, PluginDrop};
use crate::domain::manifest::PluginManifest;
use crate::service::context::HostHandles;
use crate::service::directory::{
    scan, DirectoryPlugin, ScannedPlugin, DISABLED_MARKER, MANIFEST_FILE,
};
use crate::service::hook_audit::{HookAuditRecord, InMemoryHookAudit};
use crate::service::plugin::Plugin;
use crate::service::provision::{OsCommandRunner, ProvisionFlow, ProvisionSpec};
use crate::service::registry::{
    LoadReport, MemoryPluginDiagnostics, PluginDiagnostic, PluginDiagnosticSink, PluginRegistry,
};
use ark_common::{ArkError, Result};
use ark_contract::{
    PluginDiagnosticView, PluginEnableRequest, PluginEntry, PluginHostReport, PluginProvisionView,
};
use ark_http::{HttpBus, InMemoryDiagnosticSink};
use ark_mcp::McpBus;
use ark_ports::{HttpCapability, McpServerService};
use async_trait::async_trait;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// A loaded plugin host: the registry plus everything needed to report on it.
pub struct PluginHost {
    registry: Mutex<PluginRegistry>,
    diagnostics: Arc<MemoryPluginDiagnostics>,
    http_diagnostics: Arc<InMemoryDiagnosticSink>,
    /// Bounded ring for hook decisions (requirements/plugin-hook-bus.md).
    /// Owned here so the P2 broker multiplexer can write without rewiring;
    /// until then it stays empty and the report field is an empty list.
    hook_audit: Arc<InMemoryHookAudit>,
    http: Arc<HttpBus>,
    mcp: Option<Arc<McpBus>>,
    /// Declarative enable flows (requirements/plugin-provisioning.md). `None`
    /// when no loaded plugin declares a `provision` section.
    provision: Option<ProvisionFlow>,
    report: LoadReport,
    root: PathBuf,
    /// Plugins installed or reloaded at runtime, by id.
    ///
    /// The registry only keeps `PluginRecord` (manifest + registration), so
    /// without this map there is no object to re-`register` on reload and no way
    /// to know a directory id is still backed by a live plugin.
    runtime: Mutex<BTreeMap<String, Arc<dyn Plugin>>>,
}

impl std::fmt::Debug for PluginHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginHost")
            .field("root", &self.root)
            .field("loaded", &self.report.loaded)
            .field("failed", &self.report.failed)
            .field("skipped", &self.report.skipped)
            .finish_non_exhaustive()
    }
}

/// Bounded audit retention: enough to answer "why was this refused" for a
/// support session, small enough that a chatty plugin cannot grow the process.
const HOOK_AUDIT_CAPACITY: usize = 128;

/// Load every plugin under `root`.
///
/// `http` is the same bus the plugins receive; it is a separate argument because
/// egress registration is host-only and must stay unreachable from a plugin.
pub fn load_host(
    root: &Path,
    handles: HostHandles,
    http: Arc<HttpBus>,
    http_diagnostics: Arc<InMemoryDiagnosticSink>,
) -> Result<PluginHost> {
    let (mut scanned, scan_diagnostics) = scan(root);
    let diagnostics_sink = Arc::new(MemoryPluginDiagnostics::new());
    for record in &scan_diagnostics {
        diagnostics_sink.record(record.clone());
    }

    // A directory plugin is declarative: it has no code to receive a hook
    // callback, so a `hooks` section cannot be honoured and the plugin is
    // skipped before planning (fail closed, requirements/plugin-hook-bus.md).
    // Removing it here also drops its dependents for the ordinary
    // missing-dependency reason instead of leaving a phantom in the topology.
    let version_of = |item: &ScannedPlugin| item.manifest.version.to_string();
    scanned.retain(|item| {
        if item.manifest.hooks.is_some() {
            diagnostics_sink.record(PluginDiagnostic::new(
                "plugin_skipped",
                &item.manifest.id,
                &version_of(item),
                "directory plugins cannot declare hooks; the section is reserved                  for builtin plugins",
            ));
            false
        } else {
            true
        }
    });

    let versions = versions_by_id(&scanned);
    let plan = plan_local_load(&manifests(&scanned))?;
    for dropped in &plan.dropped {
        diagnostics_sink.record(drop_diagnostic(dropped, &versions));
    }

    let by_id: BTreeMap<&str, &ScannedPlugin> = scanned
        .iter()
        .map(|item| (item.manifest.id.as_str(), item))
        .collect();
    let ready: Vec<&ScannedPlugin> = plan
        .ready
        .iter()
        .filter_map(|id| by_id.get(id.as_str()).copied())
        .collect();

    // Declare egress before `register` can make a call.
    for item in &ready {
        http.register_plugin(
            &item.manifest.id,
            &item.manifest.version.to_string(),
            &item.manifest.http.allow,
        )?;
    }

    let plugins: Vec<Arc<dyn Plugin>> = ready
        .iter()
        .map(|item| {
            let capability: Arc<dyn HttpCapability> = Arc::clone(&http) as _;
            Arc::new(DirectoryPlugin::new(item, capability)) as Arc<dyn Plugin>
        })
        .collect();
    // Remember which object backs each id so a later reload can re-register the
    // same kind of plugin, and so uninstall knows the directory is live.
    let mut loaded_plugins: BTreeMap<String, Arc<dyn Plugin>> = BTreeMap::new();
    for plugin in &plugins {
        loaded_plugins.insert(plugin.manifest().id.clone(), Arc::clone(plugin));
    }

    // The registry owns the handles; runtime registration goes through it.
    let mut registry = PluginRegistry::new(handles, diagnostics_sink.clone());
    let report = registry.load(&plugins)?;

    // Fail closed: a plugin that did not start keeps no egress rights.
    for plugin_id in report.failed.iter().chain(report.skipped.iter()) {
        http.unregister_plugin(plugin_id);
    }

    // Collect declarative enable flows (requirements/plugin-provisioning.md).
    // Only plugins that actually started are enableable: a skipped or failed
    // plugin contributes no spec, so its manifest section stays inert.
    let provision_specs: Vec<ProvisionSpec> = ready
        .iter()
        .filter_map(|item| {
            item.declarations
                .provision
                .as_ref()
                .map(|section| ProvisionSpec {
                    plugin_id: item.manifest.id.clone(),
                    plugin_dir: item.directory.clone(),
                    section: section.clone(),
                })
        })
        .collect();
    let provision = if provision_specs.is_empty() {
        None
    } else {
        Some(ProvisionFlow::load(
            provision_specs,
            Arc::new(OsCommandRunner),
        ))
    };

    Ok(PluginHost {
        registry: Mutex::new(registry),
        diagnostics: diagnostics_sink,
        http_diagnostics,
        hook_audit: Arc::new(InMemoryHookAudit::new(HOOK_AUDIT_CAPACITY)),
        http,
        mcp: None,
        provision,
        report,
        root: root.to_path_buf(),
        runtime: Mutex::new(loaded_plugins),
    })
}

/// Reject a source path that is not an existing absolute directory.
///
/// Absolute only: a relative path would resolve against the *daemon's* working
/// directory, which is not where the user picked it, so a typo would silently
/// install a different directory or fail for a confusing reason.
fn absolute_existing_dir(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(ArkError::validation(format!(
            "plugin source must be an absolute path: {}",
            path.display()
        ))
        .with_detail("plugin_source_not_absolute"));
    }
    if !path.is_dir() {
        return Err(ArkError::validation(format!(
            "plugin source is not a directory: {}",
            path.display()
        ))
        .with_detail("plugin_source_not_directory"));
    }
    Ok(path.to_path_buf())
}

/// Reject a plugin id that could escape the plugin root when joined.
fn validate_plugin_dir(plugin_id: &str) -> Result<&str> {
    crate::domain::validate_plugin_id(plugin_id)?;
    Ok(plugin_id)
}

/// Directory-name form of a plugin path.
fn plugin_id_of(directory: &Path) -> String {
    directory
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Recursively copy `source` into `destination`.
///
/// Symlinks are copied as their targets' contents rather than recreated: a
/// plugin directory that links outside itself would otherwise make the install
/// depend on that outside path. Depth is bounded by the filesystem, and the
/// plugin sources are small manifests plus optional assets.
fn copy_dir(source: &Path, destination: &Path) -> Result<()> {
    std::fs::create_dir_all(destination).map_err(|err| {
        ArkError::store(format!("cannot create {}: {err}", destination.display()))
            .with_detail("plugin_copy_failed")
    })?;
    let entries = std::fs::read_dir(source).map_err(|err| {
        ArkError::store(format!("cannot read {}: {err}", source.display()))
            .with_detail("plugin_copy_failed")
    })?;
    for entry in entries.flatten() {
        let from = entry.path();
        let to = destination.join(entry.file_name());
        let file_type = entry.file_type().map_err(|err| {
            ArkError::store(format!("cannot stat {}: {err}", from.display()))
                .with_detail("plugin_copy_failed")
        })?;
        if file_type.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            std::fs::copy(&from, &to).map_err(|err| {
                ArkError::store(format!(
                    "cannot copy {} to {}: {err}",
                    from.display(),
                    to.display()
                ))
                .with_detail("plugin_copy_failed")
            })?;
        }
    }
    Ok(())
}
fn manifests(scanned: &[ScannedPlugin]) -> Vec<PluginManifest> {
    scanned.iter().map(|item| item.manifest.clone()).collect()
}

fn versions_by_id(scanned: &[ScannedPlugin]) -> BTreeMap<String, String> {
    scanned
        .iter()
        .map(|item| (item.manifest.id.clone(), item.manifest.version.to_string()))
        .collect()
}

impl PluginHost {
    /// Attach the MCP bus, so the report lists the tools actually published.
    pub fn with_mcp_bus(mut self, mcp: Arc<McpBus>) -> Self {
        self.mcp = Some(mcp);
        self
    }

    /// Attach the external MCP server registry the provision flow registers
    /// into (requirements/plugin-provisioning.md). Composition-root wiring
    /// only; never reachable from a plugin.
    pub fn attach_mcp_servers(&self, service: Arc<dyn McpServerService>) {
        if let Some(flow) = self.provision.as_ref() {
            flow.attach_mcp_servers(service);
        }
    }

    /// Where plugins were read from.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The startup outcome, for the boot log.
    pub fn report(&self) -> &LoadReport {
        &self.report
    }

    /// Startup diagnostics recorded so far, in load order.
    pub fn diagnostics(&self) -> Vec<PluginDiagnostic> {
        self.diagnostics.records()
    }

    /// Unload one plugin now: pages, panels, tools and egress all go away.
    pub fn unload(&self, plugin_id: &str) -> bool {
        let removed = self.lock().unload(plugin_id);
        if removed {
            self.http.unregister_plugin(plugin_id);
        }
        removed
    }

    /// Install a plugin directory that already exists on this machine.
    ///
    /// The source is **copied** to `<root>/<id>`, never moved or symlinked: the
    /// source is usually the user's own working copy, and a symlink would make
    /// the plugin root depend on an external path staying alive.
    ///
    /// No integrity check is performed (requirements/plugin-installation.md §5):
    /// the caller is trusted to point at a directory the user chose. What *is*
    /// enforced is everything the loader already enforces — the manifest must
    /// parse and validate, and the directory name must equal the manifest id,
    /// because the directory name is the plugin's file root.
    pub fn install(&self, source_path: &Path) -> Result<()> {
        let source = absolute_existing_dir(source_path)?;
        // Read before copying: a directory without a valid manifest must not
        // leave a half-installed folder behind.
        let manifest_path = source.join(MANIFEST_FILE);
        let raw = std::fs::read_to_string(&manifest_path).map_err(|err| {
            ArkError::validation(format!("cannot read {}: {err}", manifest_path.display()))
                .with_detail("plugin_manifest_unreadable")
        })?;
        let declarations: crate::domain::DirectoryManifest =
            serde_json::from_str(&raw).map_err(|err| {
                ArkError::validation(format!("plugin.json is not valid JSON: {err}"))
                    .with_detail("plugin_manifest_invalid")
            })?;
        let manifest = declarations.to_manifest()?;
        manifest.validate()?;

        let destination = self.root.join(&manifest.id);
        if destination.exists() {
            return Err(ArkError::conflict(format!(
                "plugin {} is already installed; uninstall it or use reload",
                manifest.id
            ))
            .with_detail("plugin_already_installed"));
        }
        if self.lock().is_loaded(&manifest.id) {
            return Err(
                ArkError::conflict(format!("plugin {} is already loaded", manifest.id))
                    .with_detail("plugin_already_loaded"),
            );
        }

        copy_dir(&source, &destination)?;
        match self.register_scanned(&destination) {
            Ok(()) => {
                self.http.register_plugin(
                    &manifest.id,
                    &manifest.version.to_string(),
                    &manifest.http.allow,
                )?;
                Ok(())
            }
            Err(err) => {
                // Roll back the copy: a plugin that cannot start must not leave
                // a directory that the next boot would retry forever.
                let _ = std::fs::remove_dir_all(&destination);
                Err(err)
            }
        }
    }

    /// Remove a plugin: unregister it, withdraw egress, delete its directory.
    ///
    /// Deletion failure is reported, not swallowed. The registration is already
    /// gone at that point, so the plugin is inactive either way; what a failed
    /// delete costs is that the next boot will scan the directory again.
    pub fn uninstall(&self, plugin_id: &str) -> Result<()> {
        let directory = self.root.join(validate_plugin_dir(plugin_id)?);
        if !directory.is_dir() {
            return Err(ArkError::not_found(format!(
                "plugin {plugin_id} is not installed"
            )));
        }
        self.unload(plugin_id);
        self.forget_runtime(plugin_id);
        std::fs::remove_dir_all(&directory).map_err(|err| {
            ArkError::store(format!(
                "plugin {plugin_id} was unloaded but its directory could not be removed: {err}"
            ))
            .with_detail("plugin_dir_remove_failed")
        })?;
        Ok(())
    }

    /// Suspend a plugin without deleting it.
    ///
    /// Writes the [`DISABLED_MARKER`] and unloads, so the next boot skips the
    /// directory instead of trying to start it.
    pub fn deactivate(&self, plugin_id: &str) -> Result<()> {
        let directory = self.root.join(validate_plugin_dir(plugin_id)?);
        if !directory.is_dir() {
            return Err(ArkError::not_found(format!(
                "plugin {plugin_id} is not installed"
            )));
        }
        std::fs::write(directory.join(DISABLED_MARKER), b"").map_err(|err| {
            ArkError::store(format!("cannot write {DISABLED_MARKER}: {err}"))
                .with_detail("plugin_marker_write_failed")
        })?;
        self.unload(plugin_id);
        self.forget_runtime(plugin_id);
        Ok(())
    }

    /// Re-enable a suspended plugin and load it now.
    pub fn activate(&self, plugin_id: &str) -> Result<()> {
        let directory = self.root.join(validate_plugin_dir(plugin_id)?);
        if !directory.is_dir() {
            return Err(ArkError::not_found(format!(
                "plugin {plugin_id} is not installed"
            )));
        }
        let marker = directory.join(DISABLED_MARKER);
        if marker.is_file() {
            std::fs::remove_file(&marker).map_err(|err| {
                ArkError::store(format!("cannot remove {DISABLED_MARKER}: {err}"))
                    .with_detail("plugin_marker_remove_failed")
            })?;
        }
        self.register_scanned(&directory)
    }

    /// Re-read one plugin directory and register it again.
    ///
    /// Used after editing a manifest on disk. The old registration is dropped
    /// first, so a plugin that fails to reload ends up unloaded rather than
    /// running with stale contributions.
    pub fn reload(&self, plugin_id: &str) -> Result<()> {
        let directory = self.root.join(validate_plugin_dir(plugin_id)?);
        if !directory.is_dir() {
            return Err(ArkError::not_found(format!(
                "plugin {plugin_id} is not installed"
            )));
        }
        if directory.join(DISABLED_MARKER).is_file() {
            return Err(ArkError::conflict(format!(
                "plugin {plugin_id} is disabled; activate it instead"
            ))
            .with_detail("plugin_disabled"));
        }
        self.unload(plugin_id);
        self.forget_runtime(plugin_id);
        self.register_scanned(&directory)
    }

    /// Ids of plugins currently suspended by [`DISABLED_MARKER`].
    pub fn disabled_ids(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let mut ids: Vec<String> = entries
            .flatten()
            .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
            .filter(|entry| entry.path().join(DISABLED_MARKER).is_file())
            .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
            .collect();
        ids.sort();
        ids
    }

    /// Read one directory and register it, remembering the plugin object.
    fn register_scanned(&self, directory: &Path) -> Result<()> {
        let (scanned, diagnostics) = crate::service::directory::scan(&self.root);
        let Some(item) = scanned
            .iter()
            .find(|item| item.directory == directory)
            .cloned()
        else {
            let wanted = plugin_id_of(directory);
            let detail = diagnostics
                .into_iter()
                .find(|diagnostic| diagnostic.plugin_id == wanted)
                .map(|diagnostic| diagnostic.detail)
                .unwrap_or_else(|| "plugin directory could not be read".to_string());
            return Err(ArkError::validation(detail).with_detail("plugin_manifest_invalid"));
        };
        let capability: Arc<dyn HttpCapability> = Arc::clone(&self.http) as _;
        let plugin: Arc<dyn Plugin> = Arc::new(DirectoryPlugin::new(&item, capability));
        self.lock().register_one(&plugin)?;
        if let Ok(mut map) = self.runtime.lock() {
            map.insert(item.manifest.id.clone(), plugin);
        }
        self.http.register_plugin(
            &item.manifest.id,
            &item.manifest.version.to_string(),
            &item.manifest.http.allow,
        )?;
        Ok(())
    }

    /// Drop the remembered plugin object for an id.
    fn forget_runtime(&self, plugin_id: &str) {
        if let Ok(mut map) = self.runtime.lock() {
            map.remove(plugin_id);
        }
    }
    /// `GET /v1/runtime/plugins`.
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
        PluginHostReport {
            plugins,
            failed: self.report.failed.clone(),
            skipped: self.report.skipped.clone(),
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

    /// The audit sink the hook broker writes into. Host-only: a plugin can read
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
            provision: self
                .provision
                .as_ref()
                .and_then(|flow| flow.status(&manifest.id)),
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

    fn lock(&self) -> MutexGuard<'_, PluginRegistry> {
        self.registry.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[async_trait]
impl ark_ports::PluginHostService for PluginHost {
    fn report(&self) -> PluginHostReport {
        self.host_report()
    }

    fn provision_status(&self, plugin_id: &str) -> Result<PluginProvisionView> {
        self.provision
            .as_ref()
            .and_then(|flow| flow.status(plugin_id))
            .ok_or_else(|| {
                ArkError::validation(format!("plugin {plugin_id} declares no provision section"))
            })
    }

    async fn enable(
        &self,
        plugin_id: &str,
        request: PluginEnableRequest,
    ) -> Result<PluginProvisionView> {
        let Some(flow) = self.provision.as_ref() else {
            return Err(ArkError::validation(format!(
                "plugin {plugin_id} declares no provision section"
            )));
        };
        flow.enable(plugin_id, request).await
    }

    // The five install operations answer with the whole report rather than one
    // entry: installing can change the topology (a new plugin may satisfy a
    // previously skipped dependency), and only the full report can say that.
    fn install(&self, source_path: &std::path::Path) -> Result<PluginHostReport> {
        PluginHost::install(self, source_path)?;
        Ok(self.host_report())
    }

    fn uninstall(&self, plugin_id: &str) -> Result<PluginHostReport> {
        PluginHost::uninstall(self, plugin_id)?;
        Ok(self.host_report())
    }

    fn reload(&self, plugin_id: &str) -> Result<PluginHostReport> {
        PluginHost::reload(self, plugin_id)?;
        Ok(self.host_report())
    }

    fn deactivate(&self, plugin_id: &str) -> Result<PluginHostReport> {
        PluginHost::deactivate(self, plugin_id)?;
        Ok(self.host_report())
    }

    fn activate(&self, plugin_id: &str) -> Result<PluginHostReport> {
        PluginHost::activate(self, plugin_id)?;
        Ok(self.host_report())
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

fn drop_diagnostic(dropped: &PluginDrop, versions: &BTreeMap<String, String>) -> PluginDiagnostic {
    PluginDiagnostic::new(
        &dropped.code,
        &dropped.plugin_id,
        versions
            .get(&dropped.plugin_id)
            .map(String::as_str)
            .unwrap_or_default(),
        dropped.detail.clone(),
    )
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "host/install_tests.rs"]
mod install_tests;
