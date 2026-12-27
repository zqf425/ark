//! `FileSessionStore`: the `SessionStore` implementation the runtime uses.
//!
//! Composition root for the store crate: it owns the data paths, the writer
//! registry, the index and the child locator, and delegates each concern to the
//! module that implements it. Thread lifecycle lives here; event operations live
//! in `store_events`, child runs in `child_service`, reconciliation in
//! `reconcile`.

use crate::config::StoreConfig;
use crate::domain::child_index::ChildLocator;
use crate::domain::diagnostics::{
    DiagnosticKind, DiagnosticSink, MemoryDiagnostics, StoreDiagnostic,
};
use crate::domain::layout::{names, DataPaths, ThreadPaths};
use crate::domain::thread_file::{self, ThreadFile};
use crate::service::child_service::ChildStore;
use crate::service::reconcile::{reconcile_index, ReconcileReport};
use crate::service::writer_registry::WriterRegistry;
use crate::store::data_lock::DataLock;
use crate::store::fs_util::{ensure_dir, remove_dir_all, sweep_temp_files, write_json_atomic};
use crate::store::index::{load_snapshot, save_snapshot, IndexEntry, ThreadIndex};
use crate::store::writer_actor::WriterObserver;
use ark_common::{ArkError, Result, ThreadId};
use chrono::{DateTime, Utc};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Only crash residue (mtime older than this) is swept: the data-dir lock
/// excludes ark writers, not foreign programs that may keep a hidden `*.tmp`
/// open when `--data-dir` points into a shared directory.
const SWEEP_MIN_FILE_AGE: Duration = Duration::from_secs(5 * 60);

#[cfg(test)]
#[derive(Default)]
pub(crate) struct IndexTestGate {
    pause_next: std::sync::atomic::AtomicBool,
    pub(crate) entered: tokio::sync::Notify,
    pub(crate) release: tokio::sync::Notify,
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct ChildDeleteTestGate {
    pause_next: std::sync::atomic::AtomicBool,
    pub(crate) entered: tokio::sync::Notify,
    pub(crate) release: tokio::sync::Notify,
}

/// How long a streaming delta may leave `index.json` behind the in-memory watermark.
///
/// Delta appends already skip `events.jsonl` fsync. Rewriting the pretty index
/// on every chunk undid that saving: each token paid a temp-file sync, rename
/// and parent-directory sync. The snapshot is a rebuildable projection, so a
/// short lag is recovered by startup reconciliation.
const INDEX_DELTA_SNAPSHOT_INTERVAL: Duration = Duration::from_millis(300);

struct IndexObserver {
    index: Arc<Mutex<ThreadIndex>>,
    snapshot: PathBuf,
    last_persist: Mutex<std::time::Instant>,
}

impl WriterObserver for IndexObserver {
    fn appended(&self, event: &ark_contract::RuntimeEvent) {
        let persist = if crate::domain::items::is_delta_event(event) {
            self.last_persist
                .lock()
                .map(|last| last.elapsed() >= INDEX_DELTA_SNAPSHOT_INTERVAL)
                .unwrap_or(true)
        } else {
            true
        };
        advance_index(
            &self.index,
            &self.snapshot,
            event.thread_id(),
            event.seq(),
            Some(event.timestamp()),
            persist,
        );
        if persist {
            if let Ok(mut last) = self.last_persist.lock() {
                *last = std::time::Instant::now();
            }
        }
    }

