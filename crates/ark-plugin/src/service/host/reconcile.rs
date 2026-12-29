//! The directory plan chooses candidates. Only the actual running set
//! determines which contributions may survive.

use super::{
    drop_diagnostic, instantiate_all, manifests, plan_local_load, scan_with_disabled,
    versions_by_id, PluginDiagnosticSink, PluginHost, ProvisionSpec, ScannedPlugin,
};
use ark_common::Result;
use std::collections::{BTreeMap, BTreeSet};

/// Recover directories before the first scan. Returns eligible plugins and
/// ids which must remain blocked on subsequent runtime scans.
pub(super) fn initial_scan(
    root: &std::path::Path,
    diagnostics_sink: &dyn PluginDiagnosticSink,
) -> Result<(Vec<ScannedPlugin>, BTreeSet<String>)> {
    use super::{package_swap, scan, upgrade, PluginDiagnostic};
    let failures = package_swap::recover(root)?;
    for (id, error) in &failures {
        diagnostics_sink.record(PluginDiagnostic::new(
            "plugin_recovery_failed",
            id,
            "",
            &error.message,
        ));
    }
    if let Err(error) = upgrade::clean_previews(root) {
        diagnostics_sink.record(PluginDiagnostic::new(
            "plugin_cleanup_pending",
            "",
            "",
            error.message,
        ));
    }
    let (mut scanned, scan_diagnostics) = scan(root);
    scanned.retain(|item| !failures.contains_key(&item.manifest.id));
    for record in scan_diagnostics {
        diagnostics_sink.record(record);
    }
    Ok((scanned, failures.into_keys().collect()))
}

impl PluginHost {
    /// Re-derive the running set from disk. Takes no arguments and returns `Result<()>`.
    ///
    /// Withdraws plugins whose dependency is gone, starts plugins that became
    /// loadable, rebuilds the provision declarations from what actually started
    /// and replaces the report. Every runtime mutation ends here, which is what
    /// keeps the report and the provision flow from drifting.
    pub(super) async fn refresh(&self) -> Result<()> {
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

        self.reconcile_loaded(failed).await
    }

    /// Revoke dependent registrations, reporting `failed: Vec<String>` in
    /// the host report and returning `Result<()>` for external cleanup.
    /// A valid manifest can fail registration after the disk plan was built.
    /// Reuse the same transitive dependency and version checks on live manifests
    /// before awaiting external cleanup, including on partial failure paths.
    pub(super) async fn reconcile_loaded(&self, failed: Vec<String>) -> Result<()> {
        let running: Vec<_> = {
            let registry = self.lock();
            registry
                .loaded_ids()
                .into_iter()
                .filter_map(|id| registry.manifest(&id).cloned())
                .collect()
        };
        let plan = plan_local_load(&running)?;
        let versions = running
            .iter()
            .map(|m| (m.id.clone(), m.version.to_string()))
            .collect();
        let mut skipped = Vec::new();
        for dropped in plan.dropped {
            self.unload(&dropped.plugin_id);
            self.forget_declaration(&dropped.plugin_id);
            self.diagnostics
                .record(drop_diagnostic(&dropped, &versions));
            skipped.push(dropped.plugin_id);
        }
        let loaded = self.lock().loaded_ids();
        if let Ok(mut report) = self.report.lock() {
            report.loaded = loaded;
            report.failed = failed;
            report.skipped = skipped;
        }
        self.provision.sync(self.provision_specs()).await
    }

    /// Return `Vec<ProvisionSpec>` of the running plugins' declarations. No arguments.
    ///
    /// A plugin that did not start contributes nothing, so its `provision`
    /// section stays inert instead of offering an enable flow for a plugin that
    /// is not there.
    pub(super) fn provision_specs(&self) -> Vec<ProvisionSpec> {
        let loaded = self.lock().loaded_ids();
        match self.declarations.lock() {
            Ok(map) => map
                .iter()
                .filter(|(id, _)| loaded.contains(id))
                .filter_map(|(plugin_id, declaration)| {
                    declaration.provision.clone().map(|section| ProvisionSpec {
                        plugin_id: plugin_id.clone(),
                        plugin_dir: self.root.join(plugin_id),
                        section,
                    })
                })
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    /// Drop the remembered declaration for `plugin_id: &str`. Returns unit.
    pub(super) fn forget_declaration(&self, plugin_id: &str) {
        if let Ok(mut map) = self.declarations.lock() {
            map.remove(plugin_id);
        }
    }
}
