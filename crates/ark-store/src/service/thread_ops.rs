//! Thread lifecycle and the `SessionStore` / `EventSink` implementations.
//!
//! Every event operation goes through the per-thread writer actor, so `seq`
//! allocation, the durable append and the subscribe watermark all share one
//! serialization point (design 7.4.3).

use crate::domain::layout::ThreadPaths;
use crate::domain::thread_file::ThreadFile;
use crate::service::store::FileSessionStore;
use crate::store::index::{IndexEntry, ThreadIndex};
use ark_common::{ArkError, ArkErrorCode, Result, ThreadId};
use ark_contract::{RuntimeEvent, ThreadItem};
use ark_ports::{ChildRunRecord, SessionStore, SubscribeTicket, ThreadMeta};
use std::sync::{Arc, Mutex};

/// Run child-log file I/O off the async worker when the runtime can spare one.
fn run_child_io<T>(operation: impl FnOnce() -> Result<T>) -> Result<T> {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(operation)
        }
        _ => operation(),
    }
}

impl FileSessionStore {
    /// Attach the derived event watermark to a metadata row.
    ///
    /// `ThreadFile::to_meta` is a pure domain mapping and cannot see the index;
    /// the store fills in `last_seq` so every `SessionStore` result (list, get,
    /// rename, archive, runtime, fork) carries the same durable watermark. The
    /// server maps that straight onto `ThreadSummary`, which is what the SSE
    /// client uses as `since_seq`.
    fn meta_with_seq(&self, file: &ThreadFile) -> Result<ThreadMeta> {
        let mut meta = file.to_meta();
        meta.last_seq = Some(self.highest_seq_of(file.thread_id)?);
        Ok(meta)
    }

    /// Create the thread directory, the metadata file and the index row.
    pub(crate) fn create_thread_blocking(&self, title: &str) -> Result<ThreadMeta> {
        let file = ThreadFile::new(ThreadId::new(), title);
        self.create_thread_dir(&file)?;
        self.index_upsert(&file, 0)?;
        self.meta_with_seq(&file)
    }

    /// Threads from the index, active first then most recently updated.
    pub(crate) fn list_threads_blocking(&self) -> Result<Vec<ThreadMeta>> {
        let index = self.lock_index()?;
        Ok(index.sorted().iter().map(entry_to_meta).collect())
    }

    pub(crate) fn rename_thread_blocking(
        &self,
        thread: ThreadId,
        title: &str,
    ) -> Result<ThreadMeta> {
        let mut file = self.require_thread_file(thread)?;
        file.title = crate::domain::thread_file::normalize_title(title);
        file.touch();
        crate::store::fs_util::write_json_atomic(&self.resolve_paths(thread).thread_json(), &file)?;
        if file.parent_thread_id.is_none() {
            self.index_upsert(&file, self.highest_seq_of(thread)?)?;
        }
        self.meta_with_seq(&file)
    }

    pub(crate) fn set_archived_blocking(
        &self,
        thread: ThreadId,
        archived: bool,
    ) -> Result<ThreadMeta> {
        let mut file = self.require_thread_file(thread)?;
        file.archived = archived;
        file.touch();
        crate::store::fs_util::write_json_atomic(&self.resolve_paths(thread).thread_json(), &file)?;
        if file.parent_thread_id.is_none() {
            self.index_upsert(&file, self.highest_seq_of(thread)?)?;
        }
        self.meta_with_seq(&file)
    }

    pub(crate) fn set_thread_runtime_blocking(
        &self,
        thread: ThreadId,
        runtime: ark_contract::ThreadRuntimeSettings,
    ) -> Result<ThreadMeta> {
        let mut file = self.require_thread_file(thread)?;
        file.workspace = runtime.workspace;
        file.provider_id = runtime.provider_id;
        file.model = runtime.model;
        file.autonomy = runtime.autonomy;
        file.reasoning_effort = runtime.reasoning_effort;
        file.touch();
        crate::store::fs_util::write_json_atomic(&self.resolve_paths(thread).thread_json(), &file)?;
        if file.parent_thread_id.is_none() {
            self.index_upsert(&file, self.highest_seq_of(thread)?)?;
        }
        self.meta_with_seq(&file)
    }

    /// Highest durable `seq` for a metadata refresh: the index watermark first,
    /// the log read only as fallback.
    ///
    /// The index watermark only ever lags: appends refresh it right after the
    /// durable append, rewind resets it to `last_seq`, and startup reconcile
    /// catches a stale row up. Reading the whole log here would make every
    /// rename/archive/settings edit pay an O(transcript) scan for a number the
    /// index already carries. A missing row (deleted index snapshot, fresh
    /// process before reconcile) falls back to the log so the refresh still
    /// writes the real watermark instead of regressing the index to 0.
    pub(crate) fn highest_seq_of(&self, thread: ThreadId) -> Result<u64> {
        highest_seq_from(&self.index, &self.resolve_paths(thread), thread)
    }

