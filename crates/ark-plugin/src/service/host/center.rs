//! Official GitHub catalog. Resolve a branch only when refreshing the index.
//! All later reads use the commit and validated names from that snapshot.
mod cache;
mod index;

use super::{read_one, PluginHost, DISABLED_MARKER};
use crate::domain::manifest::Version;
use ark_common::{ArkError, ArkErrorCode, Result};
use ark_contract::{
    PluginCenterCatalog, PluginCenterConfirm, PluginCenterEntry, PluginCenterPreview,
    PluginHostReport,
};
use ark_ports::{CenterFile, PluginCenterService};
use async_trait::async_trait;
use cache::Snapshot;
use chrono::Utc;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;

const REPOSITORY: &str = "zqf425/ark-plugins";
const MAX_PACKAGE: usize = 16 * 1024 * 1024;
const MAX_DOC: usize = 256 * 1024;
const MAX_IMAGE: usize = 2 * 1024 * 1024;

fn invalid() -> ArkError {
    ArkError::validation("invalid plugin catalog, file or digest")
        .with_detail("plugin_center_invalid")
}

fn offline() -> ArkError {
    ArkError::new(
        ArkErrorCode::RuntimeUnavailable,
        "plugin repository unavailable",
    )
    .with_detail("plugin_center_offline")
}

