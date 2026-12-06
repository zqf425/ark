//! Memory records and their on-disk layout.
//!
//! Files are the only source of truth: the KV index is a cache rebuilt from
//! disk at startup, mirroring the `ark-store` rule that a projection may be
//! discarded but a log may not. This module is pure apart from the two calls
//! that touch `FileService`, so the record shape and the index folding are
//! testable without a temp directory.

use std::collections::BTreeSet;

use ark_common::{ArkError, Result};
use ark_ports::FileService;
use serde::{Deserialize, Serialize};

/// Directory (relative to the plugin root) holding one JSON per memory.
const MEMORY_DIR: &str = "memories";

/// File holding the same id list, so the index survives a process restart.
///
/// `ark_ports::FileService` can read and write a named path but cannot enumerate
/// a directory. Without this mirror a fresh process would see an empty index and
/// report "no memories" for a plugin whose files are all still on disk. Writing
/// the list to a file we name ourselves is the only way to rediscover ids
/// through the open port surface.
///
/// Each line is `id` or `id created_at`. Carrying the stamp lets `list` order
/// and page without reading every record, which is what keeps a large store from
/// turning one tool call into one read per memory.
const MANIFEST_FILE: &str = "memories.index";

/// Staging name for the index. Publishing through a rename means an interrupted
/// write cannot truncate the only list of ids.
const INDEX_TEMP: &str = "memories.index.tmp";

/// One line of the index mirror.
#[derive(Debug, Clone, PartialEq, Eq)]
struct IndexEntry {
    id: String,
    /// Absent for a line written by an older version; such an entry has to be
    /// read before it can be ordered.
    created_at: Option<String>,
}

/// Hard cap on one memory's text, in characters.
///
/// Matches the host's own long-term memory budget so a plugin memory can be
/// promoted into it without truncation surprises.
pub const MAX_TEXT_CHARS: usize = 16 * 1024;

/// One stored memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryRecord {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// RFC 3339 UTC. Ordered lexicographically, which is why `list` can sort
    /// strings instead of parsing timestamps.
    pub created_at: String,
    /// Tombstone flag. `ark_ports::FileService` exposes only read/write, so a
    /// delete rewrites the file instead of unlinking it; every read path
    /// filters tombstones out. See the module doc for why this is preferred
    /// over widening the port.
    #[serde(default, skip_serializing_if = "is_false")]
    pub deleted: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// File-backed memory store bound to one plugin's scoped handles.
///
/// The id list lives in `memories.index` and **only** there. An earlier version
/// also cached it in `ScopedKv`, which was a pure optimisation that broke
/// correctness: the cache was filled on a read miss without holding the index
/// lock, so a stale fill could land after another writer's update and pin the
/// index to an old list forever (reads trust the cache, and nothing re-checks
/// the file). The mirror file is small and read once per tool call, which is
/// nothing next to the per-record reads `list` already does — so the cache is
/// gone rather than repaired.
pub struct MemoryStore {
    files: std::sync::Arc<dyn FileService>,
    /// Serialises the index read-modify-write.
    ///
    /// The id list is persisted as one whole file, so "read ids, append, write
    /// back" is not atomic. Without this lock two concurrent `store` calls
    /// interleave: both read the same list, both write it back, and one record
    /// becomes unreachable even though its file was written. The lock is held
    /// only across index updates, never across a model call.
    index: std::sync::Mutex<()>,
}

impl MemoryStore {
    pub fn new(files: std::sync::Arc<dyn FileService>) -> Self {
        Self {
            files,
            index: std::sync::Mutex::new(()),
        }
    }

