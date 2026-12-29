//! Installation and removal share the directory transaction with upgrades.
use super::{absolute_existing_dir, package_swap, DirectoryManifest, PluginHost, MANIFEST_FILE};
use ark_common::{ArkError, Result};
use std::path::Path;

impl PluginHost {
    /// Install an absolute source_path (&Path) on this machine, returning Result<()>.
    ///
    /// The source is **copied** to `<root>/<id>`, never moved or symlinked: the
    /// source is usually the user's own working copy, and a symlink would make
    /// the plugin root depend on an external path staying alive.
    ///
    /// No integrity check is performed (requirements/plugin-installation.md §5):
    /// the caller is trusted to point at a directory the user chose. What *is*
    /// enforced is everything the loader already enforces — the manifest must
    /// parse and validate. The installed copy uses the manifest id as its
    /// directory name, regardless of the name of the source directory.
    pub async fn install(&self, source_path: &Path) -> Result<()> {
        let _operation = self.operations.lock().await;
        let source = absolute_existing_dir(source_path)?;
        if self.root.exists()
            && source
                .canonicalize()?
                .starts_with(self.root.canonicalize()?)
        {
            return Err(ArkError::validation(
                "choose a package outside the installed plugins directory",
            ));
        }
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
        self.check_recovery(&manifest.id)?;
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

        self.apply_package(&manifest.id, source, None).await
    }

    /// Remove installed code for plugin_id (&str) while retaining data. Returns Result<()>.
    pub async fn uninstall(&self, plugin_id: &str) -> Result<()> {
        self.remove_package(plugin_id, false).await
    }

    pub(super) async fn remove_package(&self, plugin_id: &str, delete_data: bool) -> Result<()> {
        let _operation = self.operations.lock().await;
        self.suspend(plugin_id).await?;
        let root = self.root.clone();
        let id = plugin_id.to_string();
        let removal = self
            .blocking(move || package_swap::uninstall(&root, &id, delete_data))
            .await;
        if let Err(error) = &removal {
            if error.detail.as_deref() == Some("plugin_recovery_failed") {
                self.block_recovery(plugin_id, error);
            }
        }
        let committed = removal.is_ok()
            || removal
                .as_ref()
                .is_err_and(|e| e.detail.as_deref() == Some("plugin_cleanup_pending"));
        if delete_data && committed {
            self.lock().clear_private_data(plugin_id)?;
        }
        removal?;
        self.refresh().await
    }
}
