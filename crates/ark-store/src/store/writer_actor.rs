//! Single-writer actor: the only place a `seq` is allocated.
//!
//! Design 7.4.3. One task per thread directory owns `WriterState`. Callers hold
//! a `WriterHandle` and can only send commands, so two concurrent appends can
//! never interleave, and `SnapshotAndSubscribe` cannot race an append: both are
//! serialized by the same `recv` loop.
//!
//! Appends are short synchronous file writes executed inside the actor. That is
//! deliberate: the actor is the single serialization point, so an fsync here
//! back-pressures writers (which is correct) and never touches subscribers,
//! whose channels are bounded and drained with `try_send`.

use crate::store::writer_state::{Snapshot, WriterState};
use ark_common::{ArkError, Result, ThreadId};
use ark_contract::{EventKind, RewindResponse, RuntimeEvent, ThreadItem};
use ark_ports::{ItemSnapshot, ProjectionReplay};
use chrono::{DateTime, Utc};
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};

/// Side effects that must observe the same order as durable writer commands.
///
/// The store's index observer runs before the command acknowledgement and before
/// the actor receives its next command, so a delayed caller cannot publish an
/// older watermark over a newer append or rewind.
pub trait WriterObserver: Send + Sync {
    fn appended(&self, _event: &RuntimeEvent) {}
    fn rewound(&self, _thread: ThreadId, _last_seq: u64, _last_event_at: Option<DateTime<Utc>>) {}
}

pub(crate) struct NoopWriterObserver;

impl WriterObserver for NoopWriterObserver {}

/// Commands accepted by a writer actor (design 7.4.3, extended with the reads
/// the store facade needs so they also use the serialization point).
pub enum WriterCmd {
    Append {
        /// Boxed because `RuntimeEvent` is the largest payload by far: every
        /// slot of the writer command channel holds a `WriterCmd`, so an inline
        /// payload would cost 296 bytes per queued command even though most
        /// commands only carry a `u64`.
        event: Box<RuntimeEvent>,
        parent_turn: Option<ark_common::TurnId>,
        ack: oneshot::Sender<Result<Option<RuntimeEvent>>>,
    },
    SnapshotAndSubscribe {
        since_seq: u64,
        reply: oneshot::Sender<Result<Snapshot>>,
    },
    Watermark {
        reply: oneshot::Sender<Result<u64>>,
    },
    Replay {
        since_seq: u64,
        reply: oneshot::Sender<Result<ProjectionReplay>>,
    },
    ChildCompletionEvents {
        reply: oneshot::Sender<Result<Vec<RuntimeEvent>>>,
    },
    AutoDeliveryEvents {
        reply: oneshot::Sender<Result<Vec<RuntimeEvent>>>,
    },
    InteractionEvents {
        reply: oneshot::Sender<Result<Vec<RuntimeEvent>>>,
    },
    AttachmentEvents {
        reply: oneshot::Sender<Result<Vec<RuntimeEvent>>>,
    },
    EventsOfKinds {
        kinds: Vec<EventKind>,
        reply: oneshot::Sender<Result<ProjectionReplay>>,
    },
    Events {
        reply: oneshot::Sender<Result<Vec<RuntimeEvent>>>,
    },
    ReadItems {
        kinds: Vec<EventKind>,
        reply: oneshot::Sender<Result<ItemSnapshot>>,
    },
    Compact {
        keep_last: usize,
        reply: oneshot::Sender<Result<Option<u64>>>,
    },
    Rewind {
        rewind_from_seq: u64,
        target_turn_id: Option<ark_common::TurnId>,
        reply: oneshot::Sender<Result<RewindResponse>>,
    },
    RewindRecord {
        rewind_from_seq: Option<u64>,
        target_turn_id: Option<ark_common::TurnId>,
        reply: oneshot::Sender<Result<Option<RewindResponse>>>,
    },
    /// Stop accepting work and drop the actor.
    Shutdown,
}

/// Cloneable handle to one thread writer.
#[derive(Clone)]
pub struct WriterHandle {
    thread_id: ThreadId,
    tx: mpsc::Sender<WriterCmd>,
}

impl WriterHandle {
    /// Spawn the actor task that owns `state`.
    pub fn spawn(state: WriterState, queue_capacity: usize) -> Self {
        Self::spawn_observed(state, queue_capacity, Arc::new(NoopWriterObserver))
    }