    /// Take the index lock, recovering from a poisoned mutex.
    ///
    /// A panic while holding this lock cannot corrupt the index (the critical
    /// sections are a few map/file writes), so recovering is strictly better
    /// than refusing every later write.
    fn lock_index(&self) -> std::sync::MutexGuard<'_, ()> {
        self.index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Store one memory. Empty text is rejected rather than written: an entry
    /// the model cannot read back is noise in every later search.
    pub fn store(
        &self,
        id: &str,
        text: &str,
        tags: &[String],
        source: Option<&str>,
        created_at: &str,
    ) -> Result<MemoryRecord> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(ArkError::validation("memory text is empty"));
        }
        let chars = trimmed.chars().count();
        if chars > MAX_TEXT_CHARS {
            return Err(ArkError::validation(format!(
                "memory text is {chars} characters; the limit is {MAX_TEXT_CHARS}"
            )));
        }
        let record = MemoryRecord {
            id: validate_id(id)?.to_string(),
            text: trimmed.to_string(),
            tags: normalise_tags(tags),
            source: source.map(str::to_string).filter(|s| !s.is_empty()),
            created_at: created_at.to_string(),
            deleted: false,
        };
        // File first: the KV index must never name a record that is not durable.
        self.files
            .write_relative(&record_path(&record.id), record_body(&record)?.as_bytes())?;
        self.index_add(&record.id, &record.created_at)?;
        Ok(record)
    }

    /// The newest `limit` memories, plus how many ids the index holds.
    ///
    /// Ordering comes from the index stamps, so only the returned page is read.
    /// Reading every record to sort them made one `memory_list` call cost one
    /// file read per stored memory.
    pub fn list(&self, limit: usize) -> (Vec<MemoryRecord>, usize) {
        let entries = self.entries();
        let total = entries.len();
        let mut ordered: Vec<(String, String)> = Vec::with_capacity(total);
        for entry in entries {
            match entry.created_at {
                Some(created_at) => ordered.push((entry.id, created_at)),
                // Legacy line: the stamp only exists inside the record.
                None => {
                    if let Ok(record) = self.read(&entry.id) {
                        if !record.deleted {
                            ordered.push((record.id, record.created_at));
                        }
                    }
                }
            }
        }
        ordered.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let mut records = Vec::new();
        for (id, _) in ordered.into_iter().take(limit) {
            if let Ok(record) = self.read(&id) {
                if !record.deleted {
                    records.push(record);
                }
            }
        }
        (records, total)
    }

    /// Keyword search over text and tags, newest first, capped at `limit`.
    ///
    /// Deliberately lexical: the plugin has no embedding model, and a remote
    /// one would make local memory require the network.
    pub fn search(&self, query: &str, tags: &[String], limit: usize) -> Vec<MemoryRecord> {
        let needle = query.trim().to_lowercase();
        let wanted = normalise_tags(tags);
        let mut hits: Vec<MemoryRecord> = self
            .all_records()
            .into_iter()
            .filter(|record| matches_tags(record, &wanted))
            .filter(|record| needle.is_empty() || matches_text(record, &needle))
            .collect();
        hits.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
        hits.truncate(limit);
        hits
    }

    /// Remove one memory by rewriting its file as a tombstone.
    ///
    /// `ark_ports::FileService` has no unlink, so the file itself cannot go away.
    /// The next best thing — and what this does — is to erase the payload and
    /// leave only the marker: a deleted memory's text must not remain readable
    /// on disk, which is the part a user actually cares about. The leftover file
    /// costs one small JSON per deleted id.
    ///
    /// Reports `false` when the id was absent or already deleted, so the tool
    /// answers honestly instead of claiming a delete that never happened.
    pub fn delete(&self, id: &str) -> Result<bool> {
        let id = validate_id(id)?;
        let record = match self.read(id) {
            Ok(record) if !record.deleted => record,
            // Absent or already tombstoned: the postcondition ("this id is
            // gone") already holds, so this is idempotent rather than an error.
            _ => {
                self.index_remove(id)?;
                return Ok(false);
            }
        };
        // Keep only what identifies the tombstone. Tags are user data too, so
        // they go as well; `created_at` stays so the file remains self-describing.
        let tombstone = MemoryRecord {
            id: record.id,
            text: String::new(),
            tags: Vec::new(),
            source: None,
            created_at: record.created_at,
            deleted: true,
        };
        // Tombstone first, then drop the index entry: a crash between the two
        // leaves a tombstone on disk, which every read path skips.
        self.files.write_relative(
            &record_path(&tombstone.id),
            record_body(&tombstone)?.as_bytes(),
        )?;
        self.index_remove(id)?;
        Ok(true)
    }

    /// Record ids currently indexed.
    ///
    /// Takes the index lock because the mirror is rewritten whole: without it a
    /// reader can observe the file after it was truncated and before the new
    /// contents landed, and report a short (or empty) list while the memories
    /// are all still on disk.
    pub fn ids(&self) -> Vec<String> {
        self.entries().into_iter().map(|entry| entry.id).collect()
    }

    /// Index entries, in file order.
    fn entries(&self) -> Vec<IndexEntry> {
        let _guard = self.lock_index();
        self.entries_unlocked()
    }

    /// Read the mirror without taking the lock.
    ///
    /// Only for callers that already hold it (`index_add`, `index_remove`,
    /// `rebuild_index`); the mutex is not reentrant.
    fn entries_unlocked(&self) -> Vec<IndexEntry> {
        match self.files.read_relative(MANIFEST_FILE) {
            Ok(bytes) => parse_index(&String::from_utf8_lossy(&bytes)),
            // Absent mirror is the first-run case, not an error.
            Err(_) => Vec::new(),
        }
    }

    /// Rebuild the index from the records the mirror still names.
    ///
    /// Ids can only come from the mirror: `FileService` has no directory
    /// enumeration, so records whose ids are not in the mirror are
    /// unreachable — which is why every mutation rewrites it. Returns how many
    /// ids remain.
    ///
    /// Only a tombstone drops an id. A read failure is kept, because it cannot
    /// be told apart from a transient one (a file held open on Windows), and
    /// dropping it would make a live memory unreachable for good.
    pub fn rebuild_index(&self) -> Result<usize> {
        let _guard = self.lock_index();
        let mut kept: Vec<IndexEntry> = Vec::new();
        for entry in self.entries_unlocked() {
            match self.read(&entry.id) {
                Ok(record) if record.deleted => {}
                Ok(record) => kept.push(IndexEntry {
                    id: record.id,
                    created_at: Some(record.created_at),
                }),
                Err(_) => kept.push(entry),
            }
        }
        self.write_index(&kept)?;
        Ok(kept.len())
    }

    /// Persist the id list to the mirror.
    ///
    /// One staging write plus a rename, under the index lock. A plain overwrite
    /// could be interrupted halfway, and the mirror is the only way back to the
    /// records.
    fn write_index(&self, entries: &[IndexEntry]) -> Result<()> {
        self.files
            .write_relative(INDEX_TEMP, render_index(entries).as_bytes())?;
        self.files.rename_relative(INDEX_TEMP, MANIFEST_FILE)
    }

    fn all_records(&self) -> Vec<MemoryRecord> {
        self.all_records_from(self.ids())
    }

    /// `all_records` for a caller that already resolved the id list.
    fn all_records_from(&self, ids: Vec<String>) -> Vec<MemoryRecord> {
        ids.into_iter()
            .filter_map(|id| self.read(&id).ok())
            .filter(|record| !record.deleted)
            .collect()
    }

    fn read(&self, id: &str) -> Result<MemoryRecord> {
        let bytes = self.files.read_relative(&record_path(id))?;
        let raw = std::str::from_utf8(&bytes)
            .map_err(|_| ArkError::store(format!("memory {id} is not UTF-8")))?;
        serde_json::from_str(raw)
            .map_err(|err| ArkError::store(format!("memory {id} is not valid JSON: {err}")))
    }

    fn index_add(&self, id: &str, created_at: &str) -> Result<()> {
        let _guard = self.lock_index();
        let mut entries = self.entries_unlocked();
        if !entries.iter().any(|entry| entry.id == id) {
            entries.push(IndexEntry {
                id: id.to_string(),
                created_at: Some(created_at.to_string()),
            });
            self.write_index(&entries)?;
        }
        Ok(())
    }

    fn index_remove(&self, id: &str) -> Result<()> {
        let _guard = self.lock_index();
        let entries: Vec<IndexEntry> = self
            .entries_unlocked()
            .into_iter()
            .filter(|entry| entry.id != id)
            .collect();
        self.write_index(&entries)?;
        Ok(())
    }
}

