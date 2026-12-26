//! Debounced parent continuations for background child completions.
//!
//! Durable `child_completed` events remain the source of truth. This supervisor
//! only coalesces process-local wakeups and starts the existing parent turn path.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use ark_agent::{CancelToken, CompletionInbox};
use ark_common::{ThreadId, TurnId};
use ark_contract::RuntimeEvent;

use crate::state::{AppState, TurnJob, TurnSource};

/// Window in which completions for one parent are folded into one turn.
pub const AUTO_CONTINUE_DEBOUNCE: Duration = Duration::from_millis(250);

/// Process-local per-thread debounce and suppression state.
pub struct ContinuationRegistry {
    inner: Mutex<ContinuationState>,
    next_generation: AtomicU64,
}

#[derive(Default)]
struct ContinuationState {
    pending: HashMap<ThreadId, (u64, CancelToken)>,
    suppressed: HashSet<ThreadId>,
}

impl Default for ContinuationRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ContinuationRegistry {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(ContinuationState::default()),
            next_generation: AtomicU64::new(1),
        }
    }

    /// Reserve the thread once. Further child completions join this debounce.
    pub fn try_schedule(&self, thread: ThreadId) -> Option<(u64, CancelToken)> {
        let mut state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if state.suppressed.contains(&thread) || state.pending.contains_key(&thread) {
            return None;
        }
        let generation = self.next_generation.fetch_add(1, Ordering::Relaxed);
        let cancel = CancelToken::new();
        state.pending.insert(thread, (generation, cancel.clone()));
        Some((generation, cancel))
    }

    pub fn is_current(&self, thread: ThreadId, generation: u64) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pending
            .get(&thread)
            .is_some_and(|(current, _)| *current == generation)
    }

    pub fn finish(&self, thread: ThreadId, generation: u64) {
        let mut state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if state
            .pending
            .get(&thread)
            .is_some_and(|(current, _)| *current == generation)
        {
            state.pending.remove(&thread);
        }
    }

    /// Cancel and forget a pending debounce. Safe to call repeatedly.
    pub fn cancel(&self, thread: ThreadId) -> bool {
        let removed = self
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pending
            .remove(&thread);
        if let Some((_, token)) = removed {
            token.cancel();
            true
        } else {
            false
        }
    }

    /// Cancel pending work and reject later wakeups until explicit user input.
    /// Returns whether the thread was already suppressed, allowing a failed
    /// lifecycle mutation to restore the exact prior state.
    pub fn suppress(&self, thread: ThreadId) -> bool {
        let (was_suppressed, removed) = {
            let mut state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let was_suppressed = !state.suppressed.insert(thread);
            (was_suppressed, state.pending.remove(&thread))
        };
        if let Some((_, token)) = removed {
            token.cancel();
        }
        was_suppressed
    }

    /// Return whether automatic work for this ThreadId is suspended.
    pub(crate) fn is_suppressed(&self, thread: ThreadId) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .suppressed
            .contains(&thread)
    }

    /// Explicit user input begins a new lifecycle epoch for this thread.
    pub fn allow(&self, thread: ThreadId) {
        let removed = {
            let mut state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            state.suppressed.remove(&thread);
            state.pending.remove(&thread)
        };
        if let Some((_, token)) = removed {
            token.cancel();
        }
    }

    pub fn cancel_all(&self) {
        self.cancel_all_with_reason(ark_common::CancelReason::UserInterrupt.as_durable_str());
    }

    /// Cancel every pending debounce with a process-owned durable reason.
    pub fn cancel_all_with_reason(&self, reason: &str) {
        let pending = std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pending,
        );
        for (_, token) in pending.into_values() {
            token.cancel_with_reason(reason);
        }
    }

    #[cfg(test)]
    fn contains(&self, thread: ThreadId) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pending
            .contains_key(&thread)
    }
}

