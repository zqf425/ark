//! Bounded, opt-in continuation of the existing thread goal. Only the turn
//! named by a durable snapshot may advance it. An old log never authorizes work.
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use ark_common::{ArkError, ArkErrorCode, Result, ThreadId, TurnId};
use ark_contract::{GoalAction, GoalControlRequest, GoalRun, GoalStatus, PlanView, RuntimeEvent};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use super::Reservation;
use crate::service::continuation::policy_allows_auto_continue;
use crate::service::{plan, PLAN_EVENT_KINDS};
use crate::state::{AppState, TurnEnd, TurnSource};

mod outcome;

const DEFAULT_LIMIT: u32 = 8;
const MAX_TURNS: u32 = 50;

/// Serialize just the goal read-modify-append for a thread. No model, hook
/// or process execution under this guard. Ordinary turns never acquire it.
#[derive(Default)]
pub(crate) struct GoalWrites(Mutex<HashMap<ThreadId, Weak<AsyncMutex<()>>>>);

impl GoalWrites {
    async fn lock(&self, id: ThreadId) -> OwnedMutexGuard<()> {
        let lock = {
            let mut map = self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.retain(|_, entry| entry.strong_count() != 0);
            let entry = map.entry(id).or_default();
            entry.upgrade().unwrap_or_else(|| {
                let lock = Arc::new(AsyncMutex::new(()));
                *entry = Arc::downgrade(&lock);
                lock
            })
        };
        lock.lock_owned().await
    }
}

fn conflict(message: &str) -> ArkError {
    ArkError::new(ArkErrorCode::Conflict, message)
}

async fn events(state: &AppState, id: ThreadId) -> Result<Vec<RuntimeEvent>> {
    Ok(state
        .store
        .replay_events_of_kinds(id, PLAN_EVENT_KINDS)
        .await?
        .events)
}

/// Read a thread's plan and mask active runs without a live epoch.
/// Inputs: AppState, ThreadId. Returns the effective PlanView or a store error.
pub(crate) async fn current(state: &AppState, id: ThreadId) -> Result<PlanView> {
    let thread = state.store.get_thread(id).await?;
    let mut view = plan(&events(state, id).await?);
    if let Some(run) = &mut view.goal_run {
        let owns_epoch = run
            .owner_turn_id
            .is_some_and(|turn| state.turns.is_latest_for(id, turn));
        if run.status == GoalStatus::Active && (thread.archived || !owns_epoch) {
            run.status = GoalStatus::Paused;
            run.reason = Some("inactive".into());
        }
    }
    Ok(view)
}

async fn persist(state: &AppState, id: ThreadId, goal: String, run: GoalRun) -> Result<()> {
    state
        .store
        .append_event(
            id,
            RuntimeEvent::GoalRunUpdated {
                seq: 0,
                timestamp: chrono::Utc::now(),
                thread_id: id,
                goal,
                run,
            },
        )
        .await?;
    Ok(())
}

/// A plan command must never abort a newer user turn or its children.
async fn stop_owner(state: &AppState, id: ThreadId, run: Option<&GoalRun>) {
    let Some(run) = run.filter(|r| r.status == GoalStatus::Active) else {
        return;
    };
    let Some(owner) = run.owner_turn_id else {
        return;
    };
    let _workspace = state.workspace_gate.lock().await;
    if state.turns.is_latest_for(id, owner) {
        state.continuations.suppress(id);
        state.turns.cancel_active(id, owner);
        if let Some(registry) = &state.subagents.registry {
            registry.abort_turn_children(id, owner);
        }
    }
}

/// Apply a legacy goal write without starting a model turn.
/// Inputs: AppState, ThreadId, optional goal text. Returns the updated PlanView.
pub(crate) async fn passive(
    state: &AppState,
    id: ThreadId,
    goal: Option<String>,
) -> Result<PlanView> {
    let _guard = state.goal_writes.lock(id).await;
    let old = current(state, id).await?;
    let timestamp = chrono::Utc::now();
    let event = match goal {
        Some(goal) => RuntimeEvent::GoalUpdated {
            seq: 0,
            thread_id: id,
            timestamp,
            goal,
        },
        None => RuntimeEvent::GoalCleared {
            seq: 0,
            thread_id: id,
            timestamp,
        },
    };
    state.store.append_event(id, event).await?;
    stop_owner(state, id, old.goal_run.as_ref()).await;
    current(state, id).await
}