    fn rewound(&self, thread: ThreadId, last_seq: u64, last_event_at: Option<DateTime<Utc>>) {
        advance_index(
            &self.index,
            &self.snapshot,
            thread,
            last_seq,
            last_event_at,
            true,
        );
        if let Ok(mut last) = self.last_persist.lock() {
            *last = std::time::Instant::now();
        }
    }
}

fn advance_index(
    index: &Arc<Mutex<ThreadIndex>>,
    snapshot: &Path,
    thread: ThreadId,
    seq: u64,
    at: Option<DateTime<Utc>>,
    persist: bool,
) {
    match index.lock() {
        Ok(mut index) => {
            index.set_watermark(&thread, seq);
            if let Some(at) = at {
                index.set_last_event_at(&thread, at);
            }
            if persist {
                if let Err(error) = save_snapshot(&mut index, snapshot) {
                    tracing::warn!(thread = %thread, %error, "failed to persist the index snapshot");
                }
            }
        }
        Err(error) => tracing::error!(thread = %thread, %error, "index lock poisoned"),
    }
}

fn build_child_locator(paths: &DataPaths) -> Result<ChildLocator> {
    let mut locator = ChildLocator::default();
    for dir in crate::store::fs_util::list_dirs(&paths.threads_dir()) {
        let parent_paths = ThreadPaths::new(dir);
        let Some(parent) = thread_file::read(&parent_paths) else {
            continue;
        };
        crate::store::child_store::absorb_parent_blocking(
            &mut locator,
            parent.thread_id,
            &parent_paths,
        )?;
    }
    Ok(locator)
}

fn clear_derived_dirty(
    paths: &ThreadPaths,
    thread_id: ThreadId,
    diagnostics: &Arc<dyn DiagnosticSink>,
) {
    if let Err(error) = crate::store::derived_dirty::clear(paths) {
        diagnostics.record(
            StoreDiagnostic::new(
                DiagnosticKind::DerivedWriteFailed,
                format!("failed to clear derived dirty marker after repair: {error}"),
            )
            .for_thread(thread_id),
        );
    }
}

fn repair_top_level_threads(
    paths: &DataPaths,
    index: &ThreadIndex,
    diagnostics: &Arc<dyn DiagnosticSink>,
) {
    for dir in crate::store::fs_util::list_dirs(&paths.threads_dir()) {
        let thread_paths = ThreadPaths::new(dir);
        let Some(file) = thread_file::read(&thread_paths) else {
            continue;
        };
        repair_top_level_thread(&thread_paths, &file, index, diagnostics);
        repair_child_threads(&thread_paths, file.thread_id, diagnostics);
    }
}

fn repair_top_level_thread(
    paths: &ThreadPaths,
    file: &ThreadFile,
    index: &ThreadIndex,
    diagnostics: &Arc<dyn DiagnosticSink>,
) {
    let Some(parsed) = read_repair_log(paths, file.thread_id, diagnostics) else {
        return;
    };
    if crate::store::derived_dirty::exists(paths) {
        let indexed_seq = index.get(&file.thread_id).map(|row| row.indexed_seq);
        if indexed_seq.is_some_and(|seq| seq <= parsed.max_seq) {
            repair_dirty_thread(paths, file.thread_id, &parsed, diagnostics);
        }
        return;
    }
    if index.get(&file.thread_id).map(|row| row.indexed_seq) == Some(parsed.max_seq)
        && crate::store::items_log::events_are_authoritative(paths, &parsed.events)
    {
        crate::store::derived_repair::repair_derived_from_events(
            paths,
            file.thread_id,
            &parsed.events,
            diagnostics,
        );
    }
}

fn repair_child_threads(
    parent_paths: &ThreadPaths,
    parent_id: ThreadId,
    diagnostics: &Arc<dyn DiagnosticSink>,
) {
    for dir in crate::store::fs_util::list_dirs(&parent_paths.children_dir()) {
        let child_paths = ThreadPaths::new(dir);
        let Some(file) = thread_file::read(&child_paths) else {
            continue;
        };
        let valid_name = child_paths
            .dir()
            .file_name()
            .is_some_and(|name| name.to_string_lossy() == file.thread_id.to_string());
        if file.parent_thread_id != Some(parent_id) || !valid_name {
            continue;
        }
        let parsed = read_repair_log(&child_paths, file.thread_id, diagnostics);
        if crate::store::derived_dirty::exists(&child_paths) {
            if let Some(parsed) = parsed.as_ref() {
                repair_dirty_thread(&child_paths, file.thread_id, parsed, diagnostics);
            }
        }
        repair_child_threads(&child_paths, file.thread_id, diagnostics);
    }
}

fn read_repair_log(
    paths: &ThreadPaths,
    thread_id: ThreadId,
    diagnostics: &Arc<dyn DiagnosticSink>,
) -> Option<crate::store::event_log::LogParse> {
    if let Err(error) = crate::store::compaction_tx::recover(paths) {
        diagnostics.record(
            StoreDiagnostic::new(
                DiagnosticKind::DerivedWriteFailed,
                format!("skipped interrupted compaction recovery: {error}"),
            )
            .for_thread(thread_id),
        );
        return None;
    }
    if let Err(error) = crate::store::rewind_tx::recover(paths) {
        diagnostics.record(
            StoreDiagnostic::new(
                DiagnosticKind::DerivedWriteFailed,
                format!("skipped interrupted rewind recovery: {error}"),
            )
            .for_thread(thread_id),
        );
        return None;
    }
    match crate::store::event_log::read_log_blocking(paths) {
        Ok(parsed) => Some(parsed),
        Err(error) => {
            diagnostics.record(
                StoreDiagnostic::new(
                    DiagnosticKind::DerivedWriteFailed,
                    format!("skipped derived repair for thread: {error}"),
                )
                .for_thread(thread_id),
            );
            None
        }
    }
}

fn repair_dirty_thread(
    paths: &ThreadPaths,
    thread_id: ThreadId,
    parsed: &crate::store::event_log::LogParse,
    diagnostics: &Arc<dyn DiagnosticSink>,
) {
    let Some(planned_seq) = crate::store::derived_dirty::planned_seq(paths) else {
        return;
    };
    if dirty_event_proven_absent(paths, parsed, planned_seq) {
        clear_derived_dirty(paths, thread_id, diagnostics);
        return;
    }
    let complete_history = !crate::store::compaction_tx::has_effective_history(paths);
    let Some(plan) =
        crate::store::derived_dirty::recovery_plan(paths, &parsed.events, complete_history)
    else {
        return;
    };
    let Some(start) = parsed
        .events
        .iter()
        .position(|event| event.seq() == plan.planned_seq)
    else {
        return;
    };
    if crate::store::derived_repair::repair_derived_from_checkpoint(
        paths,
        thread_id,
        &parsed.events[start..],
        &plan.pre_session,
        plan.pre_current_turn,
        diagnostics,
    ) {
        clear_derived_dirty(paths, thread_id, diagnostics);
    }
}

fn dirty_event_proven_absent(
    paths: &ThreadPaths,
    parsed: &crate::store::event_log::LogParse,
    planned_seq: u64,
) -> bool {
    !crate::store::fs_util::path_entry_exists(&paths.compacted_jsonl())
        && parsed.truncate_at.is_none()
        && parsed.max_seq.checked_add(1) == Some(planned_seq)
        && parsed
            .events
            .iter()
            .enumerate()
            .all(|(offset, event)| event.seq() == offset as u64 + 1)
}

/// Directory-backed session store (design 7.4).
pub struct FileSessionStore {
    pub(crate) config: StoreConfig,
    pub(crate) paths: DataPaths,
    pub(crate) registry: WriterRegistry,
    pub(crate) diagnostics: Arc<dyn DiagnosticSink>,
    pub(crate) index: Arc<Mutex<ThreadIndex>>,
    pub(crate) children: Mutex<ChildLocator>,
    /// Per-parent serialization for the authoritative child-run log and its
    /// derived index. Atomic rename prevents torn files, but only this lock
    /// prevents a concurrent append from being lost by delete's read/modify/write.
    child_logs: Mutex<HashMap<ThreadId, Arc<Mutex<super::child_service::ChildProjection>>>>,
    /// Cross-process exclusivity over `data/.lock` (design §7.4.3).
    ///
    /// Declared last so it is the **last** field dropped: every writer actor and
    /// half-finished append must be gone before another process may take over.
    _lock: DataLock,
    #[cfg(test)]
    pub(crate) index_test_gate: Arc<IndexTestGate>,
    #[cfg(test)]
    pub(crate) child_delete_test_gate: Arc<ChildDeleteTestGate>,
}

impl FileSessionStore {
    /// Open the store at `config.data_dir()`, creating the layout if needed.
    pub fn open(config: StoreConfig) -> Result<Self> {
        Self::with_diagnostics(config, Arc::new(MemoryDiagnostics::new()))
    }

