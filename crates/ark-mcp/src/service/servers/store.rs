//! Persistence for configured external MCP servers.
//!
//! One JSON file, `<data_dir>/mcp-servers.json`, written through
//! [`ark_common::write_json_file`] so the bytes are UTF-8 without a BOM and the
//! rename is atomic. A BOM in front of a config document is the most common
//! Windows startup failure in this project, so every read goes through
//! [`ark_common::read_json_file`], which strips it.
//!
//! ## Secrets on disk (v1 limitation)
//!
//! `env` and `headers` may contain tokens. v1 stores them in this plain JSON file
//! because there is no OS keyring integration yet. The read path never returns
//! them to the GUI (`McpServerView` has no such fields), but a later revision
//! must move the values into the credential store and keep only references here.

use ark_common::{read_json_file, write_json_file, ArkError, Result};
use ark_contract::McpServerEntry;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// File name used inside the data directory.
pub const FILE_NAME: &str = "mcp-servers.json";
/// Bumped only when the on-disk shape changes incompatibly.
const SCHEMA_VERSION: u32 = 1;

/// On-disk document. The wrapper leaves room for future migrations.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Document {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    servers: Vec<McpServerEntry>,
    // Keep these out of the legacy manual list. A reader that does not
    // understand ownership must never launch them as unmanaged servers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    plugin_servers: Vec<PluginServer>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PluginServer {
    plugin_id: String,
    entry: McpServerEntry,
}

#[derive(Default)]
pub(super) struct Snapshot {
    pub entries: Vec<McpServerEntry>,
    pub owners: BTreeMap<String, String>,
    // Preserve legacy best-effort reads, but never erase skipped records.
    partial: bool,
}

fn unsafe_to_replace() -> ArkError {
    ArkError::conflict("MCP configuration changed or is unreadable; reload before editing")
        .with_detail("mcp_server_document_conflict")
}

/// Read/write handle for `<data_dir>/mcp-servers.json`.
#[derive(Debug, Clone)]
pub(crate) struct ServerStore {
    path: PathBuf,
}

impl ServerStore {
    pub(crate) fn new(data_dir: &Path) -> Self {
        Self {
            path: data_dir.join(FILE_NAME),
        }
    }

    /// Absolute path of the backing file (used by tests and diagnostics).
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn load(&self) -> Result<Snapshot> {
        if !self.path.try_exists()? {
            return Ok(Snapshot::default());
        }
        let document: Document = read_json_file(&self.path).map_err(|_| unsafe_to_replace())?;
        if document.version > SCHEMA_VERSION {
            return Err(unsafe_to_replace());
        }
        let mut snapshot = Snapshot::default();
        let mut entries = BTreeMap::new();
        for entry in document.servers {
            if let Ok(entry) = crate::domain::server_entry::normalize(entry) {
                snapshot.partial |= entries.insert(entry.id.clone(), entry).is_some();
            } else {
                snapshot.partial = true;
            }
        }
        for server in document.plugin_servers {
            crate::domain::namespace::validate_plugin_id(&server.plugin_id)
                .map_err(|_| unsafe_to_replace())?;
            let entry = crate::domain::server_entry::normalize(server.entry)
                .map_err(|_| unsafe_to_replace())?;
            if entries.contains_key(&entry.id) {
                return Err(unsafe_to_replace());
            }
            snapshot.owners.insert(entry.id.clone(), server.plugin_id);
            entries.insert(entry.id.clone(), entry);
        }
        snapshot.entries = entries.into_values().collect();
        Ok(snapshot)
    }

    /// Called under the registry write lock. A stale or corrupt document must
    /// not become an apparently empty configuration eligible for a new claim.
    pub(super) fn save(
        &self,
        state: &super::State,
        entries: &[McpServerEntry],
        owners: &BTreeMap<String, String>,
    ) -> Result<()> {
        let disk = self.load()?;
        if disk.partial || disk.entries != state.entries || disk.owners != state.owners {
            return Err(unsafe_to_replace());
        }
        let mut document = Document {
            version: SCHEMA_VERSION,
            ..Document::default()
        };
        for entry in entries {
            if let Some(plugin_id) = owners.get(&entry.id) {
                document.plugin_servers.push(PluginServer {
                    plugin_id: plugin_id.clone(),
                    entry: entry.clone(),
                });
            } else {
                document.servers.push(entry.clone());
            }
        }
        write_json_file(&self.path, &document)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_contract::McpTransportKind;
    use std::collections::BTreeMap;

    fn entry(id: &str) -> McpServerEntry {
        let mut env = BTreeMap::new();
        env.insert("TOKEN".to_string(), "s3cret-value".to_string());
        McpServerEntry {
            id: id.to_string(),
            transport: McpTransportKind::Stdio,
            enabled: true,
            command: Some("npx".to_string()),
            args: vec!["-y".to_string(), "some-mcp".to_string()],
            env,
            url: None,
            headers: BTreeMap::new(),
            allow_tools: Vec::new(),
        }
    }

    #[test]
    fn missing_file_loads_as_empty() {
        let dir = std::env::temp_dir().join(format!("ark-mcp-store-{}", std::process::id()));
        let store = ServerStore::new(&dir);
        assert!(store.load().unwrap().entries.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn round_trip_keeps_every_field_without_bom() {
        let dir = std::env::temp_dir().join(format!("ark-mcp-store-rt-{}", std::process::id()));
        let store = ServerStore::new(&dir);
        let first = entry("jira");
        store
            .save(
                &super::super::State::default(),
                std::slice::from_ref(&first),
                &BTreeMap::new(),
            )
            .unwrap();

        let bytes = std::fs::read(store.path()).unwrap();
        assert_ne!(bytes.first(), Some(&0xEF), "file must not start with a BOM");

        let loaded = store.load().unwrap().entries;
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0], first);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_entries_are_dropped_and_last_definition_wins() {
        let dir = std::env::temp_dir().join(format!("ark-mcp-store-bad-{}", std::process::id()));
        let store = ServerStore::new(&dir);
        let mut duplicate = entry("dup");
        duplicate.command = Some("node".to_string());
        store
            .save(
                &super::super::State::default(),
                &[entry("ok"), entry("bad id"), duplicate, entry("dup")],
                &BTreeMap::new(),
            )
            .unwrap();

        let loaded = store.load().unwrap().entries;
        let ids: Vec<&str> = loaded.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, vec!["dup", "ok"]);
        assert_eq!(loaded[0].command.as_deref(), Some("npx"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