    /// Write a forked copy of `(0, upto_seq]` into a brand-new thread directory.
    pub(crate) fn fork_blocking(&self, thread: ThreadId, upto_seq: u64) -> Result<ThreadMeta> {
        let source = self.require_thread_file(thread)?;
        let source_paths = self.resolve_paths(thread);
        if crate::store::fs_util::path_entry_exists(&source_paths.compacted_jsonl()) {
            return Err(ArkError::conflict(format!(
                "cannot fork thread {thread}: source log is compacted"
            )));
        }
        let events = crate::store::event_log::read_log_blocking(&source_paths)?
            .events
            .into_iter()
            .filter(|event| event.seq() <= upto_seq)
            .collect::<Vec<_>>();
        let source_max = events.iter().map(RuntimeEvent::seq).max().unwrap_or(0);
        let copied_max = events.last().map(RuntimeEvent::seq).unwrap_or(0);
        if upto_seq > source_max || (upto_seq > 0 && copied_max != upto_seq) {
            return Err(ArkError::validation(format!(
                "cannot fork thread {thread} at seq {upto_seq}: source log ends at {source_max}"
            )));
        }
        let target = ThreadId::new();
        let mut forked = source.forked_from(target);
        forked.fork_at_seq = Some(upto_seq);
        let paths = self.create_thread_dir(&forked)?;
        let mut body = String::new();
        for event in &events {
            let retargeted = crate::domain::retarget::retarget_event(event, target);
            body.push_str(&crate::store::event_log::encode_event(&retargeted)?);
        }
        crate::store::fs_util::write_atomic(&paths.events_jsonl(), body.as_bytes())?;
        // The copied events project to a render prefix. Record its size so the
        // canvas can fold exactly these inherited rows instead of presenting the
        // fork as a second copy of the whole source transcript.
        let inherited = crate::store::items_log::rebuild_items_blocking(&paths)?;
        forked.inherited_item_count = Some(inherited.len() as u32);
        crate::store::fs_util::write_json_atomic(&paths.thread_json(), &forked)?;
        self.index_upsert(&forked, upto_seq)?;
        let mut meta = forked.to_meta();
        meta.last_seq = Some(upto_seq);
        Ok(meta)
    }

    /// Append a child-run record and refresh the derived child index.
    ///
    /// The authoritative append, index rebuild and locator update are one
    /// parent-scoped transaction. This shares the same lock as delete's
    /// read/modify/write, so deleting one child cannot overwrite another
    /// child's concurrent status append.
    ///
    /// The two writes are deliberately **not** treated as equally fatal: the log
    /// line is the system of record, while `index.json` is a cache. Reporting a
    /// landed append as failed made the delegation runtime believe a stored
    /// terminal row had not been written and keep the child `running` in memory
    /// until the next restart (P1-3).
    pub(crate) fn append_child_run_blocking(&self, record: &ChildRunRecord) -> Result<()> {
        self.with_child_log_lock(record.parent_thread_id, |cache| {
            let parent = record.parent_thread_id;
            let parent_paths = self.thread_paths(parent);
            let child_paths = self.paths.child(&parent, &record.child_id);
            self.registry.ensure_not_deleting(&child_paths)?;
            let location = crate::domain::child_index::ChildLocation::new(
                parent,
                self.paths.child_rel(&parent, &record.child_id),
            );
            // Reserve ownership before disk I/O so other parents cannot claim
            // the same id. Never hold the shared locator across log I/O.
            let inserted = {
                let mut locator = self
                    .children
                    .lock()
                    .map_err(|_| ArkError::internal("child locator lock poisoned"))?;
                let first = locator.get(&record.child_id).is_none();
                locator.claim(record.child_id, location)?;
                first
            };
            if let Err(error) = crate::store::child_store::append_child_run_blocking(
                &parent_paths,
                record,
                self.config.limits().fsync_on_append,
            ) {
                if inserted {
                    if let Ok(mut locator) = self.children.lock() {
                        locator.remove(&record.child_id);
                    }
                }
                *cache = Default::default();
                return Err(error);
            }
            // Cache only: a failure here is reported, never propagated, because
            // the next read or reconcile rebuilds it from the log.
            if let Err(err) = cache.record(&parent_paths, record) {
                tracing::warn!(
                    parent = %parent,
                    child = %record.child_id,
                    error = %err.message,
                    "child-run record stored but its derived index could not be rebuilt"
                );
            }
            Ok(())
        })
    }
}