/// Deliver a newly durable child completion into the currently running turn.
///
/// Returns `true` only when the running turn accepted the notice. A notice
/// accepted here will be acknowledged when that turn completes normally, so
/// the turn-boundary supervisor must not schedule a second delivery for it.
/// Returns `false` when there is no active turn, the turn's notice queue is
/// full, or the completion was already delivered to that turn; in all those
/// cases the durable inbox keeps the notification for a later delivery.
pub async fn deliver_child_notice_now(state: AppState, thread_id: ThreadId) -> bool {
    if !policy_allows_auto_continue(&state) {
        return false;
    }
    let events = match state.store.replay_auto_delivery_events(thread_id).await {
        Ok(events) => events,
        Err(error) => {
            tracing::warn!(thread = %thread_id, %error, "could not read child completion for mid-turn injection");
            return false;
        }
    };
    let seen = state.turns.active_notice_ids(thread_id);
    if seen.len() >= 8 {
        return false;
    }
    let Some(notice) = ark_agent::midturn_notice_skipping(&events, &seen) else {
        return false;
    };
    // The policy can change while replay yields to the store.
    if !policy_allows_auto_continue(&state) || !state.turns.enqueue_child_notice(thread_id, notice)
    {
        return false;
    }
    // The running turn now owns this notification: cancel any pending
    // continuation so a duplicate wakeup cannot start an extra turn.
    state.continuations.cancel(thread_id);
    true
}

/// Schedule one debounced continuation wakeup when the live policy permits it.
pub async fn schedule_auto_continuation(state: AppState, thread_id: ThreadId) {
    schedule_with_delay(state, thread_id, AUTO_CONTINUE_DEBOUNCE).await;
}

/// Apply the live auto-continue switch to process-local scheduling state.
///
/// Disabling cancels every pending debounce immediately. Enabling scans durable
/// inboxes so notifications that arrived while the switch was off are not lost.
pub async fn sync_auto_continue_policy(state: AppState) {
    sync_auto_continue_policy_inner(state, |_| {}).await;
}

async fn sync_auto_continue_policy_inner(state: AppState, before_suppress: impl Fn(ThreadId)) {
    if let Some(block) = auto_continue_block(&state) {
        state.continuations.cancel_all();
        report_blocked_completions(&state, block, None).await;
        return;
    }
    let threads = match state.store.list_threads().await {
        Ok(threads) => threads,
        Err(error) => {
            tracing::warn!(%error, "could not scan threads for automatic continuations");
            return;
        }
    };
    for thread in threads {
        let thread_id = thread.thread_id;
        let observed_epoch = state.turns.latest_for(thread_id);
        // A running parent owns this lifecycle epoch. Its completion hook will
        // inspect the durable inbox, so an older persisted abort must not
        // suppress work that arrived during the newer active turn.
        if state.turns.active_for(thread_id).is_some() {
            continue;
        }
        match pending_completion_state(&state, thread_id).await {
            PendingCompletionState::Empty => continue,
            PendingCompletionState::Retry => {
                // Reserve a retrying slot so a transient read failure cannot lose
                // the startup/lag-recovery wakeup.
                schedule_auto_continuation(state.clone(), thread_id).await;
            }
            PendingCompletionState::Pending(_) => {
                if interrupted_user_lifecycle(&state, thread_id).await
                    || auto_continue_paused_by_model_failures(&state, thread_id).await
                {
                    before_suppress(thread_id);
                    suppress_if_epoch_is_idle(&state, thread_id, observed_epoch).await;
                } else {
                    schedule_auto_continuation(state.clone(), thread_id).await;
                }
            }
        }
    }
}

/// Apply a durable interrupt only if no explicit user lifecycle superseded the
/// scan. User registration and this commit point share `workspace_gate`.
async fn suppress_if_epoch_is_idle(
    state: &AppState,
    thread_id: ThreadId,
    observed_epoch: Option<TurnId>,
) {
    let _workspace_guard = state.workspace_gate.lock().await;
    if state.turns.active_for(thread_id).is_none()
        && state.turns.latest_for(thread_id) == observed_epoch
    {
        state.continuations.suppress(thread_id);
    }
}

/// Restore an interrupt across process restarts from durable turn state.
///
/// The newest terminal parent event defines the lifecycle epoch. A real abort
/// suppresses automatic work until a newer explicit user turn completes. The
/// startup repair reason is excluded because a process crash is not user intent.
async fn interrupted_user_lifecycle(state: &AppState, thread_id: ThreadId) -> bool {
    let events = match state.store.replay_interaction_events(thread_id).await {
        Ok(events) => events,
        Err(error) => {
            // Suppression is a safety property. If the durable lifecycle cannot
            // be read, do not risk starting an unattended model turn; a later
            // policy sync or completion wakeup can retry after storage recovers.
            tracing::warn!(thread = %thread_id, %error, "could not inspect continuation suppression; failing closed");
            return true;
        }
    };
    events.iter().rev().find_map(|event| match event {
        RuntimeEvent::TurnAborted { reason, .. } => Some(
            // A process-owned abort (restart, shutdown) is not a user signal;
            // anything else — including unknown historical strings — is.
            !matches!(
                ark_common::CancelReason::from_durable(reason),
                Some(ark_common::CancelReason::RuntimeRestart)
                    | Some(ark_common::CancelReason::Shutdown)
            ),
        ),
        RuntimeEvent::TurnCompleted { .. } | RuntimeEvent::TurnFailed { .. } => Some(false),
        _ => None,
    }) == Some(true)
}

