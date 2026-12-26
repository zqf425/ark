use ark_common::{ArkError, Result};
use std::path::{Path, PathBuf};

/// Copy budget for one install. A source directory is a manifest plus optional
/// assets; anything larger is a mistake (or a `node_modules` tree) and would
/// block the daemon while it is copied.
const INSTALL_MAX_ENTRIES: usize = 20_000;
const INSTALL_MAX_BYTES: u64 = 128 * 1024 * 1024;

/// Reject a source path that is not an existing absolute directory.
///
/// Absolute only: a relative path would resolve against the *daemon's* working
/// directory, which is not where the user picked it, so a typo would silently
/// install a different directory or fail for a confusing reason.
///
/// Takes the selected `&Path` and returns `Result<PathBuf>` for the source directory.
pub(super) fn absolute_existing_dir(path: &Path) -> Result<PathBuf> {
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
///
/// Takes source and plugin root paths (`&Path`) and the validated plugin ID (`&str`).
/// Returns `Result<PathBuf>` for the published directory.
pub(super) fn copy_into_root(source: &Path, root: &Path, plugin_id: &str) -> Result<PathBuf> {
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