    pub(crate) fn spawn_observed(
        state: WriterState,
        queue_capacity: usize,
        observer: Arc<dyn WriterObserver>,
    ) -> Self {
        let thread_id = state.thread_id();
        let (tx, rx) = mpsc::channel(queue_capacity.max(1));
        tokio::spawn(run(state, rx, observer));
        Self { thread_id, tx }
    }

    pub fn thread_id(&self) -> ThreadId {
        self.thread_id
    }

    /// Whether the actor task is still alive.
    pub fn is_alive(&self) -> bool {
        !self.tx.is_closed()
    }

    /// Append a RuntimeEvent and return its durable, sequenced RuntimeEvent.
    pub async fn append(&self, event: RuntimeEvent) -> Result<RuntimeEvent> {
        self.append_if_current(None, event)
            .await?
            .ok_or_else(|| ArkError::internal("unconditional append skipped"))
    }

    /// Append a child RuntimeEvent if parent TurnId survives rewind. Return
    /// whether the event was durably published.
    pub(crate) async fn append_child(
        &self,
        parent_turn: ark_common::TurnId,
        event: RuntimeEvent,
    ) -> Result<bool> {
        Ok(self
            .append_if_current(Some(parent_turn), event)
            .await?
            .is_some())
    }

    async fn append_if_current(
        &self,
        parent_turn: Option<ark_common::TurnId>,
        event: RuntimeEvent,
    ) -> Result<Option<RuntimeEvent>> {
        let (ack, rx) = oneshot::channel();
        self.send(WriterCmd::Append {
            parent_turn,
            event: Box::new(event),
            ack,
        })?;
        rx.await.map_err(|_| self.closed())?
    }

    /// Atomically watermark, read the backlog and register the live channel.
    pub async fn snapshot_and_subscribe(&self, since_seq: u64) -> Result<Snapshot> {
        let (reply, rx) = oneshot::channel();
        self.send(WriterCmd::SnapshotAndSubscribe { since_seq, reply })?;
        rx.await.map_err(|_| self.closed())?
    }

    pub async fn watermark(&self) -> Result<u64> {
        let (reply, rx) = oneshot::channel();
        self.send(WriterCmd::Watermark { reply })?;
        rx.await.map_err(|_| self.closed())?
    }

    pub async fn replay(&self, since_seq: u64) -> Result<Vec<RuntimeEvent>> {
        Ok(self.replay_with_watermark(since_seq).await?.events)
    }

    /// Replay after a u64 cursor. Returns ProjectionReplay including the writer watermark.
    pub(crate) async fn replay_with_watermark(&self, since_seq: u64) -> Result<ProjectionReplay> {
        let (reply, rx) = oneshot::channel();
        self.send(WriterCmd::Replay { since_seq, reply })?;
        rx.await.map_err(|_| self.closed())?
    }

    /// Reads the child-completion lifecycle records owned by this writer.
    ///
    /// Returns: child completion and acknowledgement events in sequence order.
    pub async fn child_completion_events(&self) -> Result<Vec<RuntimeEvent>> {
        let (reply, rx) = oneshot::channel();
        self.send(WriterCmd::ChildCompletionEvents { reply })?;
        rx.await.map_err(|_| self.closed())?
    }

    /// Read the ordered automatic inbox and turn starts in one writer snapshot.
    /// No arguments. Returns a Result containing the selected RuntimeEvents.
    pub async fn auto_delivery_events(&self) -> Result<Vec<RuntimeEvent>> {
        let (reply, rx) = oneshot::channel();
        self.send(WriterCmd::AutoDeliveryEvents { reply })?;
        rx.await.map_err(|_| self.closed())?
    }

    /// Reads only turn and interactive-gate lifecycle records from this writer.
    pub async fn interaction_events(&self) -> Result<Vec<RuntimeEvent>> {
        let (reply, rx) = oneshot::channel();
        self.send(WriterCmd::InteractionEvents { reply })?;
        rx.await.map_err(|_| self.closed())?
    }

    /// Reads only attachment association records from this writer.
    pub async fn attachment_events(&self) -> Result<Vec<RuntimeEvent>> {
        let (reply, rx) = oneshot::channel();
        self.send(WriterCmd::AttachmentEvents { reply })?;
        rx.await.map_err(|_| self.closed())?
    }

    /// Reads only the records of `kinds`, with the watermark of the same read.
    pub async fn events_of_kinds(&self, kinds: Vec<EventKind>) -> Result<(Vec<RuntimeEvent>, u64)> {
        let (reply, rx) = oneshot::channel();
        self.send(WriterCmd::EventsOfKinds { kinds, reply })?;
        let replay = rx.await.map_err(|_| self.closed())??;
        Ok((replay.events, replay.watermark))
    }