fn objective(input: Option<String>) -> Result<String> {
    let goal = input.unwrap_or_default().trim().to_owned();
    if goal.is_empty() || goal.chars().count() > 4000 {
        return Err(ArkError::validation("goal must have 1 to 4000 characters"));
    }
    Ok(goal)
}

fn new_run(limit: Option<u32>) -> GoalRun {
    GoalRun {
        status: GoalStatus::Paused,
        max_turns: limit.unwrap_or(DEFAULT_LIMIT),
        turns: 0,
        reason: None,
        owner_turn_id: None,
    }
}

/// Apply a user's explicit persistent goal action.
/// Inputs: AppState, ThreadId, GoalControlRequest. Returns PlanView or a validation, conflict or store error.
pub(crate) async fn control(
    state: &AppState,
    id: ThreadId,
    request: GoalControlRequest,
) -> Result<PlanView> {
    use GoalAction::*;
    let GoalControlRequest {
        action,
        goal,
        max_turns,
    } = request;
    if max_turns.is_some_and(|n| !(1..=MAX_TURNS).contains(&n)) {
        return Err(ArkError::validation("max_turns must be between 1 and 50"));
    }
    if (matches!(action, Pause | Resume) && goal.is_some())
        || (action == Pause && max_turns.is_some())
    {
        return Err(ArkError::validation("unexpected goal control arguments"));
    }
    let guard = state.goal_writes.lock(id).await;
    let view = current(state, id).await?;
    let previous = view.goal_run.as_ref();
    let active = previous.is_some_and(|run| run.status == GoalStatus::Active);
    let (text, run) = match action {
        Start if active => return Err(conflict("a goal is already active")),
        Start => (objective(goal)?, new_run(max_turns)),
        Edit => (
            objective(goal)?,
            new_run(max_turns.or(previous.map(|r| r.max_turns))),
        ),
        Pause if !active => return Err(conflict("no active goal")),
        Pause | Resume => {
            let mut run = previous
                .cloned()
                .ok_or_else(|| conflict("no persistent goal"))?;
            if action == Resume && !matches!(run.status, GoalStatus::Paused | GoalStatus::Blocked) {
                return Err(conflict("goal cannot be resumed"));
            }
            run.status = GoalStatus::Paused;
            run.reason = None;
            run.max_turns = max_turns.unwrap_or(run.max_turns);
            (objective(view.goal.clone())?, run)
        }
    };
    if matches!(action, Pause | Edit) {
        persist(state, id, text, run).await?;
        stop_owner(state, id, previous).await;
        return current(state, id).await;
    }
    drop(guard);
    launch(state, id, view, text, run, None).await
}

#[derive(Clone, Copy)]
pub(super) struct Wake {
    owner: TurnId,
    child_generation: Option<u64>,
}

impl Wake {
    /// Check the scheduled wake under the registration gate.
    /// Inputs: AppState and ThreadId. Returns unit or a conflict error.
    pub(super) fn check(self, state: &AppState, id: ThreadId) -> Result<()> {
        if state.continuations.is_suppressed(id)
            || self.child_generation.is_some_and(|generation| {
                !policy_allows_auto_continue(state)
                    || !state.continuations.is_current(id, generation)
            })
        {
            return Err(conflict("goal follow-up was cancelled"));
        }
        Ok(())
    }
}

async fn launch(
    state: &AppState,
    id: ThreadId,
    expected: PlanView,
    goal: String,
    mut run: GoalRun,
    after: Option<Wake>,
) -> Result<PlanView> {
    if !state.automatic_followups_enabled() {
        return Err(conflict("persistent goals require an interactive runtime"));
    }
    if run.turns >= run.max_turns {
        return Err(conflict("goal turn budget exhausted"));
    }
    let source = if run.turns == 0 {
        TurnSource::User(goal.clone())
    } else {
        TurnSource::AutoContinuation
    };
    let turn = TurnId::new();
    // Hooks can re-enter the API. Revalidate both snapshots after they return.
    super::run_pre_start_hook(state, id, turn, &source).await?;
    let guard = state.goal_writes.lock(id).await;
    let mut view = current(state, id).await?;
    if view.goal != expected.goal
        || view.goal_run != expected.goal_run
        || state.store.get_thread(id).await?.archived
        || (after.is_some() && state.continuations.is_suppressed(id))
    {
        return Err(conflict("goal is no longer eligible"));
    }
    let reserved =
        Reservation::acquire(state, id, turn, after.map(|wake| wake.owner), after).await?;
    if after.is_none() {
        run.reason = None;
    }
    run.turns += 1;
    run.owner_turn_id = Some(turn);
    run.status = GoalStatus::Active;
    view.goal = Some(goal.clone());
    view.goal_run = Some(run.clone());
    let pending = GoalLaunch {
        id,
        source,
        goal,
        run,
        reserved,
    };
    pending.commit(state.clone(), guard).await?;
    Ok(view)
}