/// An id becomes a file name, so it may only contain characters that cannot
/// leave the memory directory or confuse a path separator.
pub fn validate_id(id: &str) -> Result<&str> {
    let id = id.trim();
    if id.is_empty() {
        return Err(ArkError::validation("memory id is empty"));
    }
    let ok = id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
    if !ok {
        return Err(ArkError::validation(format!("invalid memory id {id:?}")));
    }
    Ok(id)
}

fn record_path(id: &str) -> String {
    format!("{MEMORY_DIR}/{id}.json")
}

fn record_body(record: &MemoryRecord) -> Result<String> {
    serde_json::to_string_pretty(record)
        .map_err(|err| ArkError::internal(format!("cannot encode memory: {err}")))
}

/// Tags are deduplicated and trimmed so a search filter compares stable values.
fn normalise_tags(tags: &[String]) -> Vec<String> {
    let unique: BTreeSet<String> = tags
        .iter()
        .map(|tag| tag.trim().to_lowercase())
        .filter(|tag| !tag.is_empty())
        .collect();
    unique.into_iter().collect()
}

fn parse_index(raw: &str) -> Vec<IndexEntry> {
    raw.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| match line.split_once(' ') {
            Some((id, created_at)) => IndexEntry {
                id: id.trim().to_string(),
                created_at: Some(created_at.trim().to_string()),
            },
            None => IndexEntry {
                id: line.to_string(),
                created_at: None,
            },
        })
        .collect()
}