    pub async fn events(&self) -> Result<Vec<RuntimeEvent>> {
        let (reply, rx) = oneshot::channel();
        self.send(WriterCmd::Events { reply })?;
        rx.await.map_err(|_| self.closed())?
    }

    /// Read only this writer's rendered Vec<ThreadItem> without companion events.
    pub async fn read_items(&self) -> Result<Vec<ThreadItem>> {
        Ok(self.read_item_snapshot(Vec::new()).await?.items)
    }

    /// Read items with the requested Vec<EventKind>. Returns one ItemSnapshot.
    pub(crate) async fn read_item_snapshot(&self, kinds: Vec<EventKind>) -> Result<ItemSnapshot> {
        let (reply, rx) = oneshot::channel();
        self.send(WriterCmd::ReadItems { kinds, reply })?;
        rx.await.map_err(|_| self.closed())?
    }

    pub async fn compact(&self, keep_last: usize) -> Result<Option<u64>> {
        let (reply, rx) = oneshot::channel();
        self.send(WriterCmd::Compact { keep_last, reply })?;
        rx.await.map_err(|_| self.closed())?
    }

    pub async fn rewind(
        &self,
        rewind_from_seq: u64,
        target_turn_id: Option<ark_common::TurnId>,
    ) -> Result<RewindResponse> {
        let (reply, rx) = oneshot::channel();
        self.send(WriterCmd::Rewind {
            rewind_from_seq,
            target_turn_id,
            reply,
        })?;
        rx.await.map_err(|_| self.closed())?
    }

    /// Look up a durable rewind marker without replaying compacted history.
    pub async fn rewind_record(
        &self,
        rewind_from_seq: Option<u64>,
        target_turn_id: Option<ark_common::TurnId>,
    ) -> Result<Option<RewindResponse>> {
        let (reply, rx) = oneshot::channel();
        self.send(WriterCmd::RewindRecord {
            rewind_from_seq,
            target_turn_id,
            reply,
        })?;
        rx.await.map_err(|_| self.closed())?
    }

    /// Ask the actor to stop, then wait for the queue to drain.
    pub async fn shutdown(&self) {
        let _ = self.tx.send(WriterCmd::Shutdown).await;
        self.tx.closed().await;
    }

    fn send(&self, cmd: WriterCmd) -> Result<()> {
        self.tx.try_send(cmd).map_err(|err| match err {
            mpsc::error::TrySendError::Full(_) => ArkError::store(format!(
                "writer queue for thread {} is full",
                self.thread_id
            )),
            mpsc::error::TrySendError::Closed(_) => {
                ArkError::store(format!("writer for thread {} has stopped", self.thread_id))
            }
        })
    }

    fn closed(&self) -> ArkError {
        ArkError::store(format!(
            "writer for thread {} dropped the reply",
            self.thread_id
        ))
    }
}

fn auto_delivery_events(state: &WriterState) -> Vec<RuntimeEvent> {
    state
        .events()
        .iter()
        .filter(|event| {
            event.is_child_completion_lifecycle()
                || matches!(event, RuntimeEvent::TurnStarted { .. })
        })
        .cloned()
        .collect()
}