struct GoalLaunch {
    id: ThreadId,
    source: TurnSource,
    goal: String,
    run: GoalRun,
    reserved: Reservation,
}

impl GoalLaunch {
    // Once append is sent, dropping its future cannot retract the durable
    // owner. Keep the write and any compensation alive across HTTP cancellation.
    async fn commit(self, state: AppState, guard: OwnedMutexGuard<()>) -> Result<()> {
        let (mut reply, received) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let id = self.id;
            let result = self.commit_inner(&state, guard, &mut reply).await;
            if let Err(Err(error)) = reply.send(result) {
                if error.code != ArkErrorCode::Conflict {
                    tracing::error!(%id, %error, "detached goal handoff failed");
                }
            }
        });
        received
            .await
            .map_err(|_| ArkError::internal("goal launch task stopped"))?
    }

    async fn commit_inner(
        mut self,
        state: &AppState,
        guard: OwnedMutexGuard<()>,
        reply: &mut tokio::sync::oneshot::Sender<Result<()>>,
    ) -> Result<()> {
        use futures::FutureExt;
        persist(state, self.id, self.goal.clone(), self.run.clone()).await?;
        drop(guard);
        let ready = tokio::select! {
            biased;
            _ = reply.closed() => false,
            _ = self.reserved.cancellation().cancelled() => false,
            _ = state.shutdown_started() => false,
            outcome = std::panic::AssertUnwindSafe(super::name_user_thread(
                state.store.as_ref(), self.id, &self.source
            )).catch_unwind() => outcome.is_ok(),
        };
        if !ready
            || reply.is_closed()
            || state.is_shutting_down()
            || state.continuations.is_suppressed(self.id)
            || self.reserved.cancellation().is_cancelled()
        {
            self.compensate(state).await?;
            return Err(conflict("goal cancelled before dispatch"));
        }
        if let Err(error) = self
            .reserved
            .dispatch(state, self.source.clone(), vec![], true)
        {
            self.compensate(state).await?;
            return Err(error);
        }
        Ok(())
    }

    async fn compensate(&self, state: &AppState) -> Result<()> {
        let _guard = state.goal_writes.lock(self.id).await;
        let view = plan(&events(state, self.id).await?);
        // An explicit edit, clear, pause or a different owner wins this race.
        if view.goal_run.as_ref() != Some(&self.run) {
            return Ok(());
        }
        let mut paused = self.run.clone();
        paused.status = GoalStatus::Paused;
        paused.turns = paused.turns.saturating_sub(1);
        paused.owner_turn_id = None;
        paused.reason = Some("inactive".into());
        persist(state, self.id, self.goal.clone(), paused).await
    }
}

fn live_children(state: &AppState, id: ThreadId, turn: TurnId) -> bool {
    state.subagents.registry.as_ref().is_some_and(|registry| {
        registry
            .list(Some(id))
            .iter()
            .any(|child| child.parent_turn_id == turn && child.is_active())
    })
}

/// Terminal child state can become visible just before the durable notification.
async fn waiting_for_delivery(state: &AppState, id: ThreadId, turn: TurnId) -> Result<bool> {
    let Some(registry) = &state.subagents.registry else {
        return Ok(false);
    };
    let children = registry.list(Some(id));
    let owned: Vec<_> = children
        .iter()
        .filter(|c| c.parent_turn_id == turn && c.notify_parent)
        .collect();
    if owned.is_empty() {
        return Ok(false);
    }
    let log = state.store.replay_child_completion_events(id).await?;
    Ok(owned.iter().any(|child| {
        if child.is_active() {
            return true;
        }
        let notice = log.iter().rev().find_map(|row| match row {
            RuntimeEvent::ChildCompleted {
                child_id,
                timestamp,
                notification_id,
                ..
            } if *child_id == child.child_id && Some(*timestamp) == child.ended_at => {
                Some(notification_id)
            }
            _ => None,
        });
        !log.iter().any(|row| {
            matches!(row, RuntimeEvent::ChildCompletionAcknowledged { notification_id, .. }
                if Some(notification_id) == notice)
        })
    }))
}

