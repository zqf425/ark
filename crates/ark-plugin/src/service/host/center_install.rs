//! Catalog bytes are pinned by the downloader. Keep them in the bounded ticket
//! cache and unpack afresh on confirmation, without a second network request.
mod archive;

use super::upgrade::{permissions::grants, stale, Review, Staging};
use super::{
    install_copy, read_one, validate_plugin_dir, DirectoryManifest, PluginHost, ScannedPlugin,
};
use crate::domain::PluginKind;
use ark_common::{ArkError, Result, RunId};
use ark_contract::{
    PluginCenterAction as Action, PluginCenterConfirm, PluginCenterEntry, PluginCenterPreview,
    PluginUpgradeKind,
};
use std::path::Path;

pub(super) struct CenterReview {
    pub(super) view: PluginCenterPreview,
    current: Option<DirectoryManifest>,
    package: Package,
}

struct Package {
    entry: PluginCenterEntry,
    bytes: Vec<u8>,
}

struct Prepared {
    candidate: ScannedPlugin,
    review: Option<Review>,
    // On upgrade the Review already owns this guard.
    _install: Option<Staging>,
}

fn invalid() -> ArkError {
    ArkError::validation("invalid plugin center package").with_detail("plugin_center_invalid")
}

fn read(path: &Path) -> Result<ScannedPlugin> {
    read_one(path).map_err(|d| ArkError::validation(d.detail).with_detail(d.kind))
}

impl Package {
    fn unpack(&self, root: &Path) -> Result<(Staging, ScannedPlugin)> {
        let entry = &self.entry;
        let staging = Staging::new(root, RunId::new())?;
        let path = staging.path().join(&entry.id);
        archive::extract(&self.bytes, &path)?;
        let candidate = read(&path)?;
        let declaration = &candidate.declarations;
        let mut expected = entry.permissions.clone();
        let mut actual = declaration.permissions.clone();
        expected.sort();
        actual.sort();
        if declaration.id != entry.id
            || declaration.version != entry.version
            || declaration.kind != PluginKind::UiPage
            || declaration.provision.is_some()
            || candidate.manifest.hooks.is_some()
            || expected != actual
            || actual.windows(2).any(|pair| pair[0] == pair[1])
            || !declaration.ui.panels.is_empty()
            || declaration.ui.pages.is_empty()
            || crate::service::apps::load(&path, declaration, &candidate.manifest_sha256)?.len()
                != declaration.ui.pages.len()
        {
            return Err(invalid());
        }
        Ok((staging, candidate))
    }

    fn prepare(&self, root: &Path, ticket: RunId) -> Result<Prepared> {
        let (stage, candidate) = self.unpack(root)?;
        let installed = root.join(&self.entry.id);
        let (review, guard) = if install_copy::directory(&installed)? {
            (
                Some(Review::from_checked(
                    read(&installed)?,
                    &candidate,
                    ticket,
                    stage,
                )),
                None,
            )
        } else {
            (None, Some(stage))
        };
        Ok(Prepared {
            candidate,
            review,
            _install: guard,
        })
    }
}

impl Prepared {
    fn preview(
        &self,
        entry: &PluginCenterEntry,
        ticket: RunId,
        revision: String,
    ) -> PluginCenterPreview {
        let previous = self.review.as_ref().map(|r| &r.view);
        let kind = match previous.map(|v| v.kind) {
            None => Action::Install,
            Some(PluginUpgradeKind::Upgrade) => Action::Upgrade,
            Some(PluginUpgradeKind::Downgrade) => Action::Downgrade,
            Some(PluginUpgradeKind::Reinstall) => Action::Reinstall,
        };
        PluginCenterPreview {
            plugin_id: entry.id.clone(),
            current_version: previous.map(|v| v.current_version.clone()),
            target_version: entry.version.clone(),
            kind,
            added_permissions: previous
                .map(|v| v.added_permissions.clone())
                .unwrap_or_else(|| grants(&self.candidate.declarations).into_iter().collect()),
            removed_permissions: previous
                .map(|v| v.removed_permissions.clone())
                .unwrap_or_default(),
            disabled: previous.is_some_and(|v| v.disabled),
            ticket,
            revision,
            sha256: entry.sha256.clone(),
        }
    }
}

impl PluginHost {
    fn check_center_id(&self, id: &str) -> Result<()> {
        validate_plugin_dir(id)?;
        if self.builtins.contains(id)
            || id.starts_with("ark.builtin.")
            || !archive::safe_component(id)
        {
            return Err(invalid());
        }
        Ok(())
    }

    /// Check a catalog entry and ZIP bytes, returning the original Vec<u8> for
    /// export. Export has no runtime compatibility or local dependency gate.
    pub(super) async fn check_center_package(
        &self,
        entry: PluginCenterEntry,
        archive: Vec<u8>,
    ) -> Result<Vec<u8>> {
        self.check_center_id(&entry.id)?;
        let root = self.root.clone();
        let (bytes, candidate) = self
            .blocking(move || {
                let package = Package {
                    entry,
                    bytes: archive,
                };
                let (_stage, candidate) = package.unpack(&root)?;
                Ok((package.bytes, candidate))
            })
            .await?;
        self.check_package_declaration(&candidate)?;
        Ok(bytes)
    }

    async fn prepare_center(&self, package: Package, ticket: RunId) -> Result<(Package, Prepared)> {
        self.check_center_id(&package.entry.id)?;
        self.check_recovery(&package.entry.id)?;
        if !package.entry.compatible {
            return Err(ArkError::conflict("incompatible plugin version")
                .with_detail("plugin_center_incompatible"));
        }
        let root = self.root.clone();
        let (package, prepared) = self
            .blocking(move || {
                let prepared = package.prepare(&root, ticket)?;
                Ok((package, prepared))
            })
            .await?;
        self.check_candidate(&prepared.candidate, prepared.review.as_ref())?;
        Ok((package, prepared))
    }

    /// Review a pinned catalog entry, revision string and ZIP bytes, returning
    /// the actual changes and a single-use center ticket in PluginCenterPreview.
    pub(super) async fn preview_center(
        &self,
        entry: PluginCenterEntry,
        revision: String,
        archive: Vec<u8>,
    ) -> Result<PluginCenterPreview> {
        let _gate = self.operations.lock().await;
        let ticket = RunId::new();
        let (package, prepared) = self
            .prepare_center(
                Package {
                    entry,
                    bytes: archive,
                },
                ticket,
            )
            .await?;
        let view = prepared.preview(&package.entry, ticket, revision);
        let current = prepared.review.map(|r| r.current.declarations);
        self.previews.insert_center(CenterReview {
            view,
            current,
            package,
        })
    }

    /// Apply a PluginCenterConfirm for the exact plugin ID, returning Result<()>
    /// once the local package transaction and runtime activation have completed.
    pub(super) async fn confirm_center(
        &self,
        id: &str,
        request: PluginCenterConfirm,
    ) -> Result<()> {
        let _gate = self.operations.lock().await;
        let approved = self
            .previews
            .take_center(validate_plugin_dir(id)?, request)?;
        let (_, prepared) = self
            .prepare_center(approved.package, approved.view.ticket)
            .await?;
        let prior = prepared.review.as_ref();
        if prior.map(|r| &r.current.declarations) != approved.current.as_ref()
            || prior.is_some_and(|r| r.view.disabled) != approved.view.disabled
        {
            return Err(stale());
        }
        self.apply_package(id, prepared.candidate.directory, prepared.review)
            .await
    }
}
