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
//!
//! ## Runtime changes re-derive, they do not patch
//!
//! Install, uninstall, reload, activate and deactivate all end in
//! [`PluginHost::refresh`], which re-reads the root, re-plans the topology and
//! makes the running set match it. That is what keeps the report honest: a
//! plugin whose dependency was uninstalled is withdrawn, and one that was
//! skipped because a dependency was missing starts once that dependency arrives.

use crate::domain::directory::{DirectoryManifest, ProvisionSection};
use crate::domain::isolation::{plan_local_load, PluginDrop};
use crate::domain::manifest::PluginManifest;
use crate::service::builtin::{verify_declaration, BuiltinPlugins};
use crate::service::context::HostHandles;
use crate::service::directory::{
    read_one, scan, scan_with_disabled, DirectoryPlugin, ScannedPlugin, DISABLED_MARKER,
    MANIFEST_FILE,
};
use crate::service::hook_audit::{HookAuditRecord, InMemoryHookAudit};
use crate::service::isolation::ScopedHttp;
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
use std::collections::{BTreeMap, BTreeSet};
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
    /// Declarative enable flows (requirements/plugin-provisioning.md). Kept in
    /// sync with the plugins that actually started.
    provision: ProvisionFlow,
    report: Mutex<LoadReport>,
    root: PathBuf,
    /// `provision` declarations of the plugins that are running, by id.
    ///
    /// Kept apart from the registry because the report and the provision flow
    /// both need to know what a *running* plugin declared, and a plugin that
    /// did not start must contribute nothing.
    declarations: Mutex<BTreeMap<String, Option<ProvisionSection>>>,
    /// Implementations the composition root compiled in, by plugin id.
    builtins: BuiltinPlugins,
}

impl std::fmt::Debug for PluginHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let report = self.report();
        f.debug_struct("PluginHost")
            .field("root", &self.root)
            .field("loaded", &report.loaded)
            .field("failed", &report.failed)
            .field("skipped", &report.skipped)
            .finish_non_exhaustive()
    }
}

/// Bounded audit retention: enough to answer "why was this refused" for a
/// support session, small enough that a chatty plugin cannot grow the process.
const HOOK_AUDIT_CAPACITY: usize = 128;

/// Copy budget for one install. A source directory is a manifest plus optional
/// assets; anything larger is a mistake (or a `node_modules` tree) and would
/// block the daemon while it is copied.
const INSTALL_MAX_ENTRIES: usize = 20_000;
const INSTALL_MAX_BYTES: u64 = 128 * 1024 * 1024;

/// Load every plugin under `root`.
///
/// `http` is the same bus the plugins receive; it is a separate argument because
/// egress registration is host-only and must stay unreachable from a plugin.
pub fn load_host(
    root: &Path,
    handles: HostHandles,
    http: Arc<HttpBus>,
    http_diagnostics: Arc<InMemoryDiagnosticSink>,
    builtins: BuiltinPlugins,
) -> Result<PluginHost> {
    let (scanned, scan_diagnostics) = scan(root);
    let diagnostics_sink = Arc::new(MemoryPluginDiagnostics::new());
    for record in &scan_diagnostics {
        diagnostics_sink.record(record.clone());
    }

    // A directory plugin is declarative: it has no code to receive a hook
    // callback, so a `hooks` section cannot be honoured and the plugin is
    // dropped before planning (fail closed, requirements/plugin-hook-bus.md).
    // A builtin implementation is instantiated here for the same reason: one
    // that cannot be built must not leave a phantom in the topology.
    let (scanned, instances) = instantiate_all(scanned, &builtins, &http, &diagnostics_sink);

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

    let mut instances = instances;
    let mut declarations: BTreeMap<String, Option<ProvisionSection>> = BTreeMap::new();
    let mut plugins: Vec<Arc<dyn Plugin>> = Vec::with_capacity(ready.len());
    for item in &ready {
        let Some(plugin) = instances.remove(&item.manifest.id) else {
            continue;
        };
        declarations.insert(
            item.manifest.id.clone(),
            item.declarations.provision.clone(),
        );
        plugins.push(plugin);
    }

    // The registry owns the handles; runtime registration goes through it.
    let mut registry = PluginRegistry::new(handles, diagnostics_sink.clone());
    let report = registry.load(&plugins)?;

    // Fail closed: a plugin that did not start keeps no egress rights.
    for plugin_id in report.failed.iter().chain(report.skipped.iter()) {
        http.unregister_plugin(plugin_id);
    }

    let host = PluginHost {
        registry: Mutex::new(registry),
        diagnostics: diagnostics_sink,
        http_diagnostics,
        hook_audit: Arc::new(InMemoryHookAudit::new(HOOK_AUDIT_CAPACITY)),
        http,
        mcp: None,
        provision: ProvisionFlow::load(Vec::new(), Arc::new(OsCommandRunner)),
        report: Mutex::new(report),
        root: root.to_path_buf(),
        declarations: Mutex::new(declarations),
        builtins,
    };
    host.sync_provision();
    Ok(host)
}

