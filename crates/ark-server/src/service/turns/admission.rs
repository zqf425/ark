//! Keep a registration owned until a worker can settle it, including when
//! an HTTP request is dropped during thread validation or title persistence.
use super::{goals, spawn_registered, StartedTurn};
use crate::service::continuation::ContinuationRegistry;
use crate::state::{AppState, TurnJob, TurnRegistration, TurnRegistry, TurnSource};
use ark_common::{ArkError, ArkErrorCode, AttachmentId, Result, ThreadId, TurnId};
use ark_ports::CancelToken;
use std::sync::Arc;

/// Compare the optional previous TurnId with the current ThreadId epoch.
/// Returns a conflict if another turn has superseded it.
pub(super) fn check_epoch(
    turns: &TurnRegistry,
    thread: ThreadId,
    expected: Option<TurnId>,
) -> Result<()> {
    if expected.is_some_and(|turn| !turns.is_latest_for(thread, turn)) {
        return Err(ArkError::conflict(
            "turn lifecycle changed while the automatic follow-up was waiting",
        ));
    }
    Ok(())
}

pub(super) struct Reservation {
    registry: Arc<TurnRegistry>,
    registration: TurnRegistration,
    cancel: CancelToken,
    restore_suppression: Option<Arc<ContinuationRegistry>>,
    handed_off: bool,
}

impl Reservation {
    /// Reserve a ThreadId and TurnId for an optional epoch and goal wake.
    /// Returns a Reservation after verifying the thread outside the global gate.
    pub(super) async fn acquire(
        state: &AppState,
        thread: ThreadId,
        turn: TurnId,
        expected: Option<TurnId>,
        wake: Option<goals::Wake>,
    ) -> Result<Self> {
        let reserved = {
            let _gate = state.workspace_gate.lock().await;
            check_epoch(&state.turns, thread, expected)?;
            if state.is_shutting_down() {
                return Err(registration_error(state, thread));
            }
            if let Some(wake) = wake {
                wake.check(state, thread)?;
            }
            let mut slot = Self::reserve(&state.turns, thread, turn, CancelToken::new())
                .ok_or_else(|| registration_error(state, thread))?;
            // Undo only our change if admission fails. Clearing this later
            // would erase an interrupt that arrived during the store read.
            if state.continuations.is_suppressed(thread) {
                slot.restore_suppression = Some(Arc::clone(&state.continuations));
            }
            state.continuations.allow(thread);
            slot
        };
        state.store.get_thread(thread).await?;
        Ok(reserved)
    }

    fn reserve(
        registry: &Arc<TurnRegistry>,
        thread: ThreadId,
        turn: TurnId,
        cancel: CancelToken,
    ) -> Option<Self> {
        let registration = registry.try_reserve(thread, turn, cancel.clone())?;
        Some(Self {
            registry: Arc::clone(registry),
            registration,
            cancel,
            restore_suppression: None,
            handed_off: false,
        })
    }

    /// Borrow the CancelToken associated with this exact registration.
    pub(super) fn cancellation(&self) -> &CancelToken {
        &self.cancel
    }

    /// Hand a TurnSource, Vec<AttachmentId> and goal flag to the supervisor.
    /// Returns StartedTurn for callers that observe completion after admission.
    pub(super) fn dispatch(
        &mut self,
        state: &AppState,
        source: TurnSource,
        attachment_ids: Vec<AttachmentId>,
        goal: bool,
    ) -> Result<StartedTurn> {
        let slot = &self.registration;
        let job = TurnJob {
            thread_id: slot.summary.thread_id,
            turn_id: slot.summary.turn_id,
            source,
            cancel: self.cancel.clone(),
            steering: Arc::clone(&slot.steering),
            notice: Arc::clone(&slot.notice),
            input_open: Arc::clone(&slot.input_open),
            attachment_ids,
        };
        // No await between publishing the slot and spawning its owner: a
        // caller dropping its future cannot strand a newly accepted steer.
        if !self.registry.activate(job.thread_id, job.turn_id) {
            if state.is_shutting_down() {
                return Err(registration_error(state, job.thread_id));
            }
            return Err(ArkError::conflict("turn cancelled before dispatch"));
        }
        let done = spawn_registered(state.clone(), job, goal);
        self.handed_off = true;
        Ok(StartedTurn {
            summary: slot.summary.clone(),
            done,
        })
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if self.handed_off {
            return;
        }
        let thread = self.registration.summary.thread_id;
        let turn = self.registration.summary.turn_id;
        if let Some(policy) = &self.restore_suppression {
            if self.registry.is_latest_for(thread, turn) {
                policy.suppress(thread);
            }
        }
        self.registry.release(thread, turn);
    }
}

fn registration_error(state: &AppState, thread: ThreadId) -> ArkError {
    if state.is_shutting_down() {
        return ArkError::new(ArkErrorCode::RuntimeUnavailable, "runtime is shutting down");
    }
    let running = state
        .turns
        .active_for(thread)
        .map(|row| row.turn_id.to_string())
        .unwrap_or_else(|| "unknown".into());
    ArkError::conflict(format!("thread already has a running turn: {running}"))
}

/// Start a pending inbox generation for ThreadId with its CancelToken.
/// Returns true only when a competing registration warrants a delayed retry.
pub(crate) async fn start_continuation(
    state: &AppState,
    thread: ThreadId,
    generation: u64,
    cancel: CancelToken,
) -> bool {
    let turn = TurnId::new();
    let source = TurnSource::AutoContinuation;
    if super::run_pre_start_hook(state, thread, turn, &source)
        .await
        .is_err()
    {
        return false;
    }
    let mut reserved = {
        let _gate = state.workspace_gate.lock().await;
        if cancel.is_cancelled()
            || !state.continuations.is_current(thread, generation)
            || state.is_shutting_down()
            || !crate::service::continuation::policy_allows_auto_continue(state)
        {
            return false;
        }
        let Some(slot) = Reservation::reserve(&state.turns, thread, turn, cancel) else {
            return !state.is_shutting_down() && state.turns.registration_busy(thread);
        };
        state.continuations.finish(thread, generation);
        slot
    };
    let _ = reserved.dispatch(state, source, Vec::new(), false);
    false
}
