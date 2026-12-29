use crate::domain::validate_plugin_id;
use ark_common::{ArkError, Result, RunId};
use std::collections::BTreeSet;
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const INSTALL_MAX_ENTRIES: usize = 20_000;
const INSTALL_MAX_BYTES: u64 = 128 * 1024 * 1024;
const MAX_DEPTH: usize = 64;
pub(super) const INVENTORY: &str = ".ark-package-files.json";

/// A directory chosen by a caller must not depend on arkd's working directory.
/// Accepts &Path and returns Result<PathBuf> without following a root link.
pub(super) fn absolute_existing_dir(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(
            ArkError::validation("plugin source must be an absolute path")
                .with_detail("plugin_source_not_absolute"),
        );
    }
    if !directory(path)? {
        return Err(ArkError::validation("plugin source must be a directory")
            .with_detail("plugin_source_not_directory"));
    }
    Ok(path.to_path_buf())
}

fn linked(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Directory junctions and other Windows reparse points are not
        // necessarily reported as symbolic links by FileType.
        if metadata.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.is_file() && metadata.nlink() > 1 {
            return true;
        }
    }
    metadata.is_symlink()
}

/// Read an &Path without accepting a link or special file.
/// Returns Ok(None) only on an actual missing path.
pub(super) fn metadata(path: &Path) -> Result<Option<Metadata>> {
    let info = match fs::symlink_metadata(path) {
        Ok(info) => info,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    if linked(&info) || !(info.is_dir() || info.is_file()) {
        return Err(ArkError::validation(
            "links and special files are not allowed in plugin packages",
        )
        .with_detail("plugin_source_symlink"));
    }
    Ok(Some(info))
}

/// Validate a host directory (&Path). Returns Result<bool> for its presence.
pub(super) fn directory(path: &Path) -> Result<bool> {
    match metadata(path)? {
        None => Ok(false),
        Some(info) if info.is_dir() => Ok(true),
        Some(_) => Err(ArkError::conflict("expected a plugin directory")
            .with_detail("plugin_directory_conflict")),
    }
}

/// Root names owned by the host or compiled-in stores. Paths are matched
/// case-insensitively so a package remains safe when moved to Windows.
pub(super) fn reserved(relative: &Path) -> bool {
    let Some(name) = relative.iter().next().and_then(|p| p.to_str()) else {
        return false;
    };
    [
        INVENTORY,
        ".disabled",
        "provision-state.json",
        "provision-state.json.tmp",
        "memories",
        "memories.index",
        "memories.index.tmp",
        ".ark-packages",
        ".ark-previews",
    ]
    .iter()
    .any(|item| name.trim_end_matches([' ', '.']).eq_ignore_ascii_case(item))
}

#[derive(Default)]
struct CopyBudget {
    visited: usize,
    entries: usize,
    bytes: u64,
}

fn too_large() -> ArkError {
    ArkError::validation("plugin copy exceeds its size, depth or entry budget")
        .with_detail("plugin_source_too_large")
}

impl CopyBudget {
    fn file(&mut self, from: &Path, to: &Path, size: u64) -> Result<()> {
        let remaining = INSTALL_MAX_BYTES - self.bytes;
        if size > remaining {
            return Err(too_large());
        }
        let mut input = fs::OpenOptions::new();
        input.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            input.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
        }
        let input = input.open(from)?;
        let actual = input.metadata()?;
        if !actual.is_file() || linked(&actual) {
            return Err(ArkError::validation("plugin source changed during copy"));
        }
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut output = File::create_new(to)?;
        // Stat alone would not constrain a file still being written.
        let copied = io::copy(&mut input.take(remaining + 1), &mut output)?;
        if copied > remaining {
            return Err(too_large());
        }
        if copied != size {
            return Err(ArkError::conflict("plugin source changed during copy"));
        }
        self.bytes += copied;
        Ok(())
    }

    fn walk(
        &mut self,
        source: &Path,
        target: &Path,
        base: &Path,
        include: &mut impl FnMut(&Path, bool) -> Result<bool>,
    ) -> Result<()> {
        if base.components().count() > MAX_DEPTH {
            return Err(too_large());
        }
        for entry in fs::read_dir(source.join(base))? {
            let entry = entry?;
            // A full installed tree also has the previous package and host
            // metadata. Neither should consume the private-data copy budget.
            self.visited += 1;
            if self.visited > 2 * INSTALL_MAX_ENTRIES + 4 {
                return Err(too_large());
            }
            let relative = base.join(entry.file_name());
            let info = metadata(&entry.path())?
                .ok_or_else(|| ArkError::conflict("plugin source changed during copy"))?;
            if include(&relative, info.is_dir())? {
                self.entries += 1;
                if self.entries > INSTALL_MAX_ENTRIES {
                    return Err(too_large());
                }
                let to = target.join(&relative);
                if info.is_dir() {
                    fs::create_dir_all(to)?;
                } else {
                    self.file(&entry.path(), &to, info.len())?;
                }
            }
            if info.is_dir() {
                // An installed package directory may also contain private data.
                self.walk(source, target, &relative, include)?;
            }
        }
        Ok(())
    }
}

/// Copy selected entries from &Path to &Path. A false predicate skips the
/// entry itself but still visits children. Returns Result<()>.
pub(super) fn copy_selected(
    source: &Path,
    target: &Path,
    mut include: impl FnMut(&Path, bool) -> Result<bool>,
) -> Result<()> {
    if !directory(source)? || !directory(target)? {
        return Err(ArkError::not_found("plugin copy directory is missing"));
    }
    CopyBudget::default().walk(source, target, Path::new(""), &mut include)
}

/// Copy a clean source (&Path) into a root (&Path) under a validated id (&str).
/// Returns Result<(PathBuf, BTreeSet<PathBuf>)> with the package-owned entries.
pub(super) fn copy_package(
    source: &Path,
    root: &Path,
    plugin_id: &str,
) -> Result<(PathBuf, BTreeSet<PathBuf>)> {
    validate_plugin_id(plugin_id)?;
    absolute_existing_dir(source)?;
    if !directory(root)? {
        fs::create_dir_all(root)?;
    }
    if root.canonicalize()?.starts_with(source.canonicalize()?) {
        return Err(
            ArkError::validation("plugin source contains the plugin root")
                .with_detail("plugin_source_contains_root"),
        );
    }
    let destination = root.join(plugin_id);
    if metadata(&destination)?.is_some() {
        return Err(
            ArkError::conflict("plugin already installed").with_detail("plugin_already_installed")
        );
    }
    let staging = root.join(format!(".installing-{}", RunId::new()));
    fs::create_dir(&staging)?;
    let mut inventory = BTreeSet::new();
    let copied = copy_selected(source, &staging, |path, _| {
        if reserved(path) {
            return Err(ArkError::validation("package contains a host-owned path")
                .with_detail("plugin_reserved_path"));
        }
        inventory.insert(path.to_owned());
        Ok(true)
    })
    .and_then(|()| fs::rename(&staging, &destination).map_err(ArkError::from));
    if let Err(err) = copied {
        let _ = fs::remove_dir_all(&staging);
        return Err(err);
    }
    Ok((destination, inventory))
}

/// Publish a preview copy from source and root (&Path), and id (&str).
/// Returns Result<PathBuf> for the immutable preview directory.
pub(super) fn copy_into_root(source: &Path, root: &Path, plugin_id: &str) -> Result<PathBuf> {
    copy_package(source, root, plugin_id).map(|(dir, _)| dir)
}