    /// Open the store and report repairs to `diagnostics`.
    ///
    /// Takes the data-directory lock **before** touching any file, so a second
    /// writer fails fast instead of handing out duplicate event sequence numbers
    /// against the same authoritative log (design §7.4.3).
    pub fn with_diagnostics(
        config: StoreConfig,
        diagnostics: Arc<dyn DiagnosticSink>,
    ) -> Result<Self> {
        let paths = DataPaths::new(config.data_dir());
        ensure_dir(paths.root())?;
        let lock = DataLock::acquire(&paths.lock_file())?;
        // The data-dir lock is held, so no other ark writer has a temp sibling
        // in flight; the age threshold additionally protects files a foreign
        // program (shared data-dir) may still be writing. The sweep must never
        // block startup, so it is infallible at this call site.
        let swept = sweep_temp_files(paths.root(), SWEEP_MIN_FILE_AGE)?;
        if swept > 0 {
            diagnostics.record(StoreDiagnostic::new(
                DiagnosticKind::TempFilesSwept,
                format!("{swept} hidden *.tmp temp files removed at startup"),
            ));
        }
        ensure_dir(&paths.threads_dir())?;
        let index = load_snapshot(&paths.index_file());
        repair_top_level_threads(&paths, &index, &diagnostics);
        let children = build_child_locator(&paths)?;
        let index = Arc::new(Mutex::new(index));
        let observer = Arc::new(IndexObserver {
            index: Arc::clone(&index),
            snapshot: paths.index_file(),
            last_persist: Mutex::new(std::time::Instant::now()),
        });
        let registry = WriterRegistry::new(config.limits().clone(), diagnostics.clone(), observer);
        Ok(Self {
            config,
            paths,
            registry,
            diagnostics,
            index,
            children: Mutex::new(children),
            child_logs: Mutex::new(HashMap::new()),
            _lock: lock,
            #[cfg(test)]
            index_test_gate: Arc::new(IndexTestGate::default()),
            #[cfg(test)]
            child_delete_test_gate: Arc::new(ChildDeleteTestGate::default()),
        })
    }