async fn run(
    mut state: WriterState,
    mut rx: mpsc::Receiver<WriterCmd>,
    observer: Arc<dyn WriterObserver>,
) {
    while let Some(cmd) = rx.recv().await {
        match cmd {
            WriterCmd::Append {
                parent_turn,
                event,
                ack,
            } => {
                let result = match parent_turn {
                    Some(turn) => state.append_child(turn, *event),
                    None => state.append(*event).map(Some),
                };
                if let Ok(Some(event)) = &result {
                    observer.appended(event);
                }
                let _ = ack.send(result);
            }
            WriterCmd::SnapshotAndSubscribe { since_seq, reply } => {
                let result = state.snapshot_and_subscribe(since_seq);
                let _ = reply.send(result);
            }
            WriterCmd::Watermark { reply } => {
                let result = read_after_recovery(&mut state, |state| state.watermark());
                let _ = reply.send(result);
            }
            WriterCmd::Replay { since_seq, reply } => {
                let result = read_after_recovery(&mut state, |state| ProjectionReplay {
                    events: state.replay(since_seq),
                    watermark: state.watermark(),
                });
                let _ = reply.send(result);
            }
            WriterCmd::ChildCompletionEvents { reply } => {
                let result = read_after_recovery(&mut state, WriterState::child_completion_events);
                let _ = reply.send(result);
            }
            WriterCmd::AutoDeliveryEvents { reply } => {
                let result = read_after_recovery(&mut state, auto_delivery_events);
                let _ = reply.send(result);
            }
            WriterCmd::InteractionEvents { reply } => {
                let result = read_after_recovery(&mut state, WriterState::interaction_events);
                let _ = reply.send(result);
            }
            WriterCmd::AttachmentEvents { reply } => {
                let result = read_after_recovery(&mut state, WriterState::attachment_events);
                let _ = reply.send(result);
            }
            WriterCmd::EventsOfKinds { kinds, reply } => {
                let result = read_after_recovery(&mut state, |state| projection(state, &kinds));
                let _ = reply.send(result);
            }
            WriterCmd::Events { reply } => {
                let result = read_after_recovery(&mut state, |state| state.events().to_vec());
                let _ = reply.send(result);
            }
            WriterCmd::ReadItems { kinds, reply } => {
                let result = read_items_after_recovery(&mut state, &kinds);
                let _ = reply.send(result);
            }
            WriterCmd::Compact { keep_last, reply } => {
                let result = state.compact(keep_last);
                let _ = reply.send(result);
            }
            WriterCmd::Rewind {
                rewind_from_seq,
                target_turn_id,
                reply,
            } => {
                let result = state.rewind(rewind_from_seq, target_turn_id);
                if let Ok(response) = &result {
                    let last_event_at = state.events().last().map(RuntimeEvent::timestamp);
                    observer.rewound(state.thread_id(), response.last_seq, last_event_at);
                }
                let _ = reply.send(result);
            }
            WriterCmd::RewindRecord {
                rewind_from_seq,
                target_turn_id,
                reply,
            } => {
                let result = read_after_recovery(&mut state, |state| {
                    state.rewind_record(rewind_from_seq, target_turn_id)
                });
                let _ = reply.send(result);
            }
            WriterCmd::Shutdown => break,
        }
    }
}

fn read_after_recovery<T>(
    state: &mut WriterState,
    read: impl FnOnce(&WriterState) -> T,
) -> Result<T> {
    state.prepare_command()?;
    Ok(read(state))
}

fn projection(state: &WriterState, kinds: &[EventKind]) -> ProjectionReplay {
    ProjectionReplay {
        // Ordinary item reads (including turn seeds) never scan the event log.
        events: if kinds.is_empty() {
            Vec::new()
        } else {
            state.events_of_kinds(kinds)
        },
        watermark: state.watermark(),
    }
}

