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

mod install_copy;
mod publication;
mod reconcile;
mod report;

use self::install_copy::{absolute_existing_dir, copy_into_root};
use crate::domain::directory::{DirectoryManifest, ProvisionSection};
use crate::domain::isolation::{plan_local_load, PluginDrop};
use crate::domain::manifest::PluginManifest;
use crate::service::builtin::{verify_declaration, BuiltinPlugins};
use crate::service::context::HostHandles;
use crate::service::directory::{
    read_one, scan, scan_with_disabled, DirectoryPlugin, ScannedPlugin, DISABLED_MARKER,
    MANIFEST_FILE,
};
use crate::service::hook_audit::InMemoryHookAudit;
use crate::service::isolation::ScopedHttp;
use crate::service::plugin::Plugin;
use crate::service::provision::{OsCommandRunner, ProvisionFlow, ProvisionSpec};
use crate::service::registry::{
    LoadReport, MemoryPluginDiagnostics, PluginDiagnostic, PluginDiagnosticSink, PluginRegistry,
};
use ark_common::{ArkError, Result};
use ark_contract::{PluginEnableRequest, PluginHostReport, PluginProvisionView};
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
    operations: tokio::sync::Mutex<()>,
    publication: publication::Publication,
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

    let ready = prepare_egress(&http, &scanned, &plan.ready)?;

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
        operations: tokio::sync::Mutex::new(()),
        publication: publication::Publication::default(),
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
    host.provision.seed(host.provision_specs());
    Ok(host)
}

/// Grant egress only to instances selected by the dependency plan.
fn prepare_egress<'a>(
    http: &HttpBus,
    scanned: &'a [ScannedPlugin],
    ids: &[String],
) -> Result<Vec<&'a ScannedPlugin>> {
    let by_id: BTreeMap<&str, &ScannedPlugin> = scanned
        .iter()
        .map(|item| (item.manifest.id.as_str(), item))
        .collect();
    let ready: Vec<&ScannedPlugin> = ids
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

    Ok(ready)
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
            || item.declarations.agent.is_some()
            || !item.declarations.permissions.is_empty()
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

    /// Return verified startup declarations for registry reconciliation.
    /// Takes no arguments and returns `Vec<(String, McpServerEntry)>` of
    /// plugin ids and the external servers they currently declare enabled.
    pub fn enabled_provision_servers(&self) -> Vec<(String, ark_contract::McpServerEntry)> {
        self.provision.enabled_servers()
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
        let mut registry = self.lock();
        self.publication.withdraw(plugin_id);
        let removed = registry.unload(plugin_id);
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
        let _operation = self.operations.lock().await;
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

    /// Remove the plugin identified by `plugin_id: &str`. Returns `Result<()>`;
    /// a failed cleanup leaves the directory disabled for an explicit retry.
    pub async fn uninstall(&self, plugin_id: &str) -> Result<()> {
        let _operation = self.operations.lock().await;
        let directory = self.suspend(plugin_id).await?;
        self.blocking(move || {
            std::fs::remove_dir_all(&directory).map_err(|err| {
                // A partial directory deletion may already have removed the marker.
                if directory.is_dir() {
                    let _ = mark_disabled(&directory);
                }
                ArkError::store(format!(
                    "plugin {} was unloaded but its directory could not be removed: {err}",
                    plugin_id_of(&directory)
                ))
                .with_detail("plugin_dir_remove_failed")
            })
        })
        .await?;
        self.refresh().await
    }

    /// Suspend the installed `plugin_id: &str` without deleting it.
    /// Returns `Result<()>` after withdrawing dependent registrations.
    pub async fn deactivate(&self, plugin_id: &str) -> Result<()> {
        let _operation = self.operations.lock().await;
        self.suspend(plugin_id).await?;
        self.refresh().await
    }

    async fn suspend(&self, plugin_id: &str) -> Result<PathBuf> {
        let plugin_id = validate_plugin_dir(plugin_id)?;
        let directory = self.root.join(plugin_id);
        if !directory.is_dir() {
            return Err(ArkError::not_found(format!(
                "plugin {plugin_id} is not installed"
            )));
        }
        let target = directory.clone();
        self.blocking(move || mark_disabled(&target)).await?;
        self.unload(plugin_id);
        self.forget_declaration(plugin_id);
        self.reconcile_loaded(Vec::new()).await?;
        Ok(directory)
    }

    /// Re-enable a suspended plugin and load it now.
    pub async fn activate(&self, plugin_id: &str) -> Result<()> {
        let _operation = self.operations.lock().await;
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

    /// Re-register `plugin_id: &str` from its installed directory, returning `Result<()>`.
    ///
    /// Used after editing a manifest on disk. The old registration is dropped
    /// first, so a plugin that fails to reload ends up unloaded rather than
    /// running with stale contributions.
    pub async fn reload(&self, plugin_id: &str) -> Result<()> {
        let _operation = self.operations.lock().await;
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
        self.publication.check_reload(&plugin_id)?;
        self.unload(&plugin_id);
        self.forget_declaration(&plugin_id);
        if let Err(err) = self.register_directory(&directory) {
            self.reconcile_loaded(vec![plugin_id]).await?;
            return Err(err);
        }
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
        let mut registry = self.lock();
        if registry.is_loaded(&item.manifest.id) {
            return Err(ArkError::conflict(format!(
                "plugin {} is already loaded",
                item.manifest.id
            ))
            .with_detail("plugin_already_loaded"));
        }
        self.http.register_plugin(
            &item.manifest.id,
            &item.manifest.version.to_string(),
            &item.manifest.http.allow,
        )?;
        if let Err(err) = registry
            .register_one(&plugin)
            .and_then(|_| self.publish_registration(&item.manifest))
        {
            registry.unload(&item.manifest.id);
            self.http.unregister_plugin(&item.manifest.id);
            if let Some(mcp) = self.mcp.as_ref() {
                mcp.unregister_plugin(&item.manifest.id);
            }
            return Err(err);
        }
        drop(registry);
        if let Ok(mut map) = self.declarations.lock() {
            map.insert(
                item.manifest.id.clone(),
                item.declarations.provision.clone(),
            );
        }
        Ok(())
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

    fn lock(&self) -> MutexGuard<'_, PluginRegistry> {
        self.registry.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[async_trait]
impl ark_ports::PluginHostService for PluginHost {
    fn app_page(&self, page: &str) -> Option<ark_ports::AppPage> {
        let registry = self.lock();
        registry
            .loaded_ids()
            .iter()
            .find_map(|id| registry.registration(id)?.apps.get(page).cloned())
    }

    async fn read_public_source(
        &self,
        plugin_id: &str,
        url: &str,
    ) -> Result<ark_ports::PublicSource> {
        self.require_loaded(plugin_id)?;
        self.http.read_public_source(plugin_id, url).await
    }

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
        let _operation = self.operations.lock().await;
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

fn mark_disabled(directory: &Path) -> Result<()> {
    let marker = directory.join(DISABLED_MARKER);
    match std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&marker)
    {
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && marker.is_file() => Ok(()),
        Err(err) => Err(
            ArkError::store(format!("cannot write {DISABLED_MARKER}: {err}"))
                .with_detail("plugin_marker_write_failed"),
        ),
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