/// Why the live policy refuses automatic continuations.
///
/// Kept as a value instead of a bare `bool` so a blocked wakeup can say *which*
/// switch did it. A completion that stays in the inbox because of configuration
/// is the documented behaviour, but silence made it indistinguishable from a
/// supervisor bug: the durable event just sat unacknowledged with no trace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AutoContinueBlock {
    /// A one-shot host (`arkd run`) refuses system-origin follow-up turns.
    NoFollowUpTurns,
    /// Sub-agents are switched off entirely.
    SubagentsOff,
    /// The user switched automatic continuation off.
    SwitchOff,
}

impl AutoContinueBlock {
    fn as_str(self) -> &'static str {
        match self {
            AutoContinueBlock::NoFollowUpTurns => "automatic_followups_disabled",
            AutoContinueBlock::SubagentsOff => "subagents_disabled",
            AutoContinueBlock::SwitchOff => "auto_continue_disabled",
        }
    }
}

/// The first switch that blocks automatic continuation, or `None` when allowed.
fn auto_continue_block(state: &AppState) -> Option<AutoContinueBlock> {
    let settings = state.config.snapshot().subagents;
    if !state.automatic_followups_enabled() {
        return Some(AutoContinueBlock::NoFollowUpTurns);
    }
    if !settings.enabled {
        return Some(AutoContinueBlock::SubagentsOff);
    }
    if !settings.auto_continue {
        return Some(AutoContinueBlock::SwitchOff);
    }
    None
}

/// Return true if the AppState permits automatic child follow-ups.
pub(crate) fn policy_allows_auto_continue(state: &AppState) -> bool {
    auto_continue_block(state).is_none()
}

/// Make a policy-blocked wakeup observable.
///
/// Informational, not an error: holding completions until explicit input is
/// exactly what a disabled switch promises. The line names the blocking switch
/// and how many notifications are waiting, so "the user turned this off" and
/// "the supervisor lost the event" stop looking identical in the log.
///
/// It is emitted only when a `child_completed` record actually exists on the
/// thread: the wakeup path also fires on every explicit turn end while the
/// switch is off, and one line per turn would be noise.
///
/// * `thread`: the triggering thread, or `None` to scan every thread (startup
///   and config-apply policy syncs).
async fn report_blocked_completions(
    state: &AppState,
    block: AutoContinueBlock,
    thread: Option<ThreadId>,
) -> BlockedCompletions {
    let scoped = thread.is_some();
    let threads = match thread {
        Some(thread_id) => vec![thread_id],
        None => match state.store.list_threads().await {
            Ok(threads) => threads.into_iter().map(|meta| meta.thread_id).collect(),
            Err(error) => {
                tracing::warn!(
                    %error,
                    reason = block.as_str(),
                    "could not scan threads holding blocked child completions"
                );
                return BlockedCompletions::default();
            }
        },
    };
    let mut threads_waiting = 0usize;
    let mut notifications_waiting = 0usize;
    for thread_id in threads {
        // Cheapest sufficient filter first: a thread whose completion log holds
        // no `child_completed` record can have nothing held back. Without it the
        // turn-end wakeup (which fires on every explicit turn while the switch
        // is off) would add a thread read plus an interaction read to threads
        // that never delegated.
        if !has_completion_record(state, thread_id).await {
            continue;
        }
        let Ok(meta) = state.store.get_thread(thread_id).await else {
            continue;
        };
        if meta.archived {
            continue;
        }
        let PendingCompletionState::Pending(pending) =
            pending_completion_state(state, thread_id).await
        else {
            continue;
        };
        threads_waiting += 1;
        notifications_waiting += pending;
        if scoped {
            tracing::info!(
                thread = %thread_id,
                reason = block.as_str(),
                pending,
                "child completion stays unacknowledged: automatic continuation is off"
            );
        }
    }
    if !scoped && threads_waiting > 0 {
        tracing::info!(
            reason = block.as_str(),
            threads = threads_waiting,
            notifications = notifications_waiting,
            "child completions stay unacknowledged: automatic continuation is off"
        );
    }
    BlockedCompletions {
        threads: threads_waiting,
        notifications: notifications_waiting,
    }
}