async fn advance(
    state: &AppState,
    id: ThreadId,
    turn: TurnId,
    view: PlanView,
    mut run: GoalRun,
    child_generation: Option<u64>,
) -> Result<()> {
    let goal = view.goal.clone().ok_or_else(|| conflict("missing goal"))?;
    if run.reason.as_deref() == Some("waiting") {
        run.reason = None;
    }
    if let Err(error) = launch(
        state,
        id,
        view,
        goal.clone(),
        run.clone(),
        Some(Wake {
            owner: turn,
            child_generation,
        }),
    )
    .await
    {
        // The user may have superseded this goal during the hook or the idle window.
        let _guard = state.goal_writes.lock(id).await;
        let now = current(state, id).await?;
        if now
            .goal_run
            .as_ref()
            .is_some_and(|r| r.owner_turn_id == Some(turn) && r.status == GoalStatus::Active)
        {
            run.status = GoalStatus::Blocked;
            run.reason = Some("failed".into());
            persist(state, id, goal, run).await?;
        }
        return Err(error);
    }
    Ok(())
}

/// Intercept a real child-inbox wakeup only if the goal owns that epoch.
/// The regular child continuation must not consume a second turn off-budget.
/// Inputs: AppState, ThreadId and debounce generation. Returns whether this epoch belongs to a goal.
pub(crate) async fn child_wake(state: &AppState, id: ThreadId, generation: u64) -> Result<bool> {
    let view = current(state, id).await?;
    let Some(run) = view.goal_run.clone() else {
        return Ok(false);
    };
    let Some(owner) = run.owner_turn_id else {
        return Ok(false);
    };
    if !state.turns.is_latest_for(id, owner) {
        return Ok(state.turns.latest_for(id).is_none());
    }
    if run.status == GoalStatus::Active
        && run.reason.as_deref() == Some("waiting")
        && !live_children(state, id, owner)
    {
        advance(state, id, owner, view, run, Some(generation)).await?;
    }
    Ok(true)
}

/// Resolve the completed goal turn. Store errors are logged and no work is retried.
/// Inputs: AppState, ThreadId, TurnId and TurnEnd. Returns unit.
pub(super) async fn settle(state: &AppState, id: ThreadId, turn: TurnId, end: &TurnEnd) {
    if matches!(
        end,
        TurnEnd::Completed | TurnEnd::CompletedWithPendingCompletions
    ) {
        state.note_turn_completed();
    }
    if let Err(error) = settle_inner(state, id, turn, end).await {
        tracing::warn!(%id,%turn,%error,"goal follow-up stopped");
    }
}

async fn settle_inner(state: &AppState, id: ThreadId, turn: TurnId, end: &TurnEnd) -> Result<()> {
    let guard = state.goal_writes.lock(id).await;
    let rows = events(state, id).await?;
    let mut view = plan(&rows);
    let Some(mut run) = view.goal_run.clone() else {
        return Ok(());
    };
    if run.status != GoalStatus::Active
        || run.owner_turn_id != Some(turn)
        || !state.turns.is_latest_for(id, turn)
    {
        return Ok(());
    }
    let Some(goal) = view.goal.clone() else {
        return Ok(());
    };
    let items = state.store.read_items(id).await?;
    let waiting = matches!(end, TurnEnd::CompletedWithPendingCompletions)
        || waiting_for_delivery(state, id, turn).await?;
    let interrupted = (waiting && !policy_allows_auto_continue(state))
        || state.is_shutting_down()
        || state.continuations.is_suppressed(id)
        || state.store.get_thread(id).await?.archived;
    outcome::decide(&mut run, turn, end, &items, &rows, waiting, interrupted);
    persist(state, id, goal, run.clone()).await?;
    drop(guard);
    if run.status != GoalStatus::Active {
        if let Some(registry) = &state.subagents.registry {
            registry.abort_turn_children(id, turn);
        }
        return Ok(());
    }
    if run.reason.as_deref() == Some("waiting") {
        // A child may already have finished between the snapshot and this write.
        crate::service::schedule_auto_continuation(state.clone(), id).await;
        return Ok(());
    }
    view.goal_run = Some(run.clone());
    // Give an explicit user action priority over an automatic follow-up.
    tokio::time::sleep(crate::service::continuation::AUTO_CONTINUE_DEBOUNCE).await;
    advance(state, id, turn, view, run, None).await
}