fn read_items_after_recovery(state: &mut WriterState, kinds: &[EventKind]) -> Result<ItemSnapshot> {
    state.finish_pending_transactions()?;
    let items = state.read_items()?;
    Ok(ItemSnapshot {
        items,
        replay: projection(state, kinds),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::StoreLimits;
    use crate::domain::diagnostics::MemoryDiagnostics;
    use crate::domain::layout::ThreadPaths;
    use crate::store::tests::{event_at, TempDir};
    use std::sync::Arc;

    fn handle(dir: &TempDir, thread: ThreadId) -> WriterHandle {
        let state = WriterState::open(
            thread,
            ThreadPaths::new(dir.path().join("thread")),
            StoreLimits::for_tests(),
            Arc::new(MemoryDiagnostics::new()),
        )
        .unwrap();
        WriterHandle::spawn(state, 64)
    }

    #[tokio::test]
    async fn concurrent_appends_get_unique_monotonic_seqs() {
        let dir = TempDir::new("actor-concurrent");
        let thread = ThreadId::new();
        let writer = handle(&dir, thread);
        let mut tasks = Vec::new();
        for _ in 0..16 {
            let writer = writer.clone();
            tasks.push(tokio::spawn(async move {
                writer.append(event_at(thread, 1)).await.unwrap().seq()
            }));
        }
        let mut seqs = Vec::new();
        for task in tasks {
            seqs.push(task.await.unwrap());
        }
        seqs.sort_unstable();
        assert_eq!(seqs, (1..=16).collect::<Vec<u64>>());
        assert_eq!(writer.watermark().await.unwrap(), 16);
    }

    #[tokio::test]
    async fn snapshot_then_append_never_loses_an_event() {
        let dir = TempDir::new("actor-no-gap");
        let thread = ThreadId::new();
        let writer = handle(&dir, thread);
        writer.append(event_at(thread, 1)).await.unwrap();

        let mut snapshot = writer.snapshot_and_subscribe(0).await.unwrap();
        assert_eq!(snapshot.watermark, 1);
        assert_eq!(snapshot.backlog.len(), 1);

        for _ in 0..5 {
            writer.append(event_at(thread, 1)).await.unwrap();
        }
        let mut seqs: Vec<u64> = snapshot.backlog.iter().map(RuntimeEvent::seq).collect();
        while let Ok(event) = snapshot.live.try_recv() {
            seqs.push(event.seq());
        }
        assert_eq!(seqs, vec![1, 2, 3, 4, 5, 6]);
    }

    /// The requirement behind subscribe atomicity, exercised literally: write
    /// 100 events while a subscription is live and assert the concatenation of
    /// backlog and live has neither a gap nor a duplicate.
    #[tokio::test]
    async fn a_hundred_events_written_while_subscribed_have_no_gap_and_no_duplicate() {
        let dir = TempDir::new("actor-hundred");
        let thread = ThreadId::new();
        // A large live buffer keeps this test about ordering, not back-pressure:
        // the slow-client disconnect path has its own test above.
        let limits = StoreLimits {
            live_capacity: 512,
            ..StoreLimits::for_tests()
        };
        let state = WriterState::open(
            thread,
            ThreadPaths::new(dir.path().join("thread")),
            limits,
            Arc::new(MemoryDiagnostics::new()),
        )
        .unwrap();
        let writer = WriterHandle::spawn(state, 64);

        // Ten durable events first, so `subscribe` has a real backlog to return.
        for _ in 0..10 {
            writer.append(event_at(thread, 1)).await.unwrap();
        }

        let mut snapshot = writer.snapshot_and_subscribe(5).await.unwrap();
        assert_eq!(snapshot.watermark, 10);
        assert_eq!(snapshot.backlog.len(), 5, "backlog is (5, 10]");

        let producer = {
            let writer = writer.clone();
            tokio::spawn(async move {
                for _ in 0..100 {
                    writer.append(event_at(thread, 1)).await.unwrap();
                }
            })
        };

        let mut seqs: Vec<u64> = snapshot.backlog.iter().map(RuntimeEvent::seq).collect();
        while seqs.last().copied().unwrap_or(0) < 110 {
            match snapshot.live.recv().await {
                Some(event) => seqs.push(event.seq()),
                None => break,
            }
        }
        producer.await.unwrap();

        assert_eq!(
            seqs.len(),
            105,
            "5 backlog + 100 live, nothing counted twice"
        );
        assert_eq!(
            seqs,
            (6..=110).collect::<Vec<u64>>(),
            "strictly monotonic with no gap"
        );
    }

    #[tokio::test]
    async fn append_after_shutdown_reports_a_closed_writer() {
        let dir = TempDir::new("actor-shutdown");
        let thread = ThreadId::new();
        let writer = handle(&dir, thread);
        writer.shutdown().await;
        let err = writer.append(event_at(thread, 1)).await.unwrap_err();
        assert!(err.message.contains("stopped"), "{}", err.message);
    }

    #[tokio::test]
    async fn item_snapshot_carries_the_writer_cursor_across_compaction_and_reconnect() {
        use crate::store::tests::{text_delta, turn_started};
        let dir = TempDir::new("actor-snapshot-compaction");
        let thread = ThreadId::new();
        let writer = handle(&dir, thread);
        let kinds = vec![EventKind::Heartbeat];
        let empty = writer.read_item_snapshot(kinds.clone()).await.unwrap();
        assert!(empty.items.is_empty());
        assert!(empty.replay.events.is_empty());
        assert_eq!(empty.replay.watermark, 0);

        let turn = ark_common::TurnId::new();
        let item = ark_common::ItemId::new();
        writer.append(turn_started(thread, turn, 0)).await.unwrap();
        writer
            .append(text_delta(thread, turn, item, 0, "folded"))
            .await
            .unwrap();
        writer.append(event_at(thread, 0)).await.unwrap();
        writer.append(event_at(thread, 0)).await.unwrap();
        assert_eq!(writer.compact(2).await.unwrap(), Some(2));

        let seed = writer.read_item_snapshot(kinds).await.unwrap();
        assert_eq!(seed.items[0].text.as_deref(), Some("folded"));
        assert_eq!(seed.replay.watermark, 4);
        assert_eq!(event_seqs(&seed.replay.events), vec![3, 4]);
        let retained = writer.replay_with_watermark(0).await.unwrap();
        assert_eq!(retained.watermark, seed.replay.watermark);
        assert_eq!(event_seqs(&retained.events), vec![3, 4]);
        writer.append(event_at(thread, 0)).await.unwrap();
        let page = writer
            .replay_with_watermark(seed.replay.watermark)
            .await
            .unwrap();
        assert_eq!(event_seqs(&page.events), vec![5]);
        assert_eq!(page.watermark, 5);
        writer.append(event_at(thread, 0)).await.unwrap();
        let reconnected = writer.snapshot_and_subscribe(page.watermark).await.unwrap();
        assert_eq!(event_seqs(&reconnected.backlog), vec![6]);
        assert_eq!(reconnected.watermark, 6);
    }

    #[tokio::test]
    async fn replay_reads_through_the_actor() {
        let dir = TempDir::new("actor-replay");
        let thread = ThreadId::new();
        let writer = handle(&dir, thread);
        for _ in 0..3 {
            writer.append(event_at(thread, 1)).await.unwrap();
        }
        assert_eq!(writer.replay(2).await.unwrap().len(), 1);
        assert_eq!(writer.events().await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn read_items_and_replay_reject_an_externally_damaged_open_log() {
        let dir = TempDir::new("actor-corrupt-log");
        let thread = ThreadId::new();
        let writer = handle(&dir, thread);
        writer.append(event_at(thread, 1)).await.unwrap();
        let path = ThreadPaths::new(dir.path().join("thread")).events_jsonl();
        crate::store::append_text(&path, "garbage\n", false).unwrap();

        assert_eq!(
            writer.read_items().await.unwrap_err().code,
            ark_common::ArkErrorCode::StoreFailure
        );
        assert!(writer.replay(0).await.is_err());
        assert!(writer
            .read_item_snapshot(vec![EventKind::Heartbeat])
            .await
            .is_err());
        assert!(writer.replay_with_watermark(0).await.is_err());
        assert!(writer.snapshot_and_subscribe(0).await.is_err());
    }

    #[tokio::test]
    async fn reads_finish_failed_rewind_and_emit_one_reset() {
        let dir = TempDir::new("actor-rewind-read-recovery");
        let thread = ThreadId::new();
        let writer = handle(&dir, thread);
        for _ in 0..4 {
            writer.append(event_at(thread, 0)).await.unwrap();
        }
        let mut existing = writer.snapshot_and_subscribe(4).await.unwrap();
        let paths = ThreadPaths::new(dir.path().join("thread"));
        crate::store::rewind_tx::fail_once(
            &paths,
            crate::store::rewind_tx::TestStage::DerivedRebuild,
        );

        assert!(writer.rewind(3, None).await.is_err());
        let seed = writer
            .read_item_snapshot(vec![EventKind::ThreadRewound])
            .await
            .unwrap();
        assert!(seed.items.is_empty());
        assert_eq!(seed.replay.watermark, 5);
        assert_eq!(event_seqs(&seed.replay.events), vec![5]);
        let replay = writer.replay_with_watermark(2).await.unwrap();
        assert_eq!(replay.watermark, seed.replay.watermark);
        assert_eq!(event_seqs(&replay.events), vec![5]);
        let snapshot = writer.snapshot_and_subscribe(0).await.unwrap();
        assert_eq!(snapshot.watermark, 5);
        assert_eq!(event_seqs(&snapshot.backlog), vec![1, 2, 5]);
        assert_eq!(writer.watermark().await.unwrap(), 5);
        assert_eq!(event_seqs(&writer.replay(0).await.unwrap()), vec![1, 2, 5]);
        assert_eq!(event_seqs(&writer.events().await.unwrap()), vec![1, 2, 5]);
        assert!(writer.rewind_record(Some(3), None).await.unwrap().is_some());
        assert!(writer.child_completion_events().await.unwrap().is_empty());
        assert!(writer.interaction_events().await.unwrap().is_empty());
        assert!(writer.attachment_events().await.unwrap().is_empty());
        assert!(matches!(
            existing.live.try_recv(),
            Ok(RuntimeEvent::ThreadRewound { seq: 5, .. })
        ));
        assert!(existing.live.try_recv().is_err(), "reset must be sent once");
        assert!(!paths.rewind_pending_json().exists());
    }

    fn event_seqs(events: &[RuntimeEvent]) -> Vec<u64> {
        events.iter().map(RuntimeEvent::seq).collect()
    }
}