/// Instantiate every scanned plugin, dropping the ones that cannot be built.
///
/// Dropping happens before planning so a dependent loses its dependency for the
/// ordinary missing-dependency reason instead of failing later without a cause.
fn instantiate_all(
    scanned: Vec<ScannedPlugin>,
    builtins: &BuiltinPlugins,
    http: &Arc<HttpBus>,
    diagnostics: &Arc<MemoryPluginDiagnostics>,
) -> (Vec<ScannedPlugin>, BTreeMap<String, Arc<dyn Plugin>>) {
    let mut instances = BTreeMap::new();
    let mut kept = Vec::with_capacity(scanned.len());
    for item in scanned {
        match instantiate(&item, builtins, http) {
            Ok(plugin) => {
                instances.insert(item.manifest.id.clone(), plugin);
                kept.push(item);
            }
            Err(diagnostic) => diagnostics.record(diagnostic),
        }
    }
    (kept, instances)
}

/// Build the object that serves one directory.
///
/// A directory whose id names a host-registered builtin is served by that
/// implementation; the file must declare exactly what the implementation
/// declares, so a directory cannot widen a builtin's capabilities. Everything
/// else becomes a declarative plugin.
fn instantiate(
    item: &ScannedPlugin,
    builtins: &BuiltinPlugins,
    http: &Arc<HttpBus>,
) -> std::result::Result<Arc<dyn Plugin>, PluginDiagnostic> {
    let id = &item.manifest.id;
    let version = item.manifest.version.to_string();
    if let Some(factory) = builtins.get(id) {
        let declares_contributions = !item.declarations.tools.is_empty()
            || !item.declarations.ui.pages.is_empty()
            || !item.declarations.ui.panels.is_empty()
            || item.declarations.provision.is_some();
        if declares_contributions {
            return Err(PluginDiagnostic::new(
                "plugin_declaration_mismatch",
                id,
                &version,
                "a builtin plugin must not declare tools, ui or provision sections",
            ));
        }
        let plugin = factory().map_err(|err| {
            PluginDiagnostic::new("plugin_load_failed", id, &version, err.message)
        })?;
        verify_declaration(&item.manifest, plugin.manifest()).map_err(|err| {
            PluginDiagnostic::new("plugin_declaration_mismatch", id, &version, err.message)
        })?;
        return Ok(plugin);
    }
    if item.manifest.hooks.is_some() {
        return Err(PluginDiagnostic::new(
            "plugin_skipped",
            id,
            &version,
            "directory plugins cannot declare hooks; the section is reserved for builtin plugins",
        ));
    }
    let scoped = Arc::new(ScopedHttp::new(
        id,
        Arc::clone(http) as Arc<dyn HttpCapability>,
    ));
    Ok(Arc::new(DirectoryPlugin::new(item, scoped)))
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

/// Running totals for one install copy.
#[derive(Default)]
struct CopyBudget {
    entries: usize,
    bytes: u64,
}

/// Recursively copy `source` into `destination`.
///
/// Links are refused rather than followed: a plugin directory that points
/// outside itself would otherwise make the install pull in whatever the link
/// names, and a link created inside the root later could escape it again.
fn copy_dir(source: &Path, destination: &Path, budget: &mut CopyBudget) -> Result<()> {
    std::fs::create_dir_all(destination).map_err(|err| {
        ArkError::store(format!("cannot create {}: {err}", destination.display()))
            .with_detail("plugin_copy_failed")
    })?;
    let entries = std::fs::read_dir(source).map_err(|err| {
        ArkError::store(format!("cannot read {}: {err}", source.display()))
            .with_detail("plugin_copy_failed")
    })?;
    for entry in entries.flatten() {
        budget.entries += 1;
        if budget.entries > INSTALL_MAX_ENTRIES {
            return Err(ArkError::validation(format!(
                "plugin source has more than {INSTALL_MAX_ENTRIES} entries"
            ))
            .with_detail("plugin_source_too_large"));
        }
        let from = entry.path();
        let to = destination.join(entry.file_name());
        let file_type = entry.file_type().map_err(|err| {
            ArkError::store(format!("cannot stat {}: {err}", from.display()))
                .with_detail("plugin_copy_failed")
        })?;
        if file_type.is_symlink() {
            return Err(ArkError::validation(format!(
                "plugin source contains a link: {}",
                from.display()
            ))
            .with_detail("plugin_source_symlink"));
        }
        if file_type.is_dir() {
            copy_dir(&from, &to, budget)?;
            continue;
        }
        let size = entry.metadata().map(|meta| meta.len()).unwrap_or_default();
        budget.bytes = budget.bytes.saturating_add(size);
        if budget.bytes > INSTALL_MAX_BYTES {
            return Err(ArkError::validation(format!(
                "plugin source is larger than {INSTALL_MAX_BYTES} bytes"
            ))
            .with_detail("plugin_source_too_large"));
        }
        std::fs::copy(&from, &to).map_err(|err| {
            ArkError::store(format!(
                "cannot copy {} to {}: {err}",
                from.display(),
                to.display()
            ))
            .with_detail("plugin_copy_failed")
        })?;
    }
    Ok(())
}

/// Copy one source directory into the plugin root and return its destination.
///
/// The copy lands in a staging directory and is renamed into place, so a failed
/// or interrupted install never leaves a half-populated plugin directory that
/// the next boot would try to load.
fn copy_into_root(source: &Path, root: &Path, plugin_id: &str) -> Result<PathBuf> {
    let destination = root.join(plugin_id);
    if destination.exists() {
        return Err(ArkError::conflict(format!(
            "plugin {plugin_id} is already installed; uninstall it or use reload"
        ))
        .with_detail("plugin_already_installed"));
    }
    let source_canonical = source.canonicalize().map_err(|err| {
        ArkError::store(format!(
            "plugin source {} is not usable: {err}",
            source.display()
        ))
        .with_detail("plugin_source_not_directory")
    })?;
    let root_canonical = root.canonicalize().map_err(|err| {
        ArkError::store(format!(
            "plugin root {} is not usable: {err}",
            root.display()
        ))
        .with_detail("plugin_root_unavailable")
    })?;
    // Copying a directory into one of its own descendants never terminates.
    if root_canonical.starts_with(&source_canonical) {
        return Err(ArkError::validation(
            "plugin source contains the plugin root; pick a directory outside it",
        )
        .with_detail("plugin_source_contains_root"));
    }
    std::fs::create_dir_all(root).map_err(|err| {
        ArkError::store(format!("cannot create {}: {err}", root.display()))
            .with_detail("plugin_root_unavailable")
    })?;
    let staging = root.join(format!(".installing-{plugin_id}"));
    let _ = std::fs::remove_dir_all(&staging);
    let mut budget = CopyBudget::default();
    if let Err(err) = copy_dir(source, &staging, &mut budget) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&staging, &destination) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(
            ArkError::store(format!("cannot publish {}: {err}", destination.display()))
                .with_detail("plugin_copy_failed"),
        );
    }
    Ok(destination)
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
        // A plugin that never started must not keep the visibility it declared
        // before `register` failed.
        let stale: Vec<String> = {
            let report = self.report();
            report
                .failed
                .iter()
                .chain(report.skipped.iter())
                .cloned()
                .collect()
        };
        for plugin_id in stale {
            if let Some(bus) = self.mcp.as_ref() {
                bus.unregister_plugin(&plugin_id);
            }
        }
        self
    }

    /// Attach the external MCP server registry the provision flow registers
    /// into (requirements/plugin-provisioning.md). Composition-root wiring
    /// only; never reachable from a plugin.
    pub fn attach_mcp_servers(&self, service: Arc<dyn McpServerService>) {
        self.provision.attach_mcp_servers(service);
    }

    /// Re-run detection for every plugin that believes it is enabled.
    ///
    /// Kept off the startup path: one probe per plugin would otherwise add up
    /// to the sum of their timeouts before the runtime answers its first request.
    pub async fn revalidate_provision(&self) {
        self.provision.revalidate().await;
    }

    /// Where plugins were read from.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The current outcome, for the boot log and the diagnostics route.
    pub fn report(&self) -> LoadReport {
        self.report
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Startup diagnostics recorded so far, in load order.
    pub fn diagnostics(&self) -> Vec<PluginDiagnostic> {
        self.diagnostics.records()
    }

    /// Unload one plugin now: pages, panels, tools, visibility and egress all
    /// go away.
    pub fn unload(&self, plugin_id: &str) -> bool {
        let removed = self.lock().unload(plugin_id);
        if removed {
            self.http.unregister_plugin(plugin_id);
            if let Some(mcp) = self.mcp.as_ref() {
                mcp.unregister_plugin(plugin_id);
            }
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
    pub async fn install(&self, source_path: &Path) -> Result<()> {
        let source = absolute_existing_dir(source_path)?;
        // Read before copying: a directory without a valid manifest must not
        // leave a half-installed folder behind.
        let manifest_path = source.join(MANIFEST_FILE);
        let raw = self
            .blocking(move || {
                std::fs::read_to_string(&manifest_path).map_err(|err| {
                    ArkError::validation(format!("cannot read {}: {err}", manifest_path.display()))
                        .with_detail("plugin_manifest_unreadable")
                })
            })
            .await?;
        let declarations: DirectoryManifest = serde_json::from_str(&raw).map_err(|err| {
            ArkError::validation(format!("plugin.json is not valid JSON: {err}"))
                .with_detail("plugin_manifest_invalid")
        })?;
        let manifest = declarations.to_manifest()?;
        let already_loaded = {
            let registry = self.lock();
            registry.is_loaded(&manifest.id)
        };
        if already_loaded {
            return Err(
                ArkError::conflict(format!("plugin {} is already loaded", manifest.id))
                    .with_detail("plugin_already_loaded"),
            );
        }

        let root = self.root.clone();
        let plugin_id = manifest.id.clone();
        let destination = self
            .blocking(move || copy_into_root(&source, &root, &plugin_id))
            .await?;
        if let Err(err) = self.register_directory(&destination) {
            // Roll back the copy: a plugin that cannot start must not leave a
            // directory that the next boot would retry forever.
            let target = destination.clone();
            let _ = self
                .blocking(move || {
                    std::fs::remove_dir_all(&target).map_err(|err| {
                        ArkError::store(format!("cannot remove {}: {err}", target.display()))
                            .with_detail("plugin_dir_remove_failed")
                    })
                })
                .await;
            return Err(err);
        }
        self.refresh().await
    }

    /// Remove a plugin: unregister it, withdraw egress, delete its directory.
    ///
    /// Deletion failure is reported, not swallowed. The registration is already
    /// gone at that point, so the plugin is inactive either way; what a failed
    /// delete costs is that the next boot will scan the directory again.
    pub async fn uninstall(&self, plugin_id: &str) -> Result<()> {
        let plugin_id = validate_plugin_dir(plugin_id)?.to_string();
        let directory = self.root.join(&plugin_id);
        if !directory.is_dir() {
            return Err(ArkError::not_found(format!(
                "plugin {plugin_id} is not installed"
            )));
        }
        self.unload(&plugin_id);
        self.forget_declaration(&plugin_id);
        // Withdraw what the plugin registered outside its own directory first:
        // a failure here must not be followed by a silent success.
        self.provision.teardown(&plugin_id).await?;
        let target = directory.clone();
        self.blocking(move || {
            std::fs::remove_dir_all(&target).map_err(|err| {
                ArkError::store(format!(
                    "plugin {plugin_id} was unloaded but its directory could not be removed: {err}"
                ))
                .with_detail("plugin_dir_remove_failed")
            })
        })
        .await?;
        self.refresh().await
    }

    /// Suspend a plugin without deleting it.
    ///
    /// Writes the [`DISABLED_MARKER`] and unloads, so the next boot skips the
    /// directory instead of trying to start it.
    pub async fn deactivate(&self, plugin_id: &str) -> Result<()> {
        let plugin_id = validate_plugin_dir(plugin_id)?.to_string();
        let directory = self.root.join(&plugin_id);
        if !directory.is_dir() {
            return Err(ArkError::not_found(format!(
                "plugin {plugin_id} is not installed"
            )));
        }
        let marker = directory.join(DISABLED_MARKER);
        self.blocking(move || {
            std::fs::write(&marker, b"").map_err(|err| {
                ArkError::store(format!("cannot write {DISABLED_MARKER}: {err}"))
                    .with_detail("plugin_marker_write_failed")
            })
        })
        .await?;
        self.unload(&plugin_id);
        self.forget_declaration(&plugin_id);
        self.provision.teardown(&plugin_id).await?;
        self.refresh().await
    }

    /// Re-enable a suspended plugin and load it now.
    pub async fn activate(&self, plugin_id: &str) -> Result<()> {
        let plugin_id = validate_plugin_dir(plugin_id)?.to_string();
        let directory = self.root.join(&plugin_id);
        if !directory.is_dir() {
            return Err(ArkError::not_found(format!(
                "plugin {plugin_id} is not installed"
            )));
        }
        let marker = directory.join(DISABLED_MARKER);
        let had_marker = marker.is_file();
        if had_marker {
            let target = marker.clone();
            self.blocking(move || {
                std::fs::remove_file(&target).map_err(|err| {
                    ArkError::store(format!("cannot remove {DISABLED_MARKER}: {err}"))
                        .with_detail("plugin_marker_remove_failed")
                })
            })
            .await?;
        }
        match self.register_directory(&directory) {
            Ok(()) => self.refresh().await,
            Err(err) => {
                // Put the marker back: a plugin that cannot start must not be
                // retried by the next boot as if it were enabled.
                if had_marker {
                    let target = marker.clone();
                    let _ = self
                        .blocking(move || {
                            std::fs::write(&target, b"").map_err(|err| {
                                ArkError::store(format!("cannot restore {DISABLED_MARKER}: {err}"))
                                    .with_detail("plugin_marker_write_failed")
                            })
                        })
                        .await;
                }
                Err(err)
            }
        }
    }

    /// Re-read one plugin directory and register it again.
    ///
    /// Used after editing a manifest on disk. The old registration is dropped
    /// first, so a plugin that fails to reload ends up unloaded rather than
    /// running with stale contributions.
    pub async fn reload(&self, plugin_id: &str) -> Result<()> {
        let plugin_id = validate_plugin_dir(plugin_id)?.to_string();
        let directory = self.root.join(&plugin_id);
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
        self.unload(&plugin_id);
        self.forget_declaration(&plugin_id);
        self.register_directory(&directory)?;
        self.refresh().await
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
    ///
    /// Only this directory is read: a full rescan here would make every
    /// install, reload and activation pay for every other plugin on disk.
    fn register_directory(&self, directory: &Path) -> Result<()> {
        if directory.join(DISABLED_MARKER).is_file() {
            return Err(ArkError::conflict(format!(
                "plugin {} is disabled; activate it instead",
                plugin_id_of(directory)
            ))
            .with_detail("plugin_disabled"));
        }
        let item = match read_one(directory) {
            Ok(item) => item,
            Err(diagnostic) => {
                self.diagnostics.record(diagnostic.clone());
                return Err(
                    ArkError::validation(diagnostic.detail).with_detail("plugin_manifest_invalid")
                );
            }
        };
        let plugin = match instantiate(&item, &self.builtins, &self.http) {
            Ok(plugin) => plugin,
            Err(diagnostic) => {
                self.diagnostics.record(diagnostic.clone());
                return Err(ArkError::validation(diagnostic.detail).with_detail(diagnostic.kind));
            }
        };
        self.register_instance(&item, plugin)
    }

    /// Register one already-instantiated plugin.
    ///
    /// Egress is declared first and withdrawn again when `register` fails, so a
    /// plugin that does not start keeps neither an allowlist entry nor the MCP
    /// visibility it declared on the way in.
    fn register_instance(&self, item: &ScannedPlugin, plugin: Arc<dyn Plugin>) -> Result<()> {
        self.http.register_plugin(
            &item.manifest.id,
            &item.manifest.version.to_string(),
            &item.manifest.http.allow,
        )?;
        if let Err(err) = self.lock().register_one(&plugin) {
            self.http.unregister_plugin(&item.manifest.id);
            if let Some(mcp) = self.mcp.as_ref() {
                mcp.unregister_plugin(&item.manifest.id);
            }
            return Err(err);
        }
        if let Ok(mut map) = self.declarations.lock() {
            map.insert(
                item.manifest.id.clone(),
                item.declarations.provision.clone(),
            );
        }
        Ok(())
    }

    /// Re-derive the running set from what is on disk.
    ///
    /// Withdraws plugins whose dependency is gone, starts plugins that became
    /// loadable, rebuilds the provision declarations from what actually started
    /// and replaces the report. Every runtime mutation ends here, which is what
    /// keeps the report and the provision flow from drifting.
    async fn refresh(&self) -> Result<()> {
        let root = self.root.clone();
        let (scanned, scan_diagnostics, _disabled) =
            self.blocking(move || Ok(scan_with_disabled(&root))).await?;
        for record in &scan_diagnostics {
            self.diagnostics.record(record.clone());
        }

        let (scanned, mut instances) =
            instantiate_all(scanned, &self.builtins, &self.http, &self.diagnostics);
        let versions = versions_by_id(&scanned);
        let plan = plan_local_load(&manifests(&scanned))?;
        for dropped in &plan.dropped {
            self.diagnostics.record(drop_diagnostic(dropped, &versions));
        }

        // 1) Withdraw what is no longer loadable, e.g. a dependency that was
        //    uninstalled while this plugin kept running.
        //
        // The id list is copied out before anything is withdrawn: holding the
        // registry lock across `unload` would deadlock on the same mutex.
        let ready: BTreeSet<String> = plan.ready.iter().cloned().collect();
        let loaded_now: Vec<String> = {
            let registry = self.lock();
            registry.loaded_ids()
        };
        for plugin_id in loaded_now {
            if !ready.contains(&plugin_id) {
                self.unload(&plugin_id);
                self.forget_declaration(&plugin_id);
            }
        }

        // 2) Start what became loadable.
        let by_id: BTreeMap<&str, &ScannedPlugin> = scanned
            .iter()
            .map(|item| (item.manifest.id.as_str(), item))
            .collect();
        let mut failed = Vec::new();
        for plugin_id in &plan.ready {
            let already_loaded = {
                let registry = self.lock();
                registry.is_loaded(plugin_id)
            };
            if already_loaded {
                continue;
            }
            let Some(item) = by_id.get(plugin_id.as_str()).copied() else {
                continue;
            };
            let Some(plugin) = instances.remove(plugin_id) else {
                continue;
            };
            if self.register_instance(item, plugin).is_err() {
                failed.push(plugin_id.clone());
            }
        }

        self.sync_provision();
        let loaded = {
            let registry = self.lock();
            registry.loaded_ids()
        };
        if let Ok(mut report) = self.report.lock() {
            report.loaded = loaded;
            report.failed = failed;
            report.skipped = Vec::new();
        }
        Ok(())
    }

    /// Rebuild the provision declarations from the plugins that are running.
    ///
    /// A plugin that did not start contributes nothing, so its `provision`
    /// section stays inert instead of offering an enable flow for a plugin that
    /// is not there.
    fn sync_provision(&self) {
        let specs: Vec<ProvisionSpec> = match self.declarations.lock() {
            Ok(map) => map
                .iter()
                .filter_map(|(plugin_id, section)| {
                    section.clone().map(|section| ProvisionSpec {
                        plugin_id: plugin_id.clone(),
                        plugin_dir: self.root.join(plugin_id),
                        section,
                    })
                })
                .collect(),
            Err(_) => Vec::new(),
        };
        self.provision.sync(specs);
    }

    /// Drop the remembered declaration for an id.
    fn forget_declaration(&self, plugin_id: &str) {
        if let Ok(mut map) = self.declarations.lock() {
            map.remove(plugin_id);
        }
    }

    /// Run blocking filesystem work off the runtime workers.
    async fn blocking<T, F>(&self, job: F) -> Result<T>
    where
        F: FnOnce() -> Result<T> + Send + 'static,
        T: Send + 'static,
    {
        tokio::task::spawn_blocking(job).await.map_err(|err| {
            ArkError::internal(format!("plugin task failed: {err}"))
                .with_detail("plugin_task_failed")
        })?
    }

    /// Fail closed when a lifecycle call names a plugin that is not running.
    fn require_loaded(&self, plugin_id: &str) -> Result<()> {
        let loaded = {
            let registry = self.lock();
            registry.is_loaded(plugin_id)
        };
        if loaded {
            return Ok(());
        }
        Err(
            ArkError::not_found(format!("plugin {plugin_id} is not loaded"))
                .with_detail("plugin_not_loaded"),
        )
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
        self.require_loaded(plugin_id)?;
        self.provision.status(plugin_id).ok_or_else(|| {
            ArkError::validation(format!("plugin {plugin_id} declares no provision section"))
        })
    }

    async fn enable(
        &self,
        plugin_id: &str,
        request: PluginEnableRequest,
    ) -> Result<PluginProvisionView> {
        self.require_loaded(plugin_id)?;
        self.provision.enable(plugin_id, request).await
    }

    // The five install operations answer with the whole report rather than one
    // entry: they re-plan the topology, and only the full report can say what
    // that changed.
    async fn install(&self, source_path: &std::path::Path) -> Result<PluginHostReport> {
        PluginHost::install(self, source_path).await?;
        Ok(self.host_report())
    }

    async fn uninstall(&self, plugin_id: &str) -> Result<PluginHostReport> {
        PluginHost::uninstall(self, plugin_id).await?;
        Ok(self.host_report())
    }

    async fn reload(&self, plugin_id: &str) -> Result<PluginHostReport> {
        PluginHost::reload(self, plugin_id).await?;
        Ok(self.host_report())
    }

    async fn deactivate(&self, plugin_id: &str) -> Result<PluginHostReport> {
        PluginHost::deactivate(self, plugin_id).await?;
        Ok(self.host_report())
    }

    async fn activate(&self, plugin_id: &str) -> Result<PluginHostReport> {
        PluginHost::activate(self, plugin_id).await?;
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
