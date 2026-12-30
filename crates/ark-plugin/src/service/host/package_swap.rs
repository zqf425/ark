//! Per-plugin directory transactions. The host serializes lifecycle calls and
//! quiesces the previous registration before switching the directory.
//!
//! staging -> pending arms rollback before the first live rename.
//! pending -> committed is the only commit point. Recovery undoes pending
//! transactions and only finishes garbage collection for committed ones.

use super::install_copy::{copy_package, copy_selected, directory, metadata, reserved, INVENTORY};
use crate::domain::{sanitize_relative, validate_plugin_id};
use crate::service::directory::{read_one, DISABLED_MARKER, MANIFEST_FILE};
use ark_common::{ArkError, Result, RunId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

const PACKAGES: &str = ".ark-packages";
const MAX_INDEX_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Inventory {
    release: RunId,
    entries: BTreeSet<PathBuf>,
}

fn inventory(dir: &Path) -> Result<Option<Inventory>> {
    let path = dir.join(INVENTORY);
    let Some(info) = metadata(&path)? else {
        return Ok(None);
    };
    if !info.is_file() || info.len() > MAX_INDEX_BYTES {
        return Err(ArkError::validation("invalid package inventory"));
    }
    Ok(Some(serde_json::from_reader(
        File::open(path)?.take(MAX_INDEX_BYTES),
    )?))
}

// Older installations have no ownership record. A sibling of a declared
// asset may be private user data, even inside ui/ or prompts/.
fn legacy_assets(dir: &Path) -> Result<BTreeSet<PathBuf>> {
    let mut assets = BTreeSet::new();
    if metadata(&dir.join(MANIFEST_FILE))?
        .is_some_and(|m| m.is_file() && m.len() <= MAX_INDEX_BYTES)
    {
        if let Ok(plugin) = read_one(dir) {
            for page in plugin.declarations.ui.pages {
                if let Some(bundle) = page.bundle.and_then(|s| sanitize_relative(&s).ok()) {
                    assets.insert(bundle);
                }
            }
            if let Some(code) = plugin.declarations.code {
                // Code paths are exact, package-relative names checked by read_one.
                assets.insert(PathBuf::from(code.skill));
                for (_, role) in code.roles.entries() {
                    assets.insert(PathBuf::from(role));
                }
            }
            if let Some(agent) = plugin.declarations.agent {
                for action in agent.actions {
                    if let Ok(prompt) = sanitize_relative(&action.prompt) {
                        assets.insert(prompt);
                    }
                }
            }
        }
    }
    Ok(assets)
}

fn matches_package(existing: &Path, incoming: &Path) -> Result<bool> {
    let Some(file) = metadata(incoming)? else {
        return Ok(false);
    };
    if !file.is_file() || file.len() != fs::metadata(existing)?.len() {
        return Ok(false);
    }
    let mut a = File::open(existing)?;
    let mut b = File::open(incoming)?;
    let (mut left, mut right) = ([0u8; 8192], [0u8; 8192]);
    let mut remaining = file.len();
    while remaining > 0 {
        let n = remaining.min(left.len() as u64) as usize;
        a.read_exact(&mut left[..n])?;
        b.read_exact(&mut right[..n])?;
        if left[..n] != right[..n] {
            return Ok(false);
        }
        remaining -= n as u64;
    }
    Ok(a.read(&mut left[..1])? == 0 && b.read(&mut right[..1])? == 0)
}

enum DataSource {
    Upgrade,
    Uninstall,
    Retained,
}

fn preserve(
    from: &Path,
    to: &Path,
    incoming: &mut BTreeSet<PathBuf>,
    source: DataSource,
) -> Result<()> {
    let owned = if matches!(source, DataSource::Retained) {
        BTreeSet::new()
    } else if let Some(index) = inventory(from)? {
        index.entries
    } else {
        legacy_assets(from)?
    };
    copy_selected(from, to, |path, is_dir| {
        let name = path.iter().next().and_then(|s| s.to_str()).unwrap_or("");
        let matches = |key: &str| name == key || (cfg!(windows) && name.eq_ignore_ascii_case(key));
        if matches(INVENTORY) || matches(MANIFEST_FILE) {
            return Ok(false);
        }
        if [
            DISABLED_MARKER,
            "provision-state.json",
            "provision-state.json.tmp",
        ]
        .iter()
        .any(|name| matches(name))
        {
            return Ok(matches!(source, DataSource::Upgrade));
        }
        if !reserved(path) && owned.contains(path) {
            return Ok(false);
        }
        // A collision must never silently turn private data into package-owned
        // content, even if both files happen to have the same bytes today.
        if metadata(&to.join(path))?.is_some() {
            incoming.remove(path);
            if is_dir && directory(&to.join(path))? {
                return Ok(false);
            }
            if !is_dir && matches_package(&from.join(path), &to.join(path))? {
                return Ok(false);
            }
            return Err(ArkError::conflict(format!(
                "package conflicts with private data: {}",
                path.display()
            ))
            .with_detail("plugin_private_data_conflict"));
        }
        Ok(true)
    })
}

fn ensure_dir(path: &Path) -> Result<()> {
    if !directory(path)? {
        fs::create_dir(path)?;
    }
    Ok(())
}

fn clean(path: &Path) -> Result<()> {
    if directory(path)? {
        fs::remove_dir_all(path)?;
    }
    Ok(())
}

// Cross-volume fallback copies are unsafe here. All paths live under one
// host-controlled root so switching and restoring use directory renames.
fn transfer(from: &Path, to: &Path) -> Result<()> {
    if !directory(from)? || metadata(to)?.is_some() {
        return Err(ArkError::conflict("plugin transaction directory changed"));
    }
    fs::rename(from, to)?;
    Ok(())
}

#[derive(Debug)]
struct Slot {
    live: PathBuf,
    journal: PathBuf,
}

impl Slot {
    fn new(root: &Path, id: &str) -> Result<Self> {
        validate_plugin_id(id)?;
        let packages = root.join(PACKAGES);
        let journal = packages.join(id);
        ensure_dir(root)?;
        ensure_dir(&packages)?;
        ensure_dir(&journal)?;
        Ok(Self {
            live: root.join(id),
            journal,
        })
    }

    fn prepare(&self, replace: bool, stage: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
        self.collect().map_err(recovery_failed)?;
        if directory(&self.journal.join("pending")).map_err(recovery_failed)? {
            return Err(recovery_failed(ArkError::conflict(
                "plugin transaction already pending",
            )));
        }
        if directory(&self.live)? != replace {
            return Err(if replace {
                ArkError::not_found("plugin not installed")
            } else {
                ArkError::conflict("plugin already installed")
                    .with_detail("plugin_already_installed")
            });
        }
        let staging = self.journal.join("staging");
        clean(&staging)?;
        fs::create_dir(&staging)?;
        if let Err(err) =
            stage(&staging).and_then(|()| transfer(&staging, &self.journal.join("pending")))
        {
            let _ = clean(&staging);
            return Err(err);
        }
        Ok(())
    }

    fn stage_package(&self, stage: &Path, source: &Path, id: &str, replace: bool) -> Result<()> {
        let (new, mut entries) = copy_package(source, &stage.join("next"), id)?;
        read_one(&new)
            .map_err(|e| ArkError::validation(e.detail).with_detail("plugin_manifest_invalid"))?;
        let retained = self.journal.join("retained");
        if replace {
            if directory(&retained)? {
                return Err(ArkError::conflict("plugin also has retained private data"));
            }
            preserve(&self.live, &new, &mut entries, DataSource::Upgrade)?;
        } else if directory(&retained)? {
            preserve(&retained, &new, &mut entries, DataSource::Retained)?;
        }
        let release = RunId::new();
        let index = serde_json::to_string(&Inventory { release, entries })?;
        if index.len() as u64 > MAX_INDEX_BYTES {
            return Err(ArkError::validation(
                "package inventory exceeds size budget",
            ));
        }
        ark_common::write_text_atomic(&new.join(INVENTORY), &index)?;
        ark_common::write_text_atomic(&stage.join("release"), &release.to_string())
    }

    fn switch(&self, replace: bool, publish: bool) -> Result<()> {
        let pending = self.journal.join("pending");
        let archive = self.journal.join("retained");
        if directory(&archive)? {
            transfer(&archive, &pending.join("held"))?;
        }
        if replace {
            transfer(&self.live, &pending.join("old"))?;
        }
        if publish {
            transfer(&self.candidate(&pending), &self.live)?;
        }
        Ok(())
    }

    fn candidate(&self, txn: &Path) -> PathBuf {
        txn.join("next")
            .join(self.live.file_name().expect("validated plugin id"))
    }

    fn check_release(&self, pending: &Path) -> Result<()> {
        // A replacement made outside this transaction is never disposable.
        let release = pending.join("release");
        if !metadata(&release)?.is_some_and(|m| m.is_file() && m.len() <= 128)
            || inventory(&self.live)?.map(|x| x.release.to_string())
                != Some(fs::read_to_string(release)?)
        {
            return Err(ArkError::conflict(
                "plugin release changed before commit or rollback",
            ));
        }
        Ok(())
    }

    fn undo(&self) -> Result<()> {
        let pending = self.journal.join("pending");
        if !directory(&pending)? {
            return Ok(());
        }
        let candidate = self.candidate(&pending);
        if directory(&pending.join("next"))? && !directory(&candidate)? && directory(&self.live)? {
            self.check_release(&pending)?;
            transfer(&self.live, &candidate)?;
        }
        let old = pending.join("old");
        if directory(&old)? {
            transfer(&old, &self.live)?;
        }
        let held = pending.join("held");
        if directory(&held)? {
            transfer(&held, &self.journal.join("retained"))?;
        }
        // Disarm before destructive cleanup. A crash during remove_dir_all
        // must not make the restored live directory look like a new release.
        let staging = self.journal.join("staging");
        transfer(&pending, &staging)?;
        let _ = clean(&staging);
        Ok(())
    }

    fn collect(&self) -> Result<()> {
        let committed = self.journal.join("committed");
        if directory(&committed)? {
            let keep = committed.join("keep");
            if directory(&keep)? {
                transfer(&keep, &self.journal.join("retained"))?;
            }
            clean(&committed)?;
        }
        Ok(())
    }
}

#[must_use = "register the candidate, then commit or roll back the directory switch"]
#[derive(Debug)]
pub(super) struct Swap {
    slot: Slot,
    pending: bool,
}

impl Swap {
    fn begin(slot: Slot, replace: bool, publish: bool) -> Result<Self> {
        let swap = Self {
            slot,
            pending: true,
        };
        if let Err(err) = swap.slot.switch(replace, publish) {
            swap.rollback()?;
            return Err(err);
        }
        Ok(swap)
    }

    fn decide(&mut self) -> Result<()> {
        let journal = &self.slot.journal;
        if directory(&journal.join("pending/next"))? != directory(&self.slot.live)? {
            return Err(ArkError::conflict("plugin directory changed before commit"));
        }
        if directory(&self.slot.live)? {
            self.slot.check_release(&journal.join("pending"))?;
        }
        transfer(&journal.join("pending"), &journal.join("committed"))?;
        self.pending = false;
        Ok(())
    }

    /// Commit the registered Swap. Returns Result<()> with the original
    /// directory restored on failure, or a distinct recovery error.
    pub(super) fn commit(mut self) -> Result<()> {
        if let Err(err) = self.decide() {
            self.rollback()?;
            return Err(err);
        }
        // Once committed, cleanup errors cannot invalidate the registration.
        // The next lifecycle operation or startup resumes cleanup.
        let _ = self.slot.collect();
        Ok(())
    }

    /// Restore the original live directory for this Swap. Returns Result<()>
    /// and preserves the journal if the filesystem prevents recovery.
    pub(super) fn rollback(mut self) -> Result<()> {
        self.pending = false;
        self.slot.undo().map_err(recovery_failed)
    }
}

impl Drop for Swap {
    fn drop(&mut self) {
        if self.pending {
            let _ = self.slot.undo();
        }
    }
}

/// Publish an approved package from source (&Path) under root (&Path), id
/// (&str). The replace flag (bool) checks the expected prior installation.
/// Returns Result<Swap> pending the host registration decision.
pub(super) fn publish(root: &Path, id: &str, source: &Path, replace: bool) -> Result<Swap> {
    let slot = Slot::new(root, id)?;
    slot.prepare(replace, |stage| {
        slot.stage_package(stage, source, id, replace)
    })?;
    Swap::begin(slot, replace, true)
}

/// Remove the suspended plugin under root (&Path) and id (&str). Returns
/// Result<()> and retains only private data unless delete_data (bool) is set.
pub(super) fn uninstall(root: &Path, id: &str, delete_data: bool) -> Result<()> {
    let slot = Slot::new(root, id)?;
    slot.prepare(true, |stage| {
        if !delete_data {
            if directory(&slot.journal.join("retained"))? {
                return Err(ArkError::conflict("plugin also has retained private data"));
            }
            let keep = stage.join("keep");
            fs::create_dir(&keep)?;
            preserve(
                &slot.live,
                &keep,
                &mut BTreeSet::new(),
                DataSource::Uninstall,
            )?;
            if fs::read_dir(&keep)?.next().is_none() {
                fs::remove_dir(&keep)?;
            }
        }
        Ok(())
    })?;
    let mut swap = Swap::begin(slot, true, false)?;
    if let Err(err) = swap.decide() {
        swap.rollback()?;
        return Err(err);
    }
    swap.slot.collect().map_err(|err| {
        ArkError::store(format!("plugin uninstalled, cleanup pending: {err}"))
            .with_detail("plugin_cleanup_pending")
    })
}

fn recovery_failed(err: ArkError) -> ArkError {
    ArkError::store(format!("plugin directory requires recovery: {err}"))
        .with_detail("plugin_recovery_failed")
}

/// Recover each journal under root (&Path) before scanning. Returns failures
/// by id so an unreadable backup cannot take down unrelated plugins.
pub(super) fn recover(root: &Path) -> Result<std::collections::BTreeMap<String, ArkError>> {
    let mut failures = std::collections::BTreeMap::new();
    let packages = root.join(PACKAGES);
    if !directory(root)? || !directory(&packages)? {
        return Ok(failures);
    }
    for entry in fs::read_dir(&packages)? {
        let entry = entry?;
        let id = entry.file_name().to_string_lossy().into_owned();
        let outcome = Slot::new(root, &id).and_then(|slot| {
            clean(&slot.journal.join("staging"))?;
            slot.undo()?;
            slot.collect()
        });
        if let Err(error) = outcome {
            failures.insert(id, recovery_failed(error));
        }
    }
    Ok(failures)
}

#[cfg(test)]
mod tests;
