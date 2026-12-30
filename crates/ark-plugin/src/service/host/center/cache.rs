//! A failed write (including a read-only profile) never discards a good
//! network result. No path from Markdown or a plugin id becomes a cache path.
use super::{index, valid_revision, Result};
use ark_common::ArkError;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub(super) const INDEX_BYTES: usize = 2 * 1024 * 1024;
const MAX_CACHE_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Snapshot {
    pub revision: String,
    pub fetched_at: DateTime<Utc>,
    pub data: String,
    #[serde(skip)]
    pub entries: Vec<super::PluginCenterEntry>,
}

impl Snapshot {
    pub(super) fn stale(&self) -> bool {
        !(0..6 * 3600).contains(&(Utc::now() - self.fetched_at).num_seconds())
    }
}

fn read(path: &Path, limit: usize) -> Option<Vec<u8>> {
    use std::io::Read;
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > limit as u64 {
        return None;
    }
    let mut data = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(limit as u64 + 1)
        .read_to_end(&mut data)
        .ok()?;
    (data.len() <= limit).then_some(data)
}

pub(super) async fn load(root: PathBuf) -> Option<Snapshot> {
    tokio::task::spawn_blocking(move || {
        let data = read(&root.join("catalog.json"), INDEX_BYTES * 3)?;
        let mut snapshot: Snapshot = serde_json::from_slice(&data).ok()?;
        if !valid_revision(&snapshot.revision) || snapshot.data.len() > INDEX_BYTES {
            return None;
        }
        let (revision, entries) = index::parse(&snapshot.data).ok()?;
        if revision != snapshot.revision {
            return None;
        }
        snapshot.entries = entries;
        Some(snapshot)
    })
    .await
    .ok()
    .flatten()
}

pub(super) async fn get(root: PathBuf, key: String, limit: usize) -> Option<Vec<u8>> {
    tokio::task::spawn_blocking(move || read(&root.join(key), limit))
        .await
        .ok()
        .flatten()
}

fn store(root: &Path, key: &str, data: &[u8]) -> Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(root)?;
    if !root.symlink_metadata()?.is_dir() {
        return Err(ArkError::store("invalid catalog cache"));
    }
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    file.write_all(data)?;
    file.persist(root.join(key)).map_err(|e| e.error)?;
    Ok(())
}

pub(super) async fn save_index(root: PathBuf, snapshot: std::sync::Arc<Snapshot>) {
    let _ = tokio::task::spawn_blocking(move || {
        if let Ok(bytes) = serde_json::to_vec(snapshot.as_ref()) {
            let _ = store(&root, "catalog.json", &bytes);
        }
    })
    .await;
}

pub(super) async fn save(root: PathBuf, key: String, data: Vec<u8>) {
    let _ = tokio::task::spawn_blocking(move || {
        if store(&root, &key, &data).is_err() {
            return;
        }
        // Evict only our digest-named files, never user-created neighbors.
        let Ok(entries) = std::fs::read_dir(&root) else {
            return;
        };
        let mut total = 0u64;
        let mut files = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.len() != 64 || !name.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            let Ok(m) = entry.metadata() else { continue };
            if !m.is_file() {
                continue;
            }
            total = total.saturating_add(m.len());
            files.push((
                m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                entry.path(),
                m.len(),
            ));
        }
        if total <= MAX_CACHE_BYTES {
            return;
        }
        files.sort_unstable();
        for (_, path, size) in files {
            if total <= MAX_CACHE_BYTES {
                break;
            }
            if std::fs::remove_file(path).is_ok() {
                total = total.saturating_sub(size);
            }
        }
    })
    .await;
}
