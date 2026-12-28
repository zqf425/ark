//! Live turn bookkeeping: slot lifecycle, cancellation and steering handoff.
//!
//! Split out of `state.rs` so each file owns one concept (the registry seam vs
//! the application state the composition root fills in).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

use ark_agent::{CancelToken, NoticeEntry, NoticeQueue, SteerQueue};
use ark_common::{ThreadId, TurnId};
use ark_contract::TurnSummary;
use chrono::Utc;

use super::{SteerError, TurnEnd, TurnRegistration};
/// How many terminal turns stay readable after they end.
///
/// Two callers legitimately read a finished turn: `GET
/// /v1/threads/{id}/turns/{turn_id}`, and a `/steer` sent before the client has
/// received the terminal event. Dropping the slot the instant it closes would
/// turn those answers from "completed"/"already finished" into "unknown". The
/// window therefore stays small: it is the only brake on growth, so a long-lived
/// process keeps at most `active + TERMINAL_TURNS_RETAINED` slots and answers the
/// documented not-found error for anything older.
pub(super) const TERMINAL_TURNS_RETAINED: usize = 8;

/// Live turn bookkeeping (state + the cancel handle used by `/interrupt`).
pub struct TurnRegistry {
    pub(crate) receipts: crate::service::turns::TurnReceipts,
    inner: Mutex<TurnRegistryState>,
    latest_by_thread: Mutex<HashMap<ThreadId, TurnId>>,
    idle: tokio::sync::Notify,
}

/// Slots plus the finish order used to reclaim them.
///
/// Both live behind one lock so eviction can never race the close that queued
/// the id: the map and the retention window stay consistent after every write.
struct TurnRegistryState {
    slots: HashMap<TurnId, TurnSlot>,
    /// Terminal turn ids in finish order; the front is evicted first.
    finished: VecDeque<TurnId>,
    /// Threads whose manual checkpoint snapshot is in progress. Turn
    /// registration checks this under the same lock as active-slot lookup.
    compactions: std::collections::HashSet<ThreadId>,
    /// Threads whose rewind rewrite is in progress. Same exclusion as compaction:
    /// registration stays blocked while the disk transaction runs outside the gate.
    rewinds: std::collections::HashSet<ThreadId>,
    shutting_down: bool,
}

impl TurnRegistryState {
    fn registration_busy(&self, thread_id: ThreadId) -> bool {
        self.compactions.contains(&thread_id)
            || self.rewinds.contains(&thread_id)
            || self
                .slots
                .values()
                .any(|slot| slot.summary.thread_id == thread_id && slot.summary.ended_at.is_none())
    }

    fn new() -> Self {
        Self {
            slots: HashMap::new(),
            finished: VecDeque::new(),
            compactions: std::collections::HashSet::new(),
            rewinds: std::collections::HashSet::new(),
            shutting_down: false,
        }
    }
}

struct TurnSlot {
    /// Reservations block competing starts, deletion and workspace changes
    /// before there is a supervisor responsible for accepting input.
    dispatched: bool,
    summary: TurnSummary,
    cancel: CancelToken,
    steering: Arc<SteerQueue>,
    notice: Arc<NoticeQueue>,
    /// False while preparing and once the reactor stops staging. The slot stays registered
    /// until hooks finish, but steer/notice injection must stop accepting work.
    accepting_input: Arc<std::sync::atomic::AtomicBool>,
}

pub struct CompactionReservation {
    registry: Arc<TurnRegistry>,
    thread_id: ThreadId,
}

impl Drop for CompactionReservation {
    fn drop(&mut self) {
        self.registry.lock().compactions.remove(&self.thread_id);
    }
}

pub struct RewindReservation {
    registry: Arc<TurnRegistry>,
    thread_id: ThreadId,
}

impl Drop for RewindReservation {
    fn drop(&mut self) {
        self.registry.lock().rewinds.remove(&self.thread_id);
    }
}