    pub fn data_paths(&self) -> &DataPaths {
        &self.paths
    }

    pub fn config(&self) -> &StoreConfig {
        &self.config
    }

    pub fn diagnostics(&self) -> Arc<dyn DiagnosticSink> {
        self.diagnostics.clone()
    }

    #[cfg(test)]
    pub(crate) fn pause_next_index_update(&self) {
        self.index_test_gate
            .pause_next
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) async fn wait_for_index_test_gate(&self) {
        if self
            .index_test_gate
            .pause_next
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            self.index_test_gate.entered.notify_one();
            self.index_test_gate.release.notified().await;
        }
    }

    #[cfg(test)]
    pub(crate) fn pause_next_child_delete(&self) {
        self.child_delete_test_gate
            .pause_next
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) async fn wait_for_child_delete_test_gate(&self) {
        if self
            .child_delete_test_gate
            .pause_next
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            self.child_delete_test_gate.entered.notify_one();
            self.child_delete_test_gate.release.notified().await;
        }
    }

    /// Serialize one complete `children/runs.jsonl` transaction for a parent.
    ///
    /// The lock-table mutex is released before the parent lock is acquired. Code
    /// inside `operation` may then take the child locator lock, establishing the
    /// global order `parent log -> locator` and avoiding an ABBA deadlock.
    pub(crate) fn with_child_log_lock<T>(
        &self,
        parent: ThreadId,
        operation: impl FnOnce(&mut super::child_service::ChildProjection) -> Result<T>,
    ) -> Result<T> {
        let lock = {
            let mut locks = self
                .child_logs
                .lock()
                .map_err(|_| ArkError::internal("child log lock table poisoned"))?;
            Arc::clone(locks.entry(parent).or_default())
        };
        let mut guard = lock
            .lock()
            .map_err(|_| ArkError::internal("child log lock poisoned"))?;
        operation(&mut guard)
    }

    /// Paths for one thread directory.
    ///
    /// This is the *raw* mapping: it always resolves to `threads/<id>`.
    /// Use [`Self::resolve_paths`] for event I/O, because a child run lives at
    /// `threads/<parent>/children/<child>` and writing to the raw path would
    /// scatter a child's events into a phantom top-level thread.
    pub fn thread_paths(&self, thread: ThreadId) -> ThreadPaths {
        self.paths.thread(&thread)
    }

    /// Paths for event I/O, resolving child runs to their inlined directory.
    ///
    /// The locator is the runtime view of `children/runs.jsonl`, so a child is
    /// found by its own id without the caller having to know its parent.
    pub fn resolve_paths(&self, thread: ThreadId) -> ThreadPaths {
        let child = ark_common::ChildId::from_uuid(thread.as_uuid());
        match self.children.lock() {
            Ok(locator) => {
                if let Some(location) = locator.get(&child) {
                    return self.paths.child(&location.parent_thread_id, &child);
                }
            }
            // Poisoned means a writer panicked mid-update; the in-memory index
            // can no longer be trusted, so fall through to the default layout
            // loudly instead of silently answering with possibly wrong paths.
            Err(_) => tracing::error!(
                thread = %thread,
                "child locator lock poisoned; falling back to the default thread layout"
            ),
        }
        self.paths.thread(&thread)
    }

    /// Child-run store scoped to `parent` (design 7.4.1: children are inlined).
    pub fn child_store(&self, parent: ThreadId) -> ChildStore<'_> {
        ChildStore::new(self, parent)
    }

    /// Read `thread.json`, or `NotFound` when the thread does not exist.
    pub(crate) fn require_thread_file(&self, thread: ThreadId) -> Result<ThreadFile> {
        thread_file::read(&self.resolve_paths(thread))
            .ok_or_else(|| ArkError::not_found(format!("thread {thread} does not exist")))
    }

    /// Create the thread directory and its documented subdirectories.
    pub(crate) fn create_thread_dir(&self, file: &ThreadFile) -> Result<ThreadPaths> {
        let paths = self.thread_paths(file.thread_id);
        ensure_dir(paths.dir())?;
        ensure_dir(&paths.attachments_dir())?;
        ensure_dir(&paths.runs_dir())?;
        ensure_dir(&paths.children_dir())?;
        write_json_atomic(&paths.thread_json(), file)?;
        Ok(paths)
    }

    /// Insert or refresh the index row for `file`.
    pub(crate) fn index_upsert(&self, file: &ThreadFile, indexed_seq: u64) -> Result<()> {
        let mut entry = IndexEntry::new(
            file.thread_id,
            file.title.clone(),
            self.paths.thread_rel(&file.thread_id),
            file.created_at,
        );
        entry.updated_at = file.updated_at;
        entry.archived = file.archived;
        entry.parent_thread_id = file.parent_thread_id;
        entry.indexed_seq = indexed_seq;
        entry.forked_from = file.forked_from;
        entry.fork_at_seq = file.fork_at_seq;
        entry.inherited_item_count = file.inherited_item_count;
        entry.workspace = file.workspace.clone();
        let mut index = self.lock_index()?;
        index.upsert_metadata(entry);
        save_snapshot(&mut index, &self.paths.index_file())
    }

    #[cfg(test)]
    pub(crate) fn index_advance(&self, thread: ThreadId, seq: u64, at: Option<DateTime<Utc>>) {
        match self.lock_index() {
            Ok(mut index) => {
                index.set_watermark(&thread, seq);
                if let Some(at) = at {
                    index.set_last_event_at(&thread, at);
                }
                if let Err(error) = save_snapshot(&mut index, &self.paths.index_file()) {
                    tracing::warn!(thread = %thread, %error, "failed to persist the index snapshot");
                }
            }
            Err(error) => tracing::error!(thread = %thread, %error, "index lock poisoned"),
        }
    }

    pub(crate) fn index_remove(&self, thread: ThreadId) -> Result<Option<IndexEntry>> {
        let mut index = self.lock_index()?;
        let removed = index.remove(&thread);
        save_snapshot(&mut index, &self.paths.index_file())?;
        Ok(removed)
    }

    pub(crate) fn lock_index(&self) -> Result<std::sync::MutexGuard<'_, ThreadIndex>> {
        self.index
            .lock()
            .map_err(|_| ArkError::internal("thread index lock poisoned"))
    }

    /// Run the startup reconciliation and return what it did.
    pub fn reconcile(&self) -> Result<ReconcileReport> {
        reconcile_index(self)
    }

    /// Make sure `parent` has no active child run (delete gate, design 7.4.1).
    pub(crate) fn ensure_no_active_children(&self, parent: ThreadId) -> Result<()> {
        let paths = self.thread_paths(parent);
        let active = crate::store::child_store::active_child_runs_blocking(&paths);
        if active.is_empty() {
            return Ok(());
        }
        let listing: Vec<serde_json::Value> = active
            .iter()
            .map(|entry| {
                serde_json::json!({
                    "child_id": entry.child_id,
                    "label": entry.label,
                    "status": entry.status,
                })
            })
            .collect();
        Err(ArkError::conflict(format!(
            "thread {parent} still has {} active child run(s); retry with force=true \
             to destroy them first",
            active.len()
        ))
        .with_detail(serde_json::json!(listing).to_string()))
    }

    /// Remove a thread directory after its writers have been closed.
    pub(crate) fn remove_thread_dir(&self, thread: ThreadId) -> Result<()> {
        let paths = self.thread_paths(thread);
        remove_dir_all(paths.dir())?;
        // The row is derived data, but leaving it behind would resurrect the
        // thread in `list_threads` until the next reconciliation pass.
        self.index_remove(thread)?;
        self.children
            .lock()
            .map_err(|_| ArkError::internal("child locator lock poisoned"))?
            .retain_parent(thread);
        if let Ok(mut logs) = self.child_logs.lock() {
            logs.remove(&thread);
        }
        Ok(())
    }

    /// Whether `thread` is itself a child run, which forbids delegating again.
    ///
    /// Depth is derived from two independent facts so a hand-edited
    /// `thread.json` cannot silently enable nested delegation: the recorded
    /// `parent_thread_id`, and the directory being physically nested under a
    /// `children/` component.
    pub fn prefix_is_child(&self, thread: ThreadId) -> bool {
        // 1. The locator is the runtime view of `children/runs.jsonl`.
        let known_child = ark_common::ChildId::from_uuid(thread.as_uuid());
        if self.parent_of_child(known_child).is_some() {
            return true;
        }
        // 2. A child directory records its parent in `thread.json`.
        let paths = self.thread_paths(thread);
        if thread_file::read(&paths).is_some_and(|file| file.parent_thread_id.is_some()) {
            return true;
        }
        // 3. The directory is physically nested under a `children/` component.
        if paths
            .dir()
            .components()
            .any(|component| component.as_os_str() == names::CHILDREN)
        {
            return true;
        }
        // 4. A child directory exists even though no row was loaded yet.
        self.child_dir_exists(thread)
    }

    /// Whether any `threads/<parent>/children/<thread>/` directory exists.
    fn child_dir_exists(&self, thread: ThreadId) -> bool {
        crate::store::fs_util::list_dirs(&self.paths.threads_dir())
            .into_iter()
            .any(|parent_dir| {
                ThreadPaths::new(parent_dir)
                    .children_dir()
                    .join(thread.to_string())
                    .is_dir()
            })
    }

    /// Register a freshly created child so depth checks see it immediately.
    pub(crate) fn note_child_location(
        &self,
        parent: ThreadId,
        child: ark_common::ChildId,
    ) -> Result<()> {
        let location = crate::domain::child_index::ChildLocation::new(
            parent,
            self.paths.child_rel(&parent, &child),
        );
        self.children
            .lock()
            .map_err(|_| ArkError::internal("child locator lock poisoned"))?
            .claim(child, location)
    }
    /// Parent id for a child run, resolved from the authoritative run log.
    pub fn parent_of_child(&self, child: ark_common::ChildId) -> Option<ThreadId> {
        self.children
            .lock()
            .ok()?
            .get(&child)
            .map(|location| location.parent_thread_id)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::config::StoreLimits;
    use crate::domain::diagnostics::MemoryDiagnostics;
    use ark_ports::SessionStore;

    pub(crate) fn test_store(dir: &crate::store::tests::TempDir) -> FileSessionStore {
        FileSessionStore::with_diagnostics(
            StoreConfig::new(dir.path()).with_limits(StoreLimits::for_tests()),
            Arc::new(MemoryDiagnostics::new()),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn created_threads_get_the_documented_layout() {
        let dir = crate::store::tests::TempDir::new("store-layout");
        let store = test_store(&dir);
        let meta = store.create_thread("first").await.unwrap();
        let paths = store.thread_paths(meta.thread_id);
        assert!(paths.thread_json().is_file());
        assert!(paths.attachments_dir().is_dir());
        assert!(paths.runs_dir().is_dir());
        assert!(paths.children_dir().is_dir());
    }

    #[tokio::test]
    async fn list_threads_returns_newest_first() {
        let dir = crate::store::tests::TempDir::new("store-list");
        let store = test_store(&dir);
        let first = store.create_thread("a").await.unwrap();
        let second = store.create_thread("b").await.unwrap();
        let listed = store.list_threads().await.unwrap();
        assert_eq!(listed.len(), 2);
        let ids: Vec<ThreadId> = listed.iter().map(|meta| meta.thread_id).collect();
        assert!(ids.contains(&first.thread_id));
        assert!(ids.contains(&second.thread_id));
    }

    #[tokio::test]
    async fn rename_and_archive_persist_to_thread_json() {
        let dir = crate::store::tests::TempDir::new("store-rename");
        let store = test_store(&dir);
        let meta = store.create_thread("before").await.unwrap();
        let renamed = store.rename_thread(meta.thread_id, "after").await.unwrap();
        assert_eq!(renamed.title, "after");
        let archived = store.set_archived(meta.thread_id, true).await.unwrap();
        assert!(archived.archived);
        let reread = store.get_thread(meta.thread_id).await.unwrap();
        assert_eq!(reread.title, "after");
        assert!(reread.archived);
    }

    #[tokio::test]
    async fn child_metadata_edits_stay_in_the_resolved_child_directory() {
        let dir = crate::store::tests::TempDir::new("store-child-metadata");
        let store = test_store(&dir);
        let parent = store.create_thread("parent").await.unwrap().thread_id;
        let child = ark_common::ChildId::new();
        store
            .create_child_run(parent, child, "worker")
            .await
            .unwrap();
        let child_id = ThreadId::from_uuid(child.as_uuid());
        let child_paths = store.resolve_paths(child_id);

        let renamed = store
            .rename_thread(child_id, "renamed child")
            .await
            .unwrap();
        assert_eq!(renamed.title, "renamed child");
        store.set_archived(child_id, true).await.unwrap();
        store
            .set_thread_runtime(child_id, ark_contract::ThreadRuntimeSettings::default())
            .await
            .unwrap();

        let file = thread_file::read(&child_paths).expect("child metadata remains readable");
        assert_eq!(file.title, "renamed child");
        assert!(file.archived);
        assert!(!store.thread_paths(child_id).thread_json().exists());
        assert!(store.lock_index().unwrap().get(&child_id).is_none());
    }

    #[tokio::test]
    async fn missing_threads_report_not_found() {
        let dir = crate::store::tests::TempDir::new("store-missing");
        let store = test_store(&dir);
        let err = store.get_thread(ThreadId::new()).await.unwrap_err();
        assert_eq!(err.code, ark_common::ArkErrorCode::NotFound);
    }

    #[tokio::test]
    async fn open_sweeps_crash_residual_temp_files_and_reports_it() {
        let dir = crate::store::tests::TempDir::new("store-temp-sweep");
        let nested = dir.path().join("threads/t1");
        std::fs::create_dir_all(&nested).unwrap();
        let residue = nested.join(".thread.json.abc-123.tmp");
        std::fs::write(&residue, b"residue").unwrap();
        let top = dir.path().join(".memory.json.def-456.tmp");
        std::fs::write(&top, b"residue").unwrap();
        // Production sweeps with an age threshold; pretend the files were
        // left behind by a crashed run a day ago.
        for path in [&residue, &top] {
            let file = std::fs::File::options().write(true).open(path).unwrap();
            let yesterday =
                std::time::SystemTime::now() - std::time::Duration::from_secs(24 * 3600);
            file.set_times(
                std::fs::FileTimes::new()
                    .set_accessed(yesterday)
                    .set_modified(yesterday),
            )
            .unwrap();
        }
        let diagnostics = Arc::new(MemoryDiagnostics::new());
        FileSessionStore::with_diagnostics(
            StoreConfig::new(dir.path()).with_limits(StoreLimits::for_tests()),
            diagnostics.clone(),
        )
        .unwrap();
        assert!(!residue.exists());
        assert!(!top.exists());
        assert!(diagnostics.has(DiagnosticKind::TempFilesSwept));
    }

    #[tokio::test]
    async fn open_without_residue_records_no_sweep_diagnostic() {
        let dir = crate::store::tests::TempDir::new("store-temp-sweep-clean");
        let diagnostics = Arc::new(MemoryDiagnostics::new());
        FileSessionStore::with_diagnostics(
            StoreConfig::new(dir.path()).with_limits(StoreLimits::for_tests()),
            diagnostics.clone(),
        )
        .unwrap();
        assert!(diagnostics.is_empty());
        assert!(!diagnostics.has(DiagnosticKind::TempFilesSwept));
    }

    #[tokio::test]
    async fn open_fails_when_two_parent_logs_claim_the_same_child() {
        let dir = crate::store::tests::TempDir::new("store-child-owner-conflict");
        let (first, second, first_paths, second_paths) = {
            let store = test_store(&dir);
            let first = store.create_thread("first").await.unwrap().thread_id;
            let second = store.create_thread("second").await.unwrap().thread_id;
            (
                first,
                second,
                store.thread_paths(first),
                store.thread_paths(second),
            )
        };
        let child = ark_common::ChildId::new();
        for (parent, paths) in [(first, first_paths), (second, second_paths)] {
            let record = ark_ports::ChildRunRecord::queued(
                child,
                parent,
                ark_common::TurnId::new(),
                "scan",
                chrono::Utc::now(),
            );
            crate::store::child_store::append_child_run_blocking(&paths, &record, false).unwrap();
        }

        let error = match FileSessionStore::with_diagnostics(
            StoreConfig::new(dir.path()).with_limits(StoreLimits::for_tests()),
            Arc::new(MemoryDiagnostics::new()),
        ) {
            Ok(_) => panic!("duplicate global child ownership must block startup"),
            Err(error) => error,
        };
        assert_eq!(error.code, ark_common::ArkErrorCode::Conflict);
        let detail = error
            .detail
            .expect("ownership conflict has structured detail");
        assert!(detail.contains(&child.to_string()));
        assert!(detail.contains(&first.to_string()));
        assert!(detail.contains(&second.to_string()));
    }

    #[tokio::test]
    async fn delete_drains_a_queued_writer_and_blocks_directory_recreation() {
        let dir = crate::store::tests::TempDir::new("store-delete-writer-race");
        let store = test_store(&dir);
        let meta = store.create_thread("gone").await.unwrap();
        let paths = store.resolve_paths(meta.thread_id);
        let writer = store.registry.writer_for(meta.thread_id, &paths).unwrap();
        let mut queued = Box::pin(writer.append(crate::store::tests::event_at(meta.thread_id, 0)));
        tokio::select! {
            biased;
            result = &mut queued => panic!("queued append completed before deletion: {result:?}"),
            _ = std::future::ready(()) => {}
        }

        store.delete_thread(meta.thread_id).await.unwrap();
        let _ = queued.await;
        assert!(
            !paths.dir().exists(),
            "a drained append must not recreate delete"
        );
        let late = store
            .append_event(
                meta.thread_id,
                crate::store::tests::event_at(meta.thread_id, 0),
            )
            .await;
        assert!(late.is_err(), "new writers must be rejected after deletion");
        assert!(!paths.dir().exists());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn delayed_append_completion_cannot_regress_the_index_watermark() {
        let dir = crate::store::tests::TempDir::new("store-index-append-race");
        let store = Arc::new(test_store(&dir));
        let meta = store.create_thread("race").await.unwrap();
        store.pause_next_index_update();
        let first = {
            let store = Arc::clone(&store);
            let thread = meta.thread_id;
            tokio::spawn(async move {
                store
                    .append_event(thread, crate::store::tests::event_at(thread, 0))
                    .await
                    .unwrap()
            })
        };
        store.index_test_gate.entered.notified().await;
        store
            .append_event(
                meta.thread_id,
                crate::store::tests::event_at(meta.thread_id, 0),
            )
            .await
            .unwrap();
        store.index_test_gate.release.notify_one();
        first.await.unwrap();

        let entry = store
            .lock_index()
            .unwrap()
            .get(&meta.thread_id)
            .cloned()
            .unwrap();
        assert_eq!(
            entry.indexed_seq, 2,
            "a late completion must not move it back"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn delayed_rewind_completion_cannot_regress_a_newer_append() {
        let dir = crate::store::tests::TempDir::new("store-index-rewind-race");
        let store = Arc::new(test_store(&dir));
        let meta = store.create_thread("race").await.unwrap();
        for _ in 0..2 {
            store
                .append_event(
                    meta.thread_id,
                    crate::store::tests::event_at(meta.thread_id, 0),
                )
                .await
                .unwrap();
        }
        store.pause_next_index_update();
        let rewinding = {
            let store = Arc::clone(&store);
            let thread = meta.thread_id;
            tokio::spawn(async move { store.rewind_thread(thread, 2, None).await.unwrap() })
        };
        store.index_test_gate.entered.notified().await;
        store
            .append_event(
                meta.thread_id,
                crate::store::tests::event_at(meta.thread_id, 0),
            )
            .await
            .unwrap();
        store.index_test_gate.release.notify_one();
        rewinding.await.unwrap();

        let entry = store
            .lock_index()
            .unwrap()
            .get(&meta.thread_id)
            .cloned()
            .unwrap();
        assert_eq!(
            entry.indexed_seq, 4,
            "rewind completion must not overwrite seq 4"
        );
    }

    #[tokio::test]
    async fn deleting_a_thread_removes_the_directory_and_the_row() {
        let dir = crate::store::tests::TempDir::new("store-delete");
        let store = test_store(&dir);
        let meta = store.create_thread("gone").await.unwrap();
        let paths = store.thread_paths(meta.thread_id);
        store.delete_thread(meta.thread_id).await.unwrap();
        assert!(!paths.dir().exists());
        assert!(store.lock_index().unwrap().get(&meta.thread_id).is_none());
    }
}
