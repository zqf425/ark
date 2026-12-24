//! Per-thread writer registry: one live actor per thread directory.
//!
//! Design 7.4.3 requires exactly one writer per session directory. The registry
//! is the mapping that enforces it: `writer_for` returns the existing handle if
//! one is alive, and only then opens a new `WriterState`.

use crate::config::StoreLimits;
use crate::domain::diagnostics::DiagnosticSink;
use crate::domain::layout::ThreadPaths;
use crate::store::writer_actor::{WriterHandle, WriterObserver};
use crate::store::writer_state::WriterState;
use ark_common::{ArkError, Result, ThreadId};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use tokio::sync::watch;

/// Capacity of the per-writer command queue.
const WRITER_QUEUE_CAPACITY: usize = 256;

#[derive(Default)]
struct RegistryState {
    writers: HashMap<String, WriterHandle>,
    opening: HashMap<String, Opening>,
    deleting: Vec<PathBuf>,
    deleted: Vec<PathBuf>,
}

impl RegistryState {
    fn check_open(&self, thread: ThreadId, paths: &ThreadPaths) -> Result<()> {
        if self
            .deleting
            .iter()
            .any(|root| paths.dir().starts_with(root))
        {
            return Err(ArkError::conflict(format!(
                "thread {thread} is being deleted"
            )));
        }
        // After restart there is no tombstone for a previously removed directory.
        if self
            .deleted
            .iter()
            .any(|root| paths.dir().starts_with(root))
            || !paths.exists()
        {
            return Err(ArkError::not_found(format!(
                "thread {thread} does not exist"
            )));
        }
        Ok(())
    }
}

// Acquisitions are synchronous, but deletion must be able to drain an open
// asynchronously. Dropping the sole sender completes every subscribed drain.
struct Opening {
    ready: Arc<Condvar>,
    done: watch::Sender<()>,
}

struct OpenGuard<'a> {
    registry: &'a WriterRegistry,
    key: &'a str,
}

impl Drop for OpenGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.registry.lock() {
            if let Some(opening) = state.opening.remove(self.key) {
                opening.ready.notify_all();
            }
        }
    }
}

/// Map from directory key to live writer handle.
pub struct WriterRegistry {
    limits: StoreLimits,
    diagnostics: Arc<dyn DiagnosticSink>,
    observer: Arc<dyn WriterObserver>,
    inner: Mutex<RegistryState>,
}

/// Blocks new writers below one directory, then drains every existing actor.
///
/// Dropping an unfinished guard reopens acquisition, which makes cancellation
/// before filesystem deletion fail safe rather than permanently blocking a live
/// thread. Successful deletion leaves a tombstone root until the store closes.
pub(crate) struct WriterDeleteGuard<'a> {
    registry: &'a WriterRegistry,
    root: PathBuf,
    handles: Vec<WriterHandle>,
    openings: Vec<watch::Receiver<()>>,
    completed: bool,
}

impl WriterDeleteGuard<'_> {
    pub(crate) async fn drain(&self) {
        for handle in &self.handles {
            handle.shutdown().await;
        }
        for opening in &self.openings {
            let _ = opening.clone().changed().await;
        }
    }

    pub(crate) fn complete(mut self, removed: bool) -> Result<()> {
        self.registry.finish_delete(&self.root, removed)?;
        self.completed = true;
        Ok(())
    }
}

impl Drop for WriterDeleteGuard<'_> {
    fn drop(&mut self) {
        if !self.completed {
            let _ = self.registry.finish_delete(&self.root, false);
        }
    }
}

impl WriterRegistry {
    pub fn new(
        limits: StoreLimits,
        diagnostics: Arc<dyn DiagnosticSink>,
        observer: Arc<dyn WriterObserver>,
    ) -> Self {
        Self {
            limits,
            diagnostics,
            observer,
            inner: Mutex::new(RegistryState::default()),
        }
    }

    /// Get or open the writer for a `ThreadId` at `&ThreadPaths`.
    /// Returns `Result<WriterHandle>` for the directory's single actor.
    pub fn writer_for(&self, thread: ThreadId, paths: &ThreadPaths) -> Result<WriterHandle> {
        let key = paths.key();
        let mut guard = self.lock()?;
        loop {
            guard.check_open(thread, paths)?;
            if let Some(handle) = guard.writers.get(&key) {
                if handle.is_alive() {
                    return Ok(handle.clone());
                }
                guard.writers.remove(&key);
            }
            let Some(opening) = guard.opening.get(&key) else {
                break;
            };
            let ready = opening.ready.clone();
            guard = ready
                .wait(guard)
                .map_err(|_| ArkError::internal("writer registry lock poisoned"))?;
        }
        // Recovery can rewrite files. Reserve the directory before releasing
        // the registry, and keep the reservation until publication or failure.
        guard.opening.insert(
            key.clone(),
            Opening {
                ready: Arc::new(Condvar::new()),
                done: watch::Sender::new(()),
            },
        );
        drop(guard);
        let _opening = OpenGuard {
            registry: self,
            key: &key,
        };
        let state = WriterState::open(
            thread,
            paths.clone(),
            self.limits.clone(),
            self.diagnostics.clone(),
        )?;
        let mut guard = self.lock()?;
        guard.check_open(thread, paths)?;
        let handle =
            WriterHandle::spawn_observed(state, WRITER_QUEUE_CAPACITY, self.observer.clone());
        guard.writers.insert(key.clone(), handle.clone());
        Ok(handle)
    }

