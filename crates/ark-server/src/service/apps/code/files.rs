//! The model works with relative regular files. It has no shell or filesystem handle.
use super::*;
use std::fs::{self, Metadata};
use std::io::Read;
use std::path::{Path, PathBuf};

pub(super) type Snapshot = BTreeMap<String, Option<String>>;
pub(super) const FILE_LIMIT: u64 = 64000;

fn forbidden(name: &str) -> bool {
    let lower = name.to_lowercase();
    let base = lower.split('.').next().unwrap_or_default();
    name.is_empty()
        || name.len() > 200
        || name.starts_with('.')
        || name.trim() != name
        || name.ends_with('.')
        || name
            .chars()
            .any(|c| c.is_control() || "\\:<>\"|?*".contains(c))
        || matches!(
            base,
            "con"
                | "prn"
                | "aux"
                | "nul"
                | "conin$"
                | "conout$"
                | "id_rsa"
                | "id_ed25519"
                | "credentials"
                | "secrets"
        )
        || ["com", "lpt"].iter().any(|prefix| {
            base.strip_prefix(prefix)
                .is_some_and(|s| s.len() <= 2 && s.chars().next().is_some_and(char::is_numeric))
        })
        || matches!(
            lower.as_str(),
            "node_modules" | "target" | "dist" | "__pycache__" | "vendor"
        )
        || [".key", ".pem", ".pfx", ".p12", ".env"]
            .iter()
            .any(|ext| lower.ends_with(ext))
}

pub(super) fn check_name(name: &str) -> Result<()> {
    if name.len() > 512 || name.split('/').count() > 24 || name.split('/').any(forbidden) {
        return Err(ArkError::validation("invalid or protected code path"));
    }
    Ok(())
}

fn link(info: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        info.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        info.file_type().is_symlink()
    }
}

// Mirror paths are generated from validated directory, ticket and task identifiers.
// Still check every existing component, including ancestors replaced since approval.
pub(super) fn location(root: &Path, relative: &str) -> Result<PathBuf> {
    if root.canonicalize()? != root {
        return Err(ArkError::conflict("workspace changed"));
    }
    let mut path = root.to_path_buf();
    for part in relative.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains(['\\', ':']) {
            return Err(ArkError::validation("invalid run path"));
        }
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(m) if link(&m) || (!m.is_file() && !m.is_dir()) => {
                return Err(ArkError::validation(
                    "links and special files are not allowed",
                ))
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    Ok(path)
}

pub(super) fn source(root: &Path, name: &str) -> Result<Option<String>> {
    check_name(name)?;
    let path = location(root, name)?;
    if !path.try_exists()? {
        return Ok(None);
    }
    let mut text = String::new();
    fs::File::open(path)?
        .take(FILE_LIMIT + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > FILE_LIMIT || text.contains('\0') || text.starts_with('\u{feff}') {
        return Err(ArkError::validation(
            "expected bounded UTF-8 text without BOM",
        ));
    }
    Ok(Some(text))
}

pub(super) fn list(root: &Path, name: &str) -> Result<String> {
    let dir = if name.is_empty() || name == "." {
        root.to_path_buf()
    } else {
        check_name(name)?;
        location(root, name)?
    };
    let mut names = Vec::new();
    for item in fs::read_dir(dir)?.take(2000) {
        let Ok(item) = item else { continue };
        let n = item.file_name().to_string_lossy().into_owned();
        if forbidden(&n) {
            continue;
        }
        let info = fs::symlink_metadata(item.path())?;
        if link(&info) {
            continue;
        }
        if info.is_dir() {
            names.push(format!("{n}/"))
        } else if info.is_file() {
            names.push(n)
        }
    }
    names.sort();
    Ok(ark_common::truncate_utf8(&names.join("\n"), 16 * 1024).to_string())
}

pub(super) fn capture(root: &Path, scope: &[String]) -> Result<Snapshot> {
    let mut total = 0;
    let mut files = Snapshot::new();
    for name in scope {
        let text = source(root, name)?;
        total += text.as_deref().unwrap_or_default().len();
        if total > 512 * 1024 {
            return Err(ArkError::validation("code scope exceeds 512 KiB"));
        }
        files.insert(name.clone(), text);
    }
    Ok(files)
}

pub(super) fn compare(root: &Path, expected: &Snapshot) -> Result<()> {
    for (path, before) in expected {
        if &source(root, path)? != before {
            return Err(ArkError::conflict(format!("workspace changed: {path}")));
        }
    }
    Ok(())
}

/// A prepared batch is durable before the first write. On interrupted batches
/// each target must still be either the approved input or the exact output.
pub(super) fn apply(run: &mut Run, check: impl Fn() -> Result<()>) -> Result<()> {
    let root = run.root();
    for (file, prior) in &run.expected {
        let now = source(&root, file)?;
        if &now != prior
            && !(run.pending.contains_key(file) && now.as_ref() == run.pending.get(file))
        {
            return Err(ArkError::conflict(format!("unverified edit: {file}")));
        }
    }
    for (file, content) in &run.pending {
        check()?;
        let now = source(&root, file)?;
        if now.as_ref() == Some(content) {
            continue;
        }
        if run.expected.get(file) != Some(&now) {
            return Err(ArkError::conflict("concurrent code edit"));
        }
        let target = location(&root, file)?;
        check()?;
        ark_common::write_text_atomic(&target, content)?;
    }
    for (file, content) in std::mem::take(&mut run.pending) {
        run.expected.insert(file, Some(content));
    }
    compare(&root, &run.expected)?;
    run.go("verify", "running");
    Ok(())
}

// A readable, bounded summary for the trusted dialog. It is never used as
// input for applying edits. Include line endings when finding changed spans.
pub(super) fn changes(original: &Snapshot, current: &Snapshot) -> String {
    use std::fmt::Write;
    let mut text = String::new();
    for (path, now) in current {
        let old = original.get(path).and_then(Option::as_deref).unwrap_or("");
        let new = now.as_deref().unwrap_or("");
        if old == new {
            continue;
        }
        let a: Vec<_> = old.split_inclusive('\n').collect();
        let b: Vec<_> = new.split_inclusive('\n').collect();
        let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
        let tail = a[head..]
            .iter()
            .rev()
            .zip(b[head..].iter().rev())
            .take_while(|(x, y)| x == y)
            .count();
        let from = &a[head..a.len() - tail];
        let to = &b[head..b.len() - tail];
        let _ = writeln!(
            text,
            "--- {path}\n+++ {path}\n@@ -{},{} +{},{} @@",
            head + 1,
            from.len(),
            head + 1,
            to.len()
        );
        for (prefix, lines) in [('-', from), ('+', to)] {
            for line in lines {
                let _ = writeln!(text, "{prefix}{}", line.trim_end_matches('\n'));
                if !line.ends_with('\n') {
                    text.push_str("\\ No newline at end of file\n")
                }
                if text.len() > 128 * 1024 {
                    text.push_str("…\n");
                    return text;
                }
            }
        }
    }
    text
}