/// Whether the thread's completion log carries any `child_completed` record.
///
/// A narrow read on purpose: this guards an informational log line, so it must
/// not cost a full inbox projection.
///
/// Deliberately does not consume the test's one-shot read-failure marker: that
/// hook models a failing *inbox* read, and a failing probe here simply reports
/// nothing to hold back.
async fn has_completion_record(state: &AppState, thread_id: ThreadId) -> bool {
    state
        .store
        .replay_child_completion_events(thread_id)
        .await
        .is_ok_and(|events| {
            events
                .iter()
                .any(|event| matches!(event, RuntimeEvent::ChildCompleted { .. }))
        })
}

/// How many durable completions one blocked wakeup is holding back.
///
/// Returned so the reporting path is testable without installing a global
/// subscriber: the numbers are the facts, the log line is their rendering.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct BlockedCompletions {
    threads: usize,
    notifications: usize,
}

/// Circuit breaker: consecutive automatic continuations that failed on the
/// model request itself (gateway outages) pause this thread's automatic work.
/// Without it, a failing provider loops: the notification stays unacknowledged
/// because the parent turn failed, and every retry re-delivers it. A user turn
/// or any other terminal event resets the streak; nothing is scheduled while
/// the breaker holds, so no model calls are produced by the supervisor.
const MAX_CONSECUTIVE_AUTO_MODEL_FAILURES: usize = 2;

async fn auto_continue_paused_by_model_failures(state: &AppState, thread_id: ThreadId) -> bool {
    match state.store.replay_interaction_events(thread_id).await {
        Ok(events) => {
            let streak = ark_agent::consecutive_auto_model_request_failures(&events);
            if streak >= MAX_CONSECUTIVE_AUTO_MODEL_FAILURES {
                tracing::warn!(
                    thread = %thread_id,
                    streak,
                    "auto-continuation paused after consecutive model request failures; requires a user turn or a non-model terminal event to reset"
                );
                true
            } else {
                false
            }
        }
        Err(error) => {
            // Fail closed: an unreadable lifecycle log must not risk an
            // unattended model turn (same policy as interrupt suppression).
            tracing::warn!(thread = %thread_id, %error, "could not inspect model-failure streak; failing closed");
            true
        }
    }
}

async fn schedule_with_delay(state: AppState, thread_id: ThreadId, delay: Duration) {
    // A shutdown is process-owned and already final for this wakeup: there is no
    // later lifecycle to report on.
    if state.is_shutting_down() {
        return;
    }
    if let Some(block) = auto_continue_block(&state) {
        // The notification stays in the inbox by design. Report it here, at the
        // only point that knows both the thread and the blocking switch, so a
        // switched-off deployment cannot be mistaken for a broken supervisor.
        report_blocked_completions(&state, block, Some(thread_id)).await;
        return;
    }
    let Ok(thread) = state.store.get_thread(thread_id).await else {
        return;
    };
    if thread.archived {
        return;
    }
    let Some((generation, cancel)) = state.continuations.try_schedule(thread_id) else {
        return;
    };

    tokio::spawn(async move {
        tokio::select! {
            _ = tokio::time::sleep(delay) => {
                let mut retries = 0u32;
                loop {
                    wait_until_idle(&state, thread_id, generation, &cancel).await;
                    if !start_if_eligible(&state, thread_id, generation, cancel.clone()).await {
                        break;
                    }
                    retries = retries.saturating_add(1);
                    if retries > 8 {
                        tracing::warn!(
                            thread = %thread_id,
                            "automatic continuation inbox stayed unreadable; giving up this wakeup"
                        );
                        break;
                    }
                    // Keep this generation reserved while transient store errors
                    // recover; otherwise the one durable wakeup would be lost.
                    let backoff = AUTO_CONTINUE_DEBOUNCE.saturating_mul(1u32 << retries.min(4));
                    tokio::select! {
                        _ = tokio::time::sleep(backoff) => {}
                        _ = cancel.cancelled() => break,
                    }
                }
            }
            _ = cancel.cancelled() => {}
        }
        state.continuations.finish(thread_id, generation);
    });
}

/// Keep the single pending slot while an existing turn settles. A completion
/// during that turn is not lost and cannot reserve a second continuation.
async fn wait_until_idle(
    state: &AppState,
    thread_id: ThreadId,
    generation: u64,
    cancel: &CancelToken,
) {
    while state.turns.registration_busy(thread_id)
        && !cancel.is_cancelled()
        && state.continuations.is_current(thread_id, generation)
        && !state.is_shutting_down()
        && policy_allows_auto_continue(state)
    {
        tokio::select! {
            _ = state.turns.idle_notify().notified() => {}
            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
            _ = cancel.cancelled() => break,
        }
    }
}

