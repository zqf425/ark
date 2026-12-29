use super::{
    permissions, read_one, DirectoryManifest, PluginUpgradeKind, PluginUpgradePreview,
    PluginUpgradeRequest, ScannedPlugin, DISABLED_MARKER,
};
use crate::service::host::{absolute_existing_dir, copy_into_root};
use ark_common::{ArkError, Result, RunId};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

const CACHE: &str = ".ark-previews";
const LIFETIME: Duration = Duration::from_secs(600);
const LIMIT: usize = 8;

pub(super) fn stale() -> ArkError {
    ArkError::conflict("review the plugin package again").with_detail("plugin_upgrade_stale")
}

fn storage(error: std::io::Error) -> ArkError {
    ArkError::store(format!("plugin staging failed: {error}"))
}

fn child_root(root: &Path) -> Result<PathBuf> {
    let cache = root.join(CACHE);
    if !cache.exists() {
        std::fs::create_dir(&cache).map_err(storage)?;
    }
    if cache
        .symlink_metadata()
        .map_err(storage)?
        .file_type()
        .is_symlink()
        || cache.canonicalize().map_err(storage)?.parent()
            != Some(root.canonicalize().map_err(storage)?.as_path())
    {
        return Err(ArkError::validation("invalid preview directory"));
    }
    cache.canonicalize().map_err(storage)
}

// Only a host-generated UUID child can belong to an expired review.
pub(in crate::service::host) fn clean_previews(root: &Path) -> Result<()> {
    if !root.join(CACHE).exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(child_root(root)?).map_err(storage)? {
        let entry = entry.map_err(storage)?;
        if entry.file_type().map_err(storage)?.is_dir()
            && entry.file_name().to_string_lossy().parse::<RunId>().is_ok()
        {
            std::fs::remove_dir_all(entry.path()).map_err(storage)?;
        }
    }
    Ok(())
}

struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        let folder = self.0.clone();
        let cleanup = move || {
            let _ = std::fs::remove_dir_all(folder);
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(cleanup);
        } else {
            cleanup();
        }
    }
}

pub(in crate::service::host) struct Review {
    pub(super) view: PluginUpgradePreview,
    pub(super) current: ScannedPlugin,
    package: DirectoryManifest,
    folder: Staging,
    expires: Instant,
}

impl Review {
    pub(super) fn prepare(root: &Path, id: &str, source: &Path) -> Result<(Self, ScannedPlugin)> {
        let installed = root.join(id);
        if !installed.is_dir() {
            return Err(ArkError::not_found("plugin is not installed"));
        }
        let current = read(&installed)?;
        let source = absolute_existing_dir(source)?;
        if source
            .canonicalize()
            .map_err(storage)?
            .starts_with(root.canonicalize().map_err(storage)?)
        {
            return Err(ArkError::validation(
                "choose a package outside the installed plugins directory",
            ));
        }
        let ticket = RunId::new();
        let path = child_root(root)?.join(ticket.to_string());
        std::fs::create_dir(&path).map_err(storage)?;
        let folder = Staging(path);
        let path = copy_into_root(&source, &folder.0, id)?;
        let candidate = checked_source(&path)?;
        let old = &current.manifest.version;
        let new = &candidate.manifest.version;
        let kind = match new.cmp(old) {
            Ordering::Less => PluginUpgradeKind::Downgrade,
            Ordering::Equal => PluginUpgradeKind::Reinstall,
            Ordering::Greater => PluginUpgradeKind::Upgrade,
        };
        let (added_permissions, removed_permissions) =
            permissions::changes(&current.declarations, &candidate.declarations);
        let view = PluginUpgradePreview {
            plugin_id: id.to_string(),
            current_version: old.to_string(),
            target_version: new.to_string(),
            kind,
            added_permissions,
            removed_permissions,
            disabled: installed.join(DISABLED_MARKER).is_file(),
            ticket,
        };
        Ok((
            Self {
                view,
                current,
                package: candidate.declarations.clone(),
                folder,
                expires: Instant::now() + LIFETIME,
            },
            candidate,
        ))
    }

    pub(super) fn recheck(&self, root: &Path) -> Result<ScannedPlugin> {
        let id = &self.view.plugin_id;
        let current = root.join(id);
        let staged = checked_source(&self.folder.0.join(id))?;
        if self.expires <= Instant::now()
            || read(&current)?.declarations != self.current.declarations
            || staged.declarations != self.package
            || current.join(DISABLED_MARKER).is_file() != self.view.disabled
        {
            return Err(stale());
        }
        Ok(staged)
    }
}

fn read(path: &Path) -> Result<ScannedPlugin> {
    read_one(path).map_err(|d| ArkError::validation(d.detail).with_detail(d.kind))
}

fn checked_source(path: &Path) -> Result<ScannedPlugin> {
    let candidate = read(path)?;
    crate::service::apps::load(path, &candidate.declarations)?;
    Ok(candidate)
}

#[derive(Default)]
pub(in crate::service::host) struct Previews(Arc<Mutex<BTreeMap<String, Review>>>);

impl Previews {
    pub(in crate::service::host) fn discard(&self, id: &str) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
    }

    pub(super) fn insert(&self, review: Review) -> Result<PluginUpgradePreview> {
        let view = review.view.clone();
        let id = view.plugin_id.clone();
        let mut pending = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        pending.retain(|_, r| r.expires > Instant::now());
        if pending.len() >= LIMIT && !pending.contains_key(&id) {
            return Err(ArkError::conflict("too many pending plugin updates"));
        }
        pending.insert(id.clone(), review);
        let cache = Arc::downgrade(&self.0);
        let ticket = view.ticket;
        tokio::spawn(async move {
            tokio::time::sleep(LIFETIME).await;
            if let Some(cache) = cache.upgrade() {
                let mut pending = cache.lock().unwrap_or_else(PoisonError::into_inner);
                if pending.get(&id).is_some_and(|r| r.view.ticket == ticket) {
                    pending.remove(&id);
                }
            }
        });
        Ok(view)
    }

    pub(super) fn take(&self, id: &str, request: PluginUpgradeRequest) -> Result<Review> {
        let mut pending = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let view = &pending.get(id).ok_or_else(stale)?.view;
        if view.ticket != request.ticket {
            return Err(stale());
        }
        if view.kind != request.confirm
            || !view.added_permissions.is_empty() && !request.accept_permissions
        {
            return Err(ArkError::validation(
                "explicit version and permission confirmation required",
            )
            .with_detail("plugin_upgrade_confirmation_required"));
        }
        pending.remove(id).ok_or_else(stale)
    }
}