fn render_index(entries: &[IndexEntry]) -> String {
    entries
        .iter()
        .map(|entry| match &entry.created_at {
            Some(created_at) => format!("{} {}", entry.id, created_at),
            None => entry.id.clone(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn matches_tags(record: &MemoryRecord, wanted: &[String]) -> bool {
    wanted
        .iter()
        .all(|tag| record.tags.iter().any(|own| own == tag))
}

fn matches_text(record: &MemoryRecord, needle: &str) -> bool {
    record.text.to_lowercase().contains(needle)
        || record.tags.iter().any(|tag| tag.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_plugin::service::ScopedFiles;
    use std::sync::Arc;

    fn store_in(dir: &std::path::Path) -> MemoryStore {
        MemoryStore::new(Arc::new(ScopedFiles::under(dir, "ark.memory.core")))
    }

    fn at(minute: u32) -> String {
        format!("2026-11-19T09:{minute:02}:00Z")
    }

    #[test]
    fn stores_and_reads_back_one_memory() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(dir.path());
        store
            .store(
                "mem_1",
                "prefers short answers",
                &["pref".into()],
                Some("manual"),
                &at(1),
            )
            .unwrap();

        let (listed, total) = store.list(10);
        assert_eq!(total, 1);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].text, "prefers short answers");
        assert_eq!(listed[0].tags, vec!["pref"]);
    }

    #[test]
    fn empty_and_oversized_text_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(dir.path());
        assert!(store.store("mem_1", "   ", &[], None, &at(1)).is_err());
        let huge = "x".repeat(MAX_TEXT_CHARS + 1);
        assert!(store.store("mem_2", &huge, &[], None, &at(1)).is_err());
        assert!(store.list(10).0.is_empty());
    }

    #[test]
    fn an_id_that_could_escape_the_directory_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(dir.path());
        for bad in ["../escape", "a/b", "a\\b", ""] {
            assert!(
                store.store(bad, "text", &[], None, &at(1)).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn search_matches_text_and_filters_by_tag() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(dir.path());
        store
            .store(
                "mem_1",
                "the user writes in Chinese",
                &["language".into()],
                None,
                &at(1),
            )
            .unwrap();
        store
            .store(
                "mem_2",
                "the user prefers tabs",
                &["style".into()],
                None,
                &at(2),
            )
            .unwrap();

        let by_text = store.search("chinese", &[], 10);
        assert_eq!(by_text.len(), 1);
        assert_eq!(by_text[0].id, "mem_1");

        let by_tag = store.search("", &["style".into()], 10);
        assert_eq!(by_tag.len(), 1);
        assert_eq!(by_tag[0].id, "mem_2");

        // Both filters together must both hold.
        assert!(store.search("chinese", &["style".into()], 10).is_empty());
    }

    #[test]
    fn list_and_search_return_newest_first_and_respect_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(dir.path());
        for (index, minute) in [(1, 1u32), (2, 2), (3, 3)] {
            store
                .store(
                    &format!("mem_{index}"),
                    &format!("entry {index}"),
                    &[],
                    None,
                    &at(minute),
                )
                .unwrap();
        }
        let (listed, total) = store.list(10);
        assert_eq!(total, 3);
        assert_eq!(
            listed.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            vec!["mem_3", "mem_2", "mem_1"]
        );
        // The page is read after ordering, so a limit costs `limit` reads.
        assert_eq!(store.list(2).0.len(), 2);
        assert_eq!(store.search("entry", &[], 2).len(), 2);
    }

    #[test]
    fn delete_reports_whether_the_id_existed() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(dir.path());
        store.store("mem_1", "text", &[], None, &at(1)).unwrap();
        assert!(store.delete("mem_1").unwrap());
        assert!(!store.delete("mem_1").unwrap());
        assert!(store.list(10).0.is_empty());
    }

    /// A deleted memory's payload must not stay readable on disk.
    ///
    /// `FileService` has no unlink, so the file survives; what must not survive
    /// is the text itself. Without this the byte sequence of a "deleted" memory
    /// is still on disk, which is a real privacy failure, not a cosmetic one.
    #[test]
    fn deleting_erases_the_payload_from_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(dir.path());
        store
            .store(
                "mem_1",
                "secret passphrase",
                &["private".into()],
                Some("manual"),
                &at(1),
            )
            .unwrap();

        let path = dir
            .path()
            .join("ark.memory.core")
            .join("memories")
            .join("mem_1.json");
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("secret passphrase"));

        assert!(store.delete("mem_1").unwrap());

        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(
            !raw.contains("secret passphrase"),
            "payload must be erased: {raw}"
        );
        assert!(!raw.contains("private"), "tags are user data too: {raw}");
        assert!(
            raw.contains("\"deleted\": true"),
            "tombstone marker survives: {raw}"
        );
    }

    #[test]
    fn a_restart_rediscovers_memories_through_the_index_mirror() {
        let dir = tempfile::tempdir().unwrap();
        {
            let store = store_in(dir.path());
            store.store("mem_1", "durable", &[], None, &at(1)).unwrap();
        }
        // A new store sees an empty KV, and `FileService` cannot enumerate the
        // memories directory, so the id list has to come from the mirror file.
        let restarted = store_in(dir.path());
        let (listed, total) = restarted.list(10);
        assert_eq!(total, 1);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].text, "durable");
    }

    #[test]
    fn rebuild_keeps_an_id_it_cannot_read_right_now() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(dir.path());
        store.store("mem_1", "kept", &[], None, &at(1)).unwrap();
        store.store("mem_2", "damaged", &[], None, &at(2)).unwrap();
        let path = dir
            .path()
            .join("ark.memory.core")
            .join("memories")
            .join("mem_2.json");
        std::fs::write(path, b"not json").unwrap();

        // An unreadable record is not proof that it is gone: a file held open
        // on Windows reads the same way, and dropping the id would make a live
        // memory unreachable for good.
        assert_eq!(store.rebuild_index().unwrap(), 2);
        let restarted = store_in(dir.path());
        let (listed, _) = restarted.list(10);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "mem_1");
    }

    #[test]
    fn rebuild_drops_a_tombstoned_id() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(dir.path());
        store.store("mem_1", "kept", &[], None, &at(1)).unwrap();
        store.store("mem_2", "gone", &[], None, &at(2)).unwrap();
        assert!(store.delete("mem_2").unwrap());

        assert_eq!(store.rebuild_index().unwrap(), 1);
        assert_eq!(store.ids(), vec!["mem_1".to_string()]);
    }

    #[test]
    fn a_damaged_file_is_skipped_instead_of_hiding_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(dir.path());
        store.store("mem_1", "good", &[], None, &at(1)).unwrap();
        store
            .store("mem_2", "also good", &[], None, &at(2))
            .unwrap();
        let path = dir
            .path()
            .join("ark.memory.core")
            .join("memories")
            .join("mem_1.json");
        std::fs::write(path, b"not json").unwrap();

        let (listed, _) = store.list(10);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "mem_2");
    }

    /// The index is one whole file rewritten on every mutation, so two writers
    /// racing on "read ids, append, write back" used to lose entries: 8
    /// concurrent stores left only 1 reachable record while all 8 files were
    /// on disk. This pins the fix.
    #[test]
    fn concurrent_writes_do_not_lose_index_entries() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MemoryStore::new(Arc::new(ScopedFiles::under(
            dir.path(),
            "ark.memory.core",
        ))));

        let mut writers = Vec::new();
        for index in 0..8u32 {
            let store = Arc::clone(&store);
            writers.push(std::thread::spawn(move || {
                store
                    .store(
                        &format!("mem_{index}"),
                        &format!("entry {index}"),
                        &[],
                        None,
                        &at(index),
                    )
                    .expect("concurrent store succeeds");
            }));
        }
        for writer in writers {
            writer.join().expect("writer joins");
        }

        assert_eq!(
            store.list(usize::MAX).0.len(),
            8,
            "every stored id must stay reachable"
        );
        // And a restart must see all 8: the file mirror is the durable copy.
        let restarted =
            MemoryStore::new(Arc::new(ScopedFiles::under(dir.path(), "ark.memory.core")));
        assert_eq!(restarted.list(usize::MAX).0.len(), 8);
    }

    #[test]
    fn concurrent_delete_and_store_keep_the_index_consistent() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MemoryStore::new(Arc::new(ScopedFiles::under(
            dir.path(),
            "ark.memory.core",
        ))));
        for index in 0..4u32 {
            store
                .store(
                    &format!("mem_{index}"),
                    &format!("e{index}"),
                    &[],
                    None,
                    &at(index),
                )
                .unwrap();
        }

        let mut workers = Vec::new();
        for index in 0..4u32 {
            let store = Arc::clone(&store);
            workers.push(std::thread::spawn(move || {
                if index % 2 == 0 {
                    store.delete(&format!("mem_{index}")).unwrap();
                } else {
                    store
                        .store(
                            &format!("mem_new_{index}"),
                            &format!("n{index}"),
                            &[],
                            None,
                            &at(index),
                        )
                        .unwrap();
                }
            }));
        }
        for worker in workers {
            worker.join().expect("worker joins");
        }

        // The two surviving originals plus the two new ones.
        assert_eq!(store.list(usize::MAX).0.len(), 4);
    }

    /// A reader must never be able to resurrect a stale id list.
    ///
    /// The previous version cached the list in `ScopedKv` and refilled that
    /// cache on a read miss *without* the index lock, so a fill computed from
    /// an old mirror could land after another writer's update and pin the index
    /// to that old list forever (reads trusted the cache, nothing re-checked the
    /// file). `ids()` now reads the mirror only, so the interleaving that made
    /// the bug possible no longer exists. This pins the observable outcome:
    /// concurrent readers never observe a shorter list than what is on disk.
    #[test]
    fn concurrent_readers_never_see_a_stale_id_list() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MemoryStore::new(Arc::new(ScopedFiles::under(
            dir.path(),
            "ark.memory.core",
        ))));
        for index in 0..4u32 {
            store
                .store(
                    &format!("mem_{index}"),
                    &format!("e{index}"),
                    &[],
                    None,
                    &at(index),
                )
                .unwrap();
        }

        let mut readers = Vec::new();
        for _ in 0..4 {
            let store = Arc::clone(&store);
            readers.push(std::thread::spawn(move || {
                for _ in 0..50 {
                    assert!(store.ids().len() >= 4, "a reader saw a truncated index");
                }
            }));
        }
        // A writer keeps mutating while the readers run.
        let writer = {
            let store = Arc::clone(&store);
            std::thread::spawn(move || {
                for index in 4..8u32 {
                    store
                        .store(
                            &format!("mem_{index}"),
                            &format!("e{index}"),
                            &[],
                            None,
                            &at(index),
                        )
                        .unwrap();
                }
            })
        };
        for reader in readers {
            reader.join().expect("reader joins");
        }
        writer.join().expect("writer joins");

        assert_eq!(store.list(usize::MAX).0.len(), 8);
    }
}