/// Recheck every eligibility condition under the same gate as ordinary turn
/// registration. This closes races with user turns, archive and deletion.
/// Returns `true` only when a transient completion-inbox read should be retried
/// while retaining the current per-thread scheduling slot.
async fn start_if_eligible(
    state: &AppState,
    thread_id: ThreadId,
    generation: u64,
    cancel: CancelToken,
) -> bool {
    // Read durable state before entering the registration gate. Archive/delete
    // handlers suppress this generation while holding the same gate, so the
    // in-gate `is_current` check closes the race without awaiting file I/O.
    let Ok(thread) = state.store.get_thread(thread_id).await else {
        return false;
    };
    if thread.archived {
        return false;
    }
    match pending_completion_state(state, thread_id).await {
        PendingCompletionState::Pending(_) => {}
        PendingCompletionState::Empty => return false,
        PendingCompletionState::Retry => return true,
    }
    let observed_epoch = state.turns.latest_for(thread_id);
    if interrupted_user_lifecycle(state, thread_id).await {
        suppress_if_epoch_is_idle(state, thread_id, observed_epoch).await;
        return false;
    }
    if auto_continue_paused_by_model_failures(state, thread_id).await {
        suppress_if_epoch_is_idle(state, thread_id, observed_epoch).await;
        return false;
    }

    match crate::service::turns::goals::child_wake(state, thread_id, generation).await {
        Ok(false) => {}
        Ok(true) => return false,
        Err(error) => {
            tracing::warn!(%thread_id, %error, "goal child wakeup failed");
            return false;
        }
    }

    // Same pre-start seam as the explicit-input path (requirements/
    // plugin-hook-bus.md): outside the workspace gate, no retry on denial.
    // A hook callback may re-enter the host through a gate-protected route;
    // holding the global gate while awaiting it would self-deadlock. An
    // auto-continuation denied by a hook simply stays unscheduled.
    let turn_id = TurnId::new();
    if state
        .hooks
        .on_turn_pre_start(
            ark_ports::HookScope {
                thread_id: &thread_id,
                turn_id: &turn_id,
            },
            crate::service::turns::turn_source_label(&TurnSource::AutoContinuation),
        )
        .await
        .is_err()
    {
        return false;
    }

    // Recheck eligibility under the gate: a user turn, archive, delete or
    // shutdown may have landed while the hook was running. Registration then
    // shares the critical section with those lifecycle handlers.
    let _workspace_guard = state.workspace_gate.lock().await;
    if cancel.is_cancelled()
        || !state.continuations.is_current(thread_id, generation)
        || state.is_shutting_down()
        || !policy_allows_auto_continue(state)
    {
        return false;
    }
    // The reservation may have been acquired while the pre-start hook ran.
    if state.turns.registration_busy(thread_id) {
        return true;
    }

    let Some(registration) = state.turns.try_register(thread_id, turn_id, cancel.clone()) else {
        return false;
    };
    state.continuations.finish(thread_id, generation);
    let job = TurnJob {
        thread_id,
        turn_id,
        source: TurnSource::AutoContinuation,
        cancel,
        steering: registration.steering,
        notice: registration.notice,
        input_open: registration.input_open,
        // A continuation is system-origin: it consumes a child-completion
        // inbox, not a user message, so it never references attachments.
        attachment_ids: Vec::new(),
    };
    crate::service::turns::spawn_turn(state.clone(), job);
    false
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingCompletionState {
    /// At least one notification survives the automatic delivery bound.
    Pending(usize),
    Empty,
    Retry,
}

async fn pending_completion_state(state: &AppState, thread_id: ThreadId) -> PendingCompletionState {
    #[cfg(test)]
    if tests::take_completion_read_failure(thread_id) {
        return PendingCompletionState::Retry;
    }

    match state.store.replay_auto_delivery_events(thread_id).await {
        Ok(events) => {
            let pending = CompletionInbox::from_events_for_auto_continuation(&events)
                .notification_ids()
                .len();
            if pending == 0 {
                PendingCompletionState::Empty
            } else {
                PendingCompletionState::Pending(pending)
            }
        }
        Err(error) => {
            tracing::warn!(thread = %thread_id, %error, "could not inspect child completion inbox; retaining scheduled retry");
            PendingCompletionState::Retry
        }
    }
}

#[cfg(test)]
mod tests;