    /// Reject child-log mutations below a directory being deleted or already removed.
    pub(crate) fn ensure_not_deleting(&self, paths: &ThreadPaths) -> Result<()> {
        let guard = self.lock()?;
        if guard
            .deleting
            .iter()
            .any(|root| paths.dir().starts_with(root))
        {
            return Err(ArkError::conflict("child session is being deleted"));
        }
        if guard
            .deleted
            .iter()
            .any(|root| paths.dir().starts_with(root))
        {
            return Err(ArkError::not_found("child session does not exist"));
        }
        Ok(())
    }

    /// Atomically block acquisition below `paths` and detach its live writers.
    pub(crate) fn begin_delete(&self, paths: &ThreadPaths) -> Result<WriterDeleteGuard<'_>> {
        let root = paths.dir().to_path_buf();
        let mut guard = self.lock()?;
        if guard
            .deleting
            .iter()
            .any(|existing| paths_overlap(existing, &root))
        {
            return Err(ArkError::conflict("thread deletion is already in progress"));
        }
        if guard
            .deleted
            .iter()
            .any(|existing| paths_overlap(existing, &root))
        {
            return Err(ArkError::not_found("thread has already been deleted"));
        }
        guard.deleting.push(root.clone());
        let openings = guard
            .opening
            .iter()
            .filter(|(key, _)| Path::new(key).starts_with(&root))
            .map(|(_, opening)| opening.done.subscribe())
            .collect();
        let mut handles = Vec::new();
        guard.writers.retain(|key, handle| {
            if Path::new(key).starts_with(&root) {
                handles.push(handle.clone());
                false
            } else {
                true
            }
        });
        Ok(WriterDeleteGuard {
            registry: self,
            root,
            handles,
            openings,
            completed: false,
        })
    }

    fn finish_delete(&self, root: &Path, removed: bool) -> Result<()> {
        let mut guard = self.lock()?;
        guard.deleting.retain(|path| path != root);
        if removed && !guard.deleted.iter().any(|path| path == root) {
            guard.deleted.push(root.to_path_buf());
        }
        Ok(())
    }

    /// Drop the handle for `paths` without touching the directory.
    pub fn forget(&self, paths: &ThreadPaths) -> Option<WriterHandle> {
        self.lock().ok()?.writers.remove(&paths.key())
    }

    /// All live handles, used to close writers before a directory is removed.
    pub fn drain(&self) -> Vec<WriterHandle> {
        match self.lock() {
            Ok(mut guard) => guard.writers.drain().map(|(_, handle)| handle).collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn live_count(&self) -> usize {
        self.lock().map(|guard| guard.writers.len()).unwrap_or(0)
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, RegistryState>> {
        self.inner
            .lock()
            .map_err(|_| ArkError::internal("writer registry lock poisoned"))
    }
}

fn paths_overlap(left: &Path, right: &Path) -> bool {
    left.starts_with(right) || right.starts_with(left)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::diagnostics::{DiagnosticKind, MemoryDiagnostics, StoreDiagnostic};
    use crate::store::tests::TempDir;
    use crate::store::writer_actor::NoopWriterObserver;
    use std::sync::mpsc;
    use std::time::Duration;
    use tokio::time::timeout;

    fn registry() -> WriterRegistry {
        WriterRegistry::new(
            StoreLimits::for_tests(),
            Arc::new(MemoryDiagnostics::new()),
            Arc::new(NoopWriterObserver),
        )
    }

    fn thread_paths(dir: &TempDir) -> (ThreadPaths, ThreadId) {
        let thread = ThreadId::new();
        let paths = ThreadPaths::new(dir.path().join(thread.to_string()));
        crate::store::fs_util::ensure_dir(paths.dir()).unwrap();
        crate::store::fs_util::write_json_atomic(
            &paths.thread_json(),
            &crate::domain::thread_file::ThreadFile::new(thread, "test"),
        )
        .unwrap();
        (paths, thread)
    }

    struct PauseRepair {
        started: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }

    impl DiagnosticSink for PauseRepair {
        fn record(&self, diagnostic: StoreDiagnostic) {
            if diagnostic.kind == DiagnosticKind::TailRepaired {
                self.started.send(()).unwrap();
                self.release
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
            }
        }
    }

    struct PausedOpen {
        registry: Arc<WriterRegistry>,
        task: tokio::task::JoinHandle<Result<WriterHandle>>,
        resume: mpsc::Sender<()>,
    }

    fn pause_cold_open(paths: &ThreadPaths, thread: ThreadId) -> PausedOpen {
        std::fs::write(paths.events_jsonl(), b"{").unwrap();
        let (started, ready) = mpsc::channel();
        let (resume, release) = mpsc::channel();
        let registry = Arc::new(WriterRegistry::new(
            StoreLimits::for_tests(),
            Arc::new(PauseRepair {
                started,
                release: Mutex::new(release),
            }),
            Arc::new(NoopWriterObserver),
        ));
        let opener = registry.clone();
        let paths = paths.clone();
        let task = tokio::task::spawn_blocking(move || opener.writer_for(thread, &paths));
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        PausedOpen {
            registry,
            task,
            resume,
        }
    }

    #[tokio::test]
    async fn delete_drains_an_in_progress_open_before_removing_the_directory() {
        let dir = TempDir::new("registry-delete-opening");
        let (paths, thread) = thread_paths(&dir);
        let PausedOpen {
            registry,
            task,
            resume,
        } = pause_cold_open(&paths, thread);
        let deletion = registry.begin_delete(&paths).unwrap();
        let early = tokio::select! {
            biased;
            () = deletion.drain() => true,
            () = std::future::ready(()) => false,
        };
        if !early {
            resume.send(()).unwrap();
            timeout(Duration::from_secs(5), deletion.drain())
                .await
                .unwrap();
        }
        std::fs::remove_dir_all(paths.dir()).unwrap();
        deletion.complete(true).unwrap();
        if early {
            resume.send(()).unwrap();
        }
        assert!(
            task.await.unwrap().is_err(),
            "must not publish the late writer"
        );
        assert!(!early, "deletion bypassed ongoing log recovery");
        assert_eq!(registry.live_count(), 0);
        assert!(registry.writer_for(thread, &paths).is_err());
    }

    #[tokio::test]
    async fn only_the_same_directory_waits_for_a_cold_open() {
        let dir = TempDir::new("registry-open-once");
        let (paths, thread) = thread_paths(&dir);
        let (other_paths, other) = thread_paths(&dir);
        let PausedOpen {
            registry,
            task,
            resume,
        } = pause_cold_open(&paths, thread);
        let opener = registry.clone();
        let independent =
            tokio::task::spawn_blocking(move || opener.writer_for(other, &other_paths));
        timeout(Duration::from_secs(3), independent)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let opener = registry.clone();
        let (started, ready) = tokio::sync::oneshot::channel();
        let mut duplicate = tokio::task::spawn_blocking(move || {
            started.send(()).unwrap();
            opener.writer_for(thread, &paths)
        });
        ready.await.unwrap();
        let early = timeout(Duration::from_millis(50), &mut duplicate).await;
        resume.send(()).unwrap();
        assert!(early.is_err(), "second open bypassed ongoing log recovery");
        let first = task.await.unwrap().unwrap();
        let second = timeout(Duration::from_secs(5), duplicate)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(registry.live_count(), 2);
        first.shutdown().await;
        assert!(!second.is_alive());
    }

    #[tokio::test]
    async fn missing_thread_file_prevents_publication_after_open() {
        let dir = TempDir::new("registry-open-missing");
        let (paths, thread) = thread_paths(&dir);
        let PausedOpen {
            registry,
            task,
            resume,
        } = pause_cold_open(&paths, thread);
        std::fs::remove_file(paths.thread_json()).unwrap();
        resume.send(()).unwrap();
        assert!(
            matches!(task.await.unwrap(), Err(err) if err.code == ark_common::ArkErrorCode::NotFound)
        );
        assert_eq!(registry.live_count(), 0);
    }

    #[tokio::test]
    async fn the_same_directory_yields_the_same_writer() {
        let dir = TempDir::new("registry-same");
        let (paths, thread) = thread_paths(&dir);
        let registry = registry();
        let first = registry.writer_for(thread, &paths).unwrap();
        let second = registry.writer_for(thread, &paths).unwrap();
        assert!(first.is_alive());
        assert_eq!(registry.live_count(), 1);
        drop(second);

        first
            .append(crate::store::tests::event_at(thread, 1))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_dead_writer_is_replaced() {
        let dir = TempDir::new("registry-dead");
        let (paths, thread) = thread_paths(&dir);
        let registry = registry();
        let first = registry.writer_for(thread, &paths).unwrap();
        first.shutdown().await;
        assert!(!first.is_alive());
        let second = registry.writer_for(thread, &paths).unwrap();
        assert!(second.is_alive());
    }

    #[tokio::test]
    async fn forgetting_removes_the_handle() {
        let dir = TempDir::new("registry-forget");
        let (paths, thread) = thread_paths(&dir);
        let registry = registry();
        registry.writer_for(thread, &paths).unwrap();
        assert!(registry.forget(&paths).is_some());
        assert!(registry.forget(&paths).is_none());
        assert_eq!(registry.live_count(), 0);
    }
}
