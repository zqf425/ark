//! A review is scoped to the installed declaration, a staged source and
//! one confirmation. Holding the host lifecycle gate serializes all three.
pub(super) mod permissions;
mod preview;

use super::{
    instantiate, package_swap, plan_local_load, read_one, validate_plugin_dir, DirectoryManifest,
    DirectoryPlugin, HttpCapability, PluginHost, ScannedPlugin, ScopedHttp, DISABLED_MARKER,
};
use ark_common::{ArkError, Result};
use ark_contract::{PluginUpgradeKind, PluginUpgradePreview, PluginUpgradeRequest};
pub(super) use preview::{clean_previews, stale, Previews, Review, Staging};
use std::path::{Path, PathBuf};
use std::sync::Arc;

impl PluginHost {
    pub(super) fn check_recovery(&self, id: &str) -> Result<()> {
        if self
            .recovery
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(id)
        {
            return Err(recovery_error(ArkError::conflict(
                "plugin directory requires recovery",
            )));
        }
        Ok(())
    }

    pub(super) fn block_recovery(&self, id: &str, error: &ArkError) {
        use super::PluginDiagnosticSink;
        self.recovery
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.to_owned());
        self.diagnostics.record(super::PluginDiagnostic::new(
            "plugin_recovery_failed",
            id,
            "",
            &error.message,
        ));
    }

    pub(super) async fn preview_package(
        &self,
        id: &str,
        source: &Path,
    ) -> Result<PluginUpgradePreview> {
        let _gate = self.operations.lock().await;
        let id = validate_plugin_dir(id)?.to_owned();
        self.check_recovery(&id)?;
        let root = self.root.clone();
        let source = source.to_owned();
        let (review, candidate) = self
            .blocking(move || Review::prepare(&root, &id, &source))
            .await?;
        self.check_candidate(&candidate, Some(&review))?;
        self.previews.insert(review)
    }

    pub(super) async fn confirm_package(
        &self,
        id: &str,
        request: PluginUpgradeRequest,
    ) -> Result<()> {
        let _gate = self.operations.lock().await;
        let review = self.previews.take(validate_plugin_dir(id)?, request)?;
        let root = self.root.clone();
        let (review, candidate) = self
            .blocking(move || {
                let candidate = review.recheck(&root)?;
                Ok((review, candidate))
            })
            .await?;
        self.check_candidate(&candidate, Some(&review))?;
        self.apply_package(id, candidate.directory, Some(review))
            .await
    }

    pub(super) fn check_candidate(
        &self,
        candidate: &ScannedPlugin,
        review: Option<&Review>,
    ) -> Result<()> {
        let id = &candidate.manifest.id;
        let registry = self.lock();
        let expected = review
            .filter(|r| !r.view.disabled)
            .map(|r| &r.current.declarations);
        if registry.is_loaded(id) != expected.is_some()
            || (expected.is_some()
                && self.declarations.lock().map_err(|_| stale())?.get(id) != expected)
        {
            return Err(stale());
        }
        let mut manifests = registry
            .loaded_ids()
            .iter()
            .filter(|other| *other != id)
            .filter_map(|other| registry.manifest(other).cloned())
            .collect::<Vec<_>>();
        drop(registry);
        // Reject incompatible upgrades before revoking a running dependent.
        manifests.push(candidate.manifest.clone());
        if let Some(reason) = plan_local_load(&manifests)?.dropped.first() {
            return Err(
                ArkError::conflict(reason.detail.clone()).with_detail("plugin_dependency_conflict")
            );
        }
        self.check_package_declaration(candidate)
    }

    pub(super) fn check_package_declaration(&self, candidate: &ScannedPlugin) -> Result<()> {
        let id = &candidate.manifest.id;
        if self.builtins.contains(id) || candidate.manifest.hooks.is_some() {
            instantiate(candidate, &self.builtins, &self.http)
                .map_err(|diag| ArkError::validation(diag.detail).with_detail(diag.kind))?;
        } else {
            let http = Arc::new(ScopedHttp::new(
                id,
                self.http.clone() as Arc<dyn HttpCapability>,
            ));
            DirectoryPlugin::new(candidate, http).check_declaration()?;
        }
        Ok(())
    }

    // Initial installation also needs the transaction to reattach retained data
    // without consuming it when a registration fails.
    pub(super) async fn apply_package(
        &self,
        id: &str,
        source: PathBuf,
        review: Option<Review>,
    ) -> Result<()> {
        let disabled = review.as_ref().is_some_and(|r| r.view.disabled);
        let replacing = review.is_some();
        let root = self.root.clone();
        let owner = id.to_owned();
        let destination = root.join(id);
        if replacing {
            self.unload(id);
            self.forget_declaration(id);
        }
        let published = self
            .blocking(move || {
                let result = package_swap::publish(&root, &owner, &source, replacing);
                drop(review);
                result
            })
            .await;
        let touched = published.is_ok();
        let failure = match published {
            Ok(swap) => match self.activate_candidate(id, &destination, disabled).await {
                Ok(()) => {
                    let Err(error) = self.blocking(move || swap.commit()).await else {
                        return Ok(());
                    };
                    self.unload(id);
                    self.forget_declaration(id);
                    error
                }
                Err(error) => {
                    self.unload(id);
                    self.forget_declaration(id);
                    self.blocking(move || swap.rollback())
                        .await
                        .err()
                        .unwrap_or(error)
                }
            },
            Err(error) => error,
        };
        // Never rescan an uncertain directory into the live registry.
        if matches!(
            failure.detail.as_deref(),
            Some("plugin_recovery_failed" | "plugin_task_failed")
        ) {
            self.block_recovery(id, &failure);
            let _ = self.reconcile_loaded(vec![id.to_owned()]).await;
            return Err(recovery_error(failure));
        }
        if !replacing && !touched {
            return Err(failure);
        }
        if replacing && !disabled {
            if let Err(error) = self.register_directory(&destination) {
                let _ = self.reconcile_loaded(vec![id.to_owned()]).await;
                return Err(recovery_error(error));
            }
        }
        self.refresh().await.map_err(recovery_error)?;
        if replacing {
            Err(failure.with_detail("plugin_upgrade_rolled_back"))
        } else {
            Err(failure)
        }
    }

    async fn activate_candidate(&self, id: &str, directory: &Path, disabled: bool) -> Result<()> {
        if !disabled {
            self.register_directory(directory)?;
        }
        self.refresh().await?;
        if self.lock().is_loaded(id) == disabled {
            return Err(ArkError::conflict(
                "plugin registration did not match the requested state",
            ));
        }
        Ok(())
    }
}

fn recovery_error(error: ArkError) -> ArkError {
    error.with_detail("plugin_upgrade_recovery_required")
}