/// Highest durable `seq` from the index watermark, with the log as fallback.
///
/// Shared by the blocking metadata paths so an off-thread read and an inline
/// refresh can never disagree about which number is authoritative.
fn highest_seq_from(
    index: &Mutex<ThreadIndex>,
    paths: &ThreadPaths,
    thread: ThreadId,
) -> Result<u64> {
    if let Ok(index) = index.lock() {
        if let Some(entry) = index.get(&thread) {
            return Ok(entry.indexed_seq);
        }
    }
    // Propagate the log error: falling back to 0 on a corrupt log would
    // silently rewrite the index watermark while the bad line stays on disk.
    Ok(crate::store::event_log::read_log_blocking(paths)?.max_seq)
}

/// Read one thread's metadata row plus its durable watermark.
///
/// Blocking by design: `thread.json` and the log fallback are file reads, so
/// the async facade runs this on the blocking pool instead of an async worker.
fn read_thread_meta(
    paths: &ThreadPaths,
    index: &Mutex<ThreadIndex>,
    thread: ThreadId,
) -> Result<ThreadMeta> {
    let file = crate::domain::thread_file::read(paths)
        .ok_or_else(|| ArkError::not_found(format!("thread {thread} does not exist")))?;
    let mut meta = file.to_meta();
    meta.last_seq = Some(highest_seq_from(index, paths, thread)?);
    Ok(meta)
}

fn entry_to_meta(entry: &IndexEntry) -> ThreadMeta {
    ThreadMeta {
        thread_id: entry.thread_id,
        title: entry.title.clone(),
        // The index carries the real creation time from `thread.json`; older
        // snapshots without the field fall back to the last update time.
        created_at: entry.created_at.unwrap_or(entry.updated_at),
        updated_at: entry.updated_at,
        archived: entry.archived,
        // The mirror keeps the list's project grouping in step with
        // `thread.json` without reopening every metadata file.
        runtime: ark_contract::ThreadRuntimeSettings {
            workspace: entry.workspace.clone(),
            ..Default::default()
        },
        forked_from: entry.forked_from,
        fork_at_seq: entry.fork_at_seq,
        inherited_item_count: entry.inherited_item_count,
        // The index watermark is the durable event high-water mark. Exposing it
        // here keeps the list watermark in step with the detail watermark, so an
        // SSE subscribe never replays history the canvas already seeded.
        last_seq: Some(entry.indexed_seq),
        last_event_at: entry.last_event_at,
    }
}

#[async_trait::async_trait]
impl SessionStore for FileSessionStore {
    async fn create_thread(&self, title: &str) -> Result<ThreadMeta> {
        self.create_thread_blocking(title)
    }

    async fn list_threads(&self) -> Result<Vec<ThreadMeta>> {
        self.list_threads_blocking()
    }

    async fn get_thread(&self, thread: ThreadId) -> Result<ThreadMeta> {
        // `thread.json` and the log fallback are blocking reads: keep them off
        // the async worker, since every turn-start and detail read calls this.
        let paths = self.resolve_paths(thread);
        let index = Arc::clone(&self.index);
        tokio::task::spawn_blocking(move || read_thread_meta(&paths, &index, thread))
            .await
            .map_err(|error| ArkError::internal(format!("thread metadata task failed: {error}")))?
    }

    async fn rename_thread(&self, thread: ThreadId, title: &str) -> Result<ThreadMeta> {
        self.rename_thread_blocking(thread, title)
    }

    async fn set_archived(&self, thread: ThreadId, archived: bool) -> Result<ThreadMeta> {
        self.set_archived_blocking(thread, archived)
    }

    async fn set_thread_runtime(
        &self,
        thread: ThreadId,
        runtime: ark_contract::ThreadRuntimeSettings,
    ) -> Result<ThreadMeta> {
        self.set_thread_runtime_blocking(thread, runtime)
    }

    async fn delete_thread(&self, thread: ThreadId) -> Result<()> {
        self.require_thread_file(thread)?;
        self.ensure_no_active_children(thread)?;
        let paths = self.thread_paths(thread);
        let deletion = self.registry.begin_delete(&paths)?;
        deletion.drain().await;
        let tombstone = self.child_store(thread).tombstone_children();
        let result = (|| {
            self.remove_thread_dir(thread)?;
            if let Some(tombstone) = tombstone {
                let _ = crate::store::child_store::finish_children_delete_blocking(&tombstone);
            }
            Ok(())
        })();
        deletion.complete(result.is_ok())?;
        result
    }