impl Default for TurnRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl TurnRegistry {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(TurnRegistryState::new()),
            receipts: Default::default(),
            latest_by_thread: Mutex::new(HashMap::new()),
            idle: tokio::sync::Notify::new(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, TurnRegistryState> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Drop the oldest terminal slots once the retention window is exceeded.
    fn evict_finished(state: &mut TurnRegistryState) {
        while state.finished.len() > TERMINAL_TURNS_RETAINED {
            let Some(expired) = state.finished.pop_front() else {
                break;
            };
            state.slots.remove(&expired);
        }
    }

    /// Register a turn as running and hand back the handles its worker needs.
    ///
    /// Returns `None` when the thread already has an in-flight turn. The existing
    /// runtime rejects with `conflictPolicy: 'reject'` and answers 409, so the
    /// renderer keeps the message queued and retries once the running turn
    /// settles; accepting a second turn here would interleave two model loops
    /// over one event log.
    pub fn try_register(
        &self,
        thread_id: ThreadId,
        turn_id: TurnId,
        cancel: CancelToken,
    ) -> Option<TurnRegistration> {
        self.register(thread_id, turn_id, cancel, true)
    }

    /// Reserve a ThreadId and TurnId with a CancelToken. Returns an exclusive
    /// TurnRegistration that remains invisible until its worker takes over.
    pub(crate) fn try_reserve(
        &self,
        thread_id: ThreadId,
        turn_id: TurnId,
        cancel: CancelToken,
    ) -> Option<TurnRegistration> {
        self.register(thread_id, turn_id, cancel, false)
    }

    fn register(
        &self,
        thread_id: ThreadId,
        turn_id: TurnId,
        cancel: CancelToken,
        dispatched: bool,
    ) -> Option<TurnRegistration> {
        let mut guard = self.lock();
        if guard.shutting_down {
            return None;
        }
        if guard.registration_busy(thread_id) {
            return None;
        }
        let summary = TurnSummary {
            turn_id,
            thread_id,
            state: "running".to_string(),
            started_at: Utc::now(),
            ended_at: None,
            error: None,
        };
        let steering = Arc::new(SteerQueue::new());
        let notice = Arc::new(NoticeQueue::new());
        let accepting_input = Arc::new(std::sync::atomic::AtomicBool::new(dispatched));
        guard.slots.insert(
            turn_id,
            TurnSlot {
                dispatched,
                summary: summary.clone(),
                cancel,
                steering: Arc::clone(&steering),
                notice: Arc::clone(&notice),
                accepting_input: Arc::clone(&accepting_input),
            },
        );
        self.latest_by_thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(thread_id, turn_id);
        Some(TurnRegistration {
            summary,
            steering,
            notice,
            input_open: accepting_input,
        })
    }

    /// Commit the worker handoff for a reserved ThreadId and TurnId.
    /// Returns false if cancellation, shutdown or a different slot won.
    pub(crate) fn activate(&self, thread_id: ThreadId, turn_id: TurnId) -> bool {
        let mut guard = self.lock();
        if guard.shutting_down {
            return false;
        }
        let Some(slot) = guard.slots.get_mut(&turn_id) else {
            return false;
        };
        if slot.summary.thread_id != thread_id
            || slot.dispatched
            || slot.summary.ended_at.is_some()
            || slot.cancel.is_cancelled()
        {
            return false;
        }
        slot.dispatched = true;
        slot.accepting_input
            .store(true, std::sync::atomic::Ordering::SeqCst);
        true
    }

    /// Return the active TurnSummary for ThreadId only after dispatch.
    /// Lifecycle exclusion continues to use active_for, including reservations.
    pub(crate) fn dispatched_for(&self, thread_id: ThreadId) -> Option<TurnSummary> {
        self.lock()
            .slots
            .values()
            .find(|slot| {
                slot.dispatched
                    && slot.summary.thread_id == thread_id
                    && slot.summary.ended_at.is_none()
            })
            .map(|slot| slot.summary.clone())
    }

    /// Close the registration gate under the same lock as slot insertion.
    ///
    /// A registration that wins this lock is visible to the subsequent cancel
    /// sweep; one that loses is rejected instead of escaping the drain.
    pub fn shutdown(&self) {
        self.lock().shutting_down = true;
    }

    /// Whether a ThreadId is currently reserved for a turn or manual compaction.
    /// Returns true while registration must wait.
    pub(crate) fn registration_busy(&self, thread_id: ThreadId) -> bool {
        self.lock().registration_busy(thread_id)
    }

    /// The in-flight turn of a thread, if any.
    pub fn active_for(&self, thread_id: ThreadId) -> Option<TurnSummary> {
        self.lock()
            .slots
            .values()
            .find(|slot| slot.summary.thread_id == thread_id && slot.summary.ended_at.is_none())
            .map(|slot| slot.summary.clone())
    }

    /// Reserve one thread for a manual checkpoint snapshot. The caller holds
    /// `workspace_gate` only while acquiring this lease; disk I/O happens after
    /// releasing that gate, while turn registration remains excluded.
    pub fn reserve_compaction(
        self: &Arc<Self>,
        thread_id: ThreadId,
    ) -> Option<CompactionReservation> {
        let mut guard = self.lock();
        if guard.registration_busy(thread_id) {
            return None;
        }
        guard.compactions.insert(thread_id);
        Some(CompactionReservation {
            registry: Arc::clone(self),
            thread_id,
        })
    }

    /// Reserve one thread for a rewind rewrite. Same lease pattern as
    /// [`Self::reserve_compaction`]: the gate is held only while taking the
    /// reservation, then disk I/O runs without blocking other threads' turns.
    pub fn reserve_rewind(self: &Arc<Self>, thread_id: ThreadId) -> Option<RewindReservation> {
        let mut guard = self.lock();
        if guard.registration_busy(thread_id) {
            return None;
        }
        guard.rewinds.insert(thread_id);
        Some(RewindReservation {
            registry: Arc::clone(self),
            thread_id,
        })
    }

    /// Every thread that currently has an in-flight turn.
    ///
    /// One lock read for the whole list response, so the busy marker costs one
    /// allocation per call instead of one registry probe per row.
    pub fn active_thread_ids(&self) -> std::collections::HashSet<ThreadId> {
        self.lock()
            .slots
            .values()
            .filter(|slot| slot.summary.ended_at.is_none())
            .map(|slot| slot.summary.thread_id)
            .collect()
    }

    /// The summary of a known turn, terminal or running.
    ///
    /// A terminal record only lives for the [`TERMINAL_TURNS_RETAINED`] window,
    /// so `None` reads as "not running and no longer retained", which is the same
    /// not-found the route already documents for an unknown turn.
    pub fn get(&self, turn_id: TurnId) -> Option<TurnSummary> {
        self.lock()
            .slots
            .get(&turn_id)
            .filter(|slot| slot.dispatched)
            .map(|slot| slot.summary.clone())
    }

    /// The newest process-local lifecycle epoch registered for this thread.
    pub fn latest_for(&self, thread_id: ThreadId) -> Option<TurnId> {
        self.latest_by_thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&thread_id)
            .copied()
    }