fn valid_revision(s: &str) -> bool {
    s.len() == 40
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn check_file(entry: &PluginCenterEntry, name: &str, bytes: &[u8]) -> Result<()> {
    let valid = match name {
        "package.zip" => bytes.len() <= MAX_PACKAGE && digest(bytes) == entry.sha256,
        "README.md" | "CHANGELOG.md" => {
            bytes.len() <= MAX_DOC && !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok()
        }
        path if entry.icon.as_deref() == Some(path)
            || entry.screenshots.iter().any(|s| s == path) =>
        {
            bytes.len() <= MAX_IMAGE
                && bytes.len() >= 33
                && bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
                && [16, 20].iter().all(|&offset| {
                    let dimension = &bytes[offset..offset + 4];
                    (1..=4096).contains(&u32::from_be_bytes(dimension.try_into().unwrap()))
                })
        }
        _ => false,
    };
    if valid && !bytes.is_empty() {
        Ok(())
    } else {
        Err(invalid())
    }
}

pub(super) struct Center {
    root: PathBuf,
    version: Version,
    snapshot: tokio::sync::RwLock<Option<Arc<Snapshot>>>,
    refresh: Mutex<()>,
    // Bound memory for concurrent downloads, independently of lifecycle mutations.
    transfers: tokio::sync::Semaphore,
}

impl PluginHost {
    /// Configure the catalog cache (PathBuf) and actual product version (&str).
    /// Returns Result<Self>. Construction does not access disk or GitHub.
    pub fn with_plugin_center(mut self, root: PathBuf, version: &str) -> Result<Self> {
        self.center = Some(Center {
            root,
            version: Version::parse(version)?,
            snapshot: tokio::sync::RwLock::new(None),
            refresh: Mutex::new(()),
            transfers: tokio::sync::Semaphore::new(4),
        });
        Ok(self)
    }

    fn market(&self) -> Result<&Center> {
        self.center.as_ref().ok_or_else(offline)
    }

    async fn remote_file(&self, revision: &str, path: &str, limit: usize) -> Result<Vec<u8>> {
        let api =
            format!("https://api.github.com/repos/{REPOSITORY}/contents/{path}?ref={revision}");
        let raw = format!("https://raw.githubusercontent.com/{REPOSITORY}/{revision}/{path}");
        // Some networks allow the GitHub API but not the raw content domain.
        match self.http.repository_bytes(&raw, limit).await {
            Ok(bytes) => Ok(bytes),
            Err(_) => self.http.repository_bytes(&api, limit).await,
        }
    }

    async fn fetch_index(&self) -> Result<Snapshot> {
        // Actions publishes the source commit in the index. A cold start only
        // needs one public file, even if the GitHub REST quota is exhausted.
        let bytes = self
            .remote_file("main", "catalog.json", cache::INDEX_BYTES)
            .await?;
        let data = String::from_utf8(bytes).map_err(|_| invalid())?;
        let (revision, entries) = index::parse(&data)?;
        Ok(Snapshot {
            revision,
            fetched_at: Utc::now(),
            data,
            entries,
        })
    }

    async fn snapshot(&self, refresh: bool) -> Result<(Arc<Snapshot>, bool)> {
        let center = self.market()?;
        // Cached details and downloads stay available during a slow refresh.
        if !refresh {
            if let Some(current) = center.snapshot.read().await.as_ref() {
                return Ok((current.clone(), current.stale()));
            }
        }
        let _refresh = center.refresh.lock().await;
        let mut cached = center.snapshot.read().await.clone();
        if cached.is_none() {
            cached = cache::load(center.root.clone()).await.map(Arc::new);
            *center.snapshot.write().await = cached.clone();
        }
        if !refresh {
            if let Some(current) = &cached {
                return Ok((current.clone(), current.stale()));
            }
        }
        match self.fetch_index().await {
            Ok(value) => {
                let value = Arc::new(value);
                cache::save_index(center.root.clone(), value.clone()).await;
                *center.snapshot.write().await = Some(value.clone());
                Ok((value, false))
            }
            Err(error) => cached.map(|s| (s, true)).ok_or(error),
        }
    }

    async fn installed_entries(
        &self,
        mut entries: Vec<PluginCenterEntry>,
    ) -> Result<Vec<PluginCenterEntry>> {
        let current = &self.market()?.version;
        // Never perform directory reads while holding the registry lock.
        {
            let registry = self.lock();
            for entry in &mut entries {
                entry.compatible = Version::parse(&entry.min_ark_version)? <= *current;
                entry.installed_version =
                    registry.manifest(&entry.id).map(|m| m.version.to_string());
            }
        }
        let root = self.root.clone();
        self.blocking(move || {
            for entry in &mut entries {
                if entry.installed_version.is_none() {
                    let dir = root.join(&entry.id);
                    if dir.join(DISABLED_MARKER).is_file() {
                        entry.disabled = true;
                        entry.installed_version = read_one(&dir)
                            .ok()
                            .map(|item| item.manifest.version.to_string());
                    }
                }
                if let Some(version) = &entry.installed_version {
                    entry.update_available =
                        Version::parse(&entry.version)? > Version::parse(version)?;
                }
            }
            Ok(entries)
        })
        .await
    }

    async fn asset(
        &self,
        entry: &PluginCenterEntry,
        rev: &str,
        file: CenterFile,
    ) -> Result<Vec<u8>> {
        let (name, limit) = match file {
            CenterFile::Package => ("package.zip".to_string(), MAX_PACKAGE),
            CenterFile::Readme => ("README.md".to_string(), MAX_DOC),
            CenterFile::Changelog if entry.has_changelog => ("CHANGELOG.md".to_string(), MAX_DOC),
            CenterFile::Image(path)
                if entry.icon.as_ref() == Some(&path) || entry.screenshots.contains(&path) =>
            {
                (path, MAX_IMAGE)
            }
            _ => return Err(ArkError::not_found("plugin asset not listed")),
        };
        let center = self.market()?;
        let path = format!("{}/{}", entry.directory, name);
        let key = digest(format!("{rev}/{path}").as_bytes());
        if let Some(data) = cache::get(center.root.clone(), key.clone(), limit).await {
            if check_file(entry, &name, &data).is_ok() {
                return Ok(data);
            }
        }
        let bytes = self.remote_file(rev, &path, limit).await?;
        check_file(entry, &name, &bytes)?;
        cache::save(center.root.clone(), key, bytes.clone()).await;
        Ok(bytes)
    }
}

#[async_trait]
impl PluginCenterService for PluginHost {
    async fn catalog(&self, refresh: bool) -> Result<PluginCenterCatalog> {
        let (snapshot, stale) = self.snapshot(refresh).await?;
        let plugins = self.installed_entries(snapshot.entries.clone()).await?;
        Ok(PluginCenterCatalog {
            repository: REPOSITORY.to_string(),
            revision: snapshot.revision.clone(),
            fetched_at: snapshot.fetched_at.to_rfc3339(),
            stale,
            plugins,
        })
    }

    async fn entry(&self, id: &str, revision: &str) -> Result<PluginCenterEntry> {
        let (snapshot, _) = self.snapshot(false).await?;
        if snapshot.revision != revision {
            return Err(
                ArkError::conflict("plugin catalog changed; refresh the catalog")
                    .with_detail("plugin_center_stale"),
            );
        }
        let entry = snapshot
            .entries
            .iter()
            .find(|e| e.id == id)
            .cloned()
            .ok_or_else(|| ArkError::not_found("plugin not in catalog"))?;
        self.installed_entries(vec![entry])
            .await?
            .pop()
            .ok_or_else(invalid)
    }

    async fn file(&self, id: &str, revision: &str, file: CenterFile) -> Result<Vec<u8>> {
        let entry = self.entry(id, revision).await?;
        let _permit = self
            .market()?
            .transfers
            .acquire()
            .await
            .map_err(|_| offline())?;
        let package = matches!(file, CenterFile::Package);
        let bytes = self.asset(&entry, revision, file).await?;
        if package {
            self.check_center_package(entry, bytes).await
        } else {
            Ok(bytes)
        }
    }

    async fn preview(&self, id: &str, revision: &str) -> Result<PluginCenterPreview> {
        let entry = self.entry(id, revision).await?;
        if !entry.compatible {
            return Err(ArkError::conflict("a newer version of ark is required")
                .with_detail("plugin_center_incompatible"));
        }
        let _permit = self
            .market()?
            .transfers
            .acquire()
            .await
            .map_err(|_| offline())?;
        let bytes = self.asset(&entry, revision, CenterFile::Package).await?;
        self.preview_center(entry, revision.to_owned(), bytes).await
    }

    async fn confirm(&self, id: &str, request: PluginCenterConfirm) -> Result<PluginHostReport> {
        self.confirm_center(id, request).await?;
        Ok(self.host_report())
    }
}

#[cfg(test)]
mod tests;