    async fn append_event(&self, thread: ThreadId, event: RuntimeEvent) -> Result<RuntimeEvent> {
        // Resolve through the locator: a child run writes into
        // `threads/<parent>/children/<child>/`, never a phantom top-level thread.
        let paths = self.resolve_paths(thread);
        let writer = self.registry.writer_for(thread, &paths)?;
        let stored = writer.append(event).await?;
        // Test-only scheduling point: the actor has already updated the index.
        // Delaying this caller's completion must not change the watermark.
        #[cfg(test)]
        self.wait_for_index_test_gate().await;
        Ok(stored)
    }

    async fn replay_events(&self, thread: ThreadId, since_seq: u64) -> Result<Vec<RuntimeEvent>> {
        let paths = self.resolve_paths(thread);
        let writer = self.registry.writer_for(thread, &paths)?;
        writer.replay(since_seq).await
    }

    async fn replay_with_watermark(
        &self,
        thread: ThreadId,
        since_seq: u64,
    ) -> Result<ark_ports::ProjectionReplay> {
        let paths = self.resolve_paths(thread);
        let writer = self.registry.writer_for(thread, &paths)?;
        writer.replay_with_watermark(since_seq).await
    }

    async fn replay_child_completion_events(&self, thread: ThreadId) -> Result<Vec<RuntimeEvent>> {
        let paths = self.resolve_paths(thread);
        let writer = self.registry.writer_for(thread, &paths)?;
        writer.child_completion_events().await
    }

    async fn replay_auto_delivery_events(&self, thread: ThreadId) -> Result<Vec<RuntimeEvent>> {
        let paths = self.resolve_paths(thread);
        self.registry
            .writer_for(thread, &paths)?
            .auto_delivery_events()
            .await
    }

    async fn replay_interaction_events(&self, thread: ThreadId) -> Result<Vec<RuntimeEvent>> {
        let paths = self.resolve_paths(thread);
        let writer = self.registry.writer_for(thread, &paths)?;
        writer.interaction_events().await
    }

    async fn replay_attachment_events(&self, thread: ThreadId) -> Result<Vec<RuntimeEvent>> {
        let paths = self.resolve_paths(thread);
        let writer = self.registry.writer_for(thread, &paths)?;
        writer.attachment_events().await
    }

    async fn replay_events_of_kinds(
        &self,
        thread: ThreadId,
        kinds: &[ark_contract::EventKind],
    ) -> Result<ark_ports::ProjectionReplay> {
        let paths = self.resolve_paths(thread);
        let writer = self.registry.writer_for(thread, &paths)?;
        let (events, watermark) = writer.events_of_kinds(kinds.to_vec()).await?;
        Ok(ark_ports::ProjectionReplay { events, watermark })
    }

    async fn highest_seq(&self, thread: ThreadId) -> Result<u64> {
        let paths = self.resolve_paths(thread);
        let writer = self.registry.writer_for(thread, &paths)?;
        writer.watermark().await
    }

    async fn read_item_snapshot(
        &self,
        thread: ThreadId,
        kinds: &[ark_contract::EventKind],
    ) -> Result<ark_ports::ItemSnapshot> {
        let paths = self.resolve_paths(thread);
        let writer = self.registry.writer_for(thread, &paths)?;
        writer.read_item_snapshot(kinds.to_vec()).await
    }

    async fn read_items(&self, thread: ThreadId) -> Result<Vec<ThreadItem>> {
        let paths = self.resolve_paths(thread);
        let writer = self.registry.writer_for(thread, &paths)?;
        // The actor first completes any pending rewind, then reads the disk
        // projection while serialized with every write for this thread.
        writer.read_items().await
    }

    async fn subscribe(&self, thread: ThreadId, since_seq: u64) -> Result<SubscribeTicket> {
        let paths = self.resolve_paths(thread);
        let writer = self.registry.writer_for(thread, &paths)?;
        let snapshot = writer.snapshot_and_subscribe(since_seq).await?;
        Ok(SubscribeTicket {
            backlog: snapshot.backlog,
            watermark: snapshot.watermark,
            live: snapshot.live,
        })
    }

    async fn fork_thread(&self, thread: ThreadId, upto_seq: u64) -> Result<ThreadMeta> {
        self.fork_blocking(thread, upto_seq)
    }