    /// Reclaim the lifecycle epoch marker of a durably deleted thread.
    ///
    /// `latest_by_thread` only ever grows on registration; without this call a
    /// long-lived process keeps one `(ThreadId, TurnId)` entry per thread it
    /// ever created. Only the delete route calls it, after the durable delete
    /// succeeded: clearing earlier would break the `is_latest_for` ABA guard.
    /// Slots are a separate lifecycle and stay untouched.
    pub fn forget_thread(&self, thread_id: ThreadId) {
        self.receipts.forget(thread_id);
        self.latest_by_thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&thread_id);
    }

    /// Give back a slot whose turn never started.
    ///
    /// Registration happens before the caller can prove the thread still
    /// exists, so a refused start has to leave the registry exactly as it found
    /// it: the slot disappears (it never produced a durable event) and the
    /// epoch marker is cleared only while it still names this turn, so a newer
    /// registration that already replaced it keeps its own ABA guard.
    pub fn release(&self, thread_id: ThreadId, turn_id: TurnId) {
        {
            let mut guard = self.lock();
            let owned_and_live = guard.slots.get(&turn_id).is_some_and(|slot| {
                slot.summary.thread_id == thread_id && slot.summary.ended_at.is_none()
            });
            if !owned_and_live {
                return;
            }
            guard.slots.remove(&turn_id);
        }
        let mut latest = self
            .latest_by_thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if latest.get(&thread_id) == Some(&turn_id) {
            latest.remove(&thread_id);
        }
        drop(latest);
        self.idle.notify_waiters();
    }

    /// True when `turn_id` is the newest turn registered for this thread.
    /// Lifecycle handlers hold `workspace_gate`, so registration cannot advance
    /// this marker between their check and continuation suppression.
    pub fn is_latest_for(&self, thread_id: ThreadId, turn_id: TurnId) -> bool {
        self.latest_for(thread_id) == Some(turn_id)
    }

    /// The queue the reactor must drain for this still-running turn.
    pub fn steering_for(&self, turn_id: TurnId) -> Option<Arc<SteerQueue>> {
        self.lock()
            .slots
            .get(&turn_id)
            .filter(|slot| slot.dispatched && slot.summary.ended_at.is_none())
            .map(|slot| Arc::clone(&slot.steering))
    }

    /// Queue a correction for the exact active turn and report saturation
    /// instead of dropping it silently. Attachment ids ride the same entry;
    /// the route authorizes them against the thread before calling this.
    pub fn enqueue_steering(
        &self,
        thread_id: ThreadId,
        turn_id: TurnId,
        text: &str,
        attachment_ids: Vec<ark_common::AttachmentId>,
    ) -> std::result::Result<TurnSummary, SteerError> {
        let guard = self.lock();
        let slot = guard.slots.get(&turn_id).ok_or(SteerError::NotFound)?;
        if !slot.dispatched || slot.summary.thread_id != thread_id {
            return Err(SteerError::NotFound);
        }
        if slot.summary.ended_at.is_some()
            || !slot
                .accepting_input
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(SteerError::Finished);
        }
        if !slot.steering.push_with_attachments(text, attachment_ids) {
            return Err(SteerError::QueueFull);
        }
        Ok(slot.summary.clone())
    }

    /// Notification ids the active turn already owns, if a turn is running.
    pub fn active_notice_ids(&self, thread_id: ThreadId) -> std::collections::HashSet<String> {
        let guard = self.lock();
        guard
            .slots
            .values()
            .find(|slot| slot.summary.thread_id == thread_id && slot.summary.ended_at.is_none())
            .map(|slot| slot.notice.seen_ids())
            .unwrap_or_default()
    }

    /// Inject a child-completion notice into the active turn of `thread_id`.
    ///
    /// Returns `true` when the running turn accepted it. `false` means there is
    /// no active turn, the queue is full, or every id was already delivered to
    /// that turn -- the caller then falls back to the turn-boundary inbox.
    pub fn enqueue_child_notice(&self, thread_id: ThreadId, notice: NoticeEntry) -> bool {
        let guard = self.lock();
        let Some(slot) = guard.slots.values().find(|slot| {
            slot.summary.thread_id == thread_id
                && slot.summary.ended_at.is_none()
                && slot
                    .accepting_input
                    .load(std::sync::atomic::Ordering::SeqCst)
        }) else {
            return false;
        };
        slot.notice.push(notice)
    }

    /// Stop steer and notice injection after the reactor has stopped staging.
    ///
    /// The slot remains registered until [`Self::finish`] so hooks still observe
    /// an in-flight turn, but a 202 here would queue work nobody will consume.
    pub fn stop_accepting_input(&self, turn_id: TurnId) {
        if let Some(slot) = self.lock().slots.get(&turn_id) {
            slot.accepting_input
                .store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Trip the turn's cancel token, if the turn is still known.
    pub fn cancel(&self, turn_id: TurnId) -> Option<TurnSummary> {
        let mut guard = self.lock();
        let slot = guard.slots.get_mut(&turn_id)?;
        slot.cancel.cancel();
        slot.summary.state = "aborting".to_string();
        Some(slot.summary.clone())
    }

    /// Atomically cancel an active turn owned by `thread_id`.
    ///
    /// Ownership and liveness are checked under the same lock as the state
    /// mutation, so a turn that finishes concurrently cannot be moved back from
    /// a terminal state to `aborting`.
    pub fn cancel_active(&self, thread_id: ThreadId, turn_id: TurnId) -> Option<TurnSummary> {
        let mut guard = self.lock();
        let slot = guard.slots.get_mut(&turn_id)?;
        if slot.summary.thread_id != thread_id || slot.summary.ended_at.is_some() {
            return None;
        }
        slot.cancel.cancel();
        slot.summary.state = "aborting".to_string();
        Some(slot.summary.clone())
    }

    /// Record the terminal state reported by the runner and schedule reclaim.
    ///
    /// The slot is not dropped in place: a client may still be reading this turn
    /// over HTTP when the terminal event lands. It is queued for eviction
    /// instead, so finished turns stay answerable for a bounded window and then
    /// leave the map. Without this the registry kept one slot per turn the
    /// process ever ran, each holding a `SteerQueue` and a cancel token.
    pub fn finish(&self, turn_id: TurnId, end: &TurnEnd) {
        let mut guard = self.lock();
        let Some(slot) = guard.slots.get_mut(&turn_id) else {
            return;
        };
        let (state, error) = match end {
            TurnEnd::Completed | TurnEnd::CompletedWithPendingCompletions => ("completed", None),
            TurnEnd::Failed {
                message,
                model_request_failed: _,
            } => ("failed", Some(message.clone())),
            TurnEnd::Aborted(reason) => ("aborted", Some(reason.clone())),
        };
        slot.summary.state = state.to_string();
        slot.summary.error = error;
        // The reactor and the supervisor can both settle one turn. A second
        // close must not queue the id twice, or the duplicate would evict a
        // still-relevant record one turn too early.
        let first_close = slot.summary.ended_at.is_none();
        slot.summary.ended_at = Some(Utc::now());
        if first_close {
            guard.finished.push_back(turn_id);
            Self::evict_finished(&mut guard);
        }
        drop(guard);
        self.idle.notify_waiters();
    }

    /// Wake continuation waiters when a turn slot closes.
    pub fn idle_notify(&self) -> &tokio::sync::Notify {
        &self.idle
    }

    /// Cancel every in-flight turn with the ordinary interrupt reason.
    pub fn cancel_all(&self) {
        self.cancel_all_with_reason(ark_common::CancelReason::UserInterrupt.as_durable_str());
    }

    /// Cancel every in-flight turn with one durable process-owned reason.
    pub fn cancel_all_with_reason(&self, reason: &str) {
        for slot in self.lock().slots.values_mut() {
            slot.cancel.cancel_with_reason(reason);
            if slot.summary.ended_at.is_none() {
                slot.summary.state = "aborting".to_string();
            }
        }
    }

    pub fn active(&self) -> usize {
        self.lock()
            .slots
            .values()
            .filter(|slot| slot.summary.ended_at.is_none())
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_agent::CancelToken;
    use ark_common::TurnId;

    #[test]
    fn finished_turns_are_reclaimed_after_the_retention_window() {
        let registry = TurnRegistry::new();
        let thread = ThreadId::new();
        let turns: Vec<TurnId> = (0..TERMINAL_TURNS_RETAINED + 3)
            .map(|_| {
                let turn = TurnId::new();
                registry
                    .try_register(thread, turn, CancelToken::new())
                    .expect("the previous turn already ended");
                registry.finish(turn, &TurnEnd::Completed);
                turn
            })
            .collect();

        // The registry tracks live work, not the transcript: only the newest
        // terminal turns stay addressable, so a long-running process cannot keep
        // one slot (queue plus cancel token) per turn it ever ran.
        assert_eq!(registry.lock().slots.len(), TERMINAL_TURNS_RETAINED);
        let evicted = turns.len() - TERMINAL_TURNS_RETAINED;
        for turn in turns.iter().take(evicted) {
            assert!(
                registry.get(*turn).is_none(),
                "a turn older than the window must not linger"
            );
        }
        for turn in turns.iter().skip(evicted) {
            assert!(
                registry.get(*turn).is_some(),
                "the window keeps recent terminal turns readable"
            );
        }
    }

    #[test]
    fn forget_thread_reclaims_only_the_deleted_threads_epoch_marker() {
        let registry = TurnRegistry::new();
        let doomed = ThreadId::new();
        let kept_a = ThreadId::new();
        let kept_b = ThreadId::new();
        let doomed_turn = TurnId::new();
        let kept_a_turn = TurnId::new();
        let kept_b_turn = TurnId::new();
        for (thread, turn) in [
            (doomed, doomed_turn),
            (kept_a, kept_a_turn),
            (kept_b, kept_b_turn),
        ] {
            registry
                .try_register(thread, turn, CancelToken::new())
                .expect("each thread is idle");
        }

        registry.forget_thread(doomed);

        assert_eq!(
            registry.latest_for(doomed),
            None,
            "the deleted thread's epoch marker must be reclaimed"
        );
        assert_eq!(registry.latest_for(kept_a), Some(kept_a_turn));
        assert_eq!(registry.latest_for(kept_b), Some(kept_b_turn));
        // Epoch bookkeeping is separate from slot retention.
        assert!(registry.get(doomed_turn).is_some());
    }
}