    async fn rewind_thread(
        &self,
        thread: ThreadId,
        rewind_from_seq: u64,
        target_turn_id: Option<ark_common::TurnId>,
    ) -> Result<ark_contract::RewindResponse> {
        let paths = self.resolve_paths(thread);
        let writer = self.registry.writer_for(thread, &paths)?;
        let result = writer.rewind(rewind_from_seq, target_turn_id).await?;
        // The actor recomputed both watermark and last activity before acking.
        #[cfg(test)]
        self.wait_for_index_test_gate().await;
        Ok(result)
    }

    async fn rewind_record(
        &self,
        thread: ThreadId,
        rewind_from_seq: Option<u64>,
        target_turn_id: Option<ark_common::TurnId>,
    ) -> Result<Option<ark_contract::RewindResponse>> {
        let paths = self.resolve_paths(thread);
        let writer = self.registry.writer_for(thread, &paths)?;
        writer.rewind_record(rewind_from_seq, target_turn_id).await
    }

    async fn create_child_run(
        &self,
        parent: ThreadId,
        child: ark_common::ChildId,
        label: &str,
    ) -> Result<()> {
        self.require_thread_file(parent)?;
        // `create_child_dir` enforces the depth policy, so a child of a child is
        // refused at the one place that can actually create directories.
        run_child_io(|| {
            self.with_child_log_lock(parent, |_| {
                let paths = self.paths.child(&parent, &child);
                self.registry.ensure_not_deleting(&paths)?;
                self.child_store(parent)
                    .create_child_dir(child, label)
                    .map(|_| ())
            })
        })
    }

    async fn append_child_run(&self, record: ChildRunRecord) -> Result<()> {
        run_child_io(|| self.append_child_run_blocking(&record))
    }

    async fn latest_child_run(
        &self,
        parent: ThreadId,
        child: ark_common::ChildId,
    ) -> Result<Option<ChildRunRecord>> {
        self.require_thread_file(parent)?;
        run_child_io(|| {
            self.with_child_log_lock(parent, |_| {
                crate::store::child_store::latest_child_run_blocking(
                    &self.thread_paths(parent),
                    child,
                )
            })
        })
    }

    async fn list_child_runs(&self, parent: ThreadId) -> Result<Vec<ChildRunRecord>> {
        self.require_thread_file(parent)?;
        run_child_io(|| {
            self.with_child_log_lock(parent, |_| {
                Ok(crate::store::child_store::read_child_runs_blocking(
                    &self.thread_paths(parent),
                ))
            })
        })
    }

    async fn delete_child_run(&self, parent: ThreadId, child: ark_common::ChildId) -> Result<bool> {
        self.require_thread_file(parent)?;
        let paths = self.thread_paths(parent);
        let child_paths = self.paths.child(&parent, &child);
        // Block new event writers first, then drain without holding the parent
        // log lock. The authoritative record is removed only inside the final
        // synchronous critical section, so cancellation leaves it replayable.
        let deletion = match self.registry.begin_delete(&child_paths) {
            Ok(deletion) => deletion,
            Err(error) if error.code == ArkErrorCode::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        deletion.drain().await;
        #[cfg(test)]
        self.wait_for_child_delete_test_gate().await;
        self.with_child_log_lock(parent, |cache| {
            *cache = Default::default();
            let removed = crate::store::child_store::remove_child_run_blocking(
                &paths,
                child,
                self.config.limits().fsync_on_append,
            )?;
            if !removed {
                deletion.complete(false)?;
                return Ok(false);
            }
            let result = crate::store::child_store::remove_child_dir_blocking(&paths, child);
            if result.is_ok() {
                if let Ok(mut locator) = self.children.lock() {
                    locator.remove(&child);
                }
            }
            deletion.complete(result.is_ok())?;
            result?;
            Ok(true)
        })
    }
}

#[async_trait::async_trait]
impl ark_ports::EventSink for FileSessionStore {
    async fn publish_child(
        &self,
        thread: ThreadId,
        turn: ark_common::TurnId,
        event: RuntimeEvent,
    ) -> Result<bool> {
        self.registry
            .writer_for(thread, &self.resolve_paths(thread))?
            .append_child(turn, event)
            .await
    }

    async fn publish(&self, thread: ThreadId, event: RuntimeEvent) -> Result<RuntimeEvent> {
        self.append_event(thread, event).await
    }

    async fn subscribe(&self, thread: ThreadId, since_seq: u64) -> Result<ark_ports::Subscription> {
        let ticket = SessionStore::subscribe(self, thread, since_seq).await?;
        Ok(ark_ports::Subscription {
            backlog: ticket.backlog,
            watermark: ticket.watermark,
            live: ticket.live,
        })
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "thread_ops_review_tests.rs"]
mod review_tests;
