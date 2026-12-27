//! Turn-start orchestration (design §7.9).
//!
//! `POST /v1/threads/{id}/turns`, the review route, the scheduler and the IM
//! service all start turns, so the semantics (size limit, one-turn-per-thread
//! conflict, attach authorization, 202-style registration) live here once. This
//! module returns domain types only: no `StatusCode`, no `Json`, no `ApiError`
//! — the HTTP layer decides how a [`TurnSummary`] or an [`ArkError`] becomes a
//! response.

use std::sync::Arc;

pub(crate) mod goals;

use ark_agent::CancelToken;
use ark_common::{ThreadId, TurnId};
use ark_contract::{TurnSummary, MAX_TURN_TEXT_BYTES};
use ark_ports::{HookScope, TurnOutcomeFact};

use crate::state::{AppState, TurnEnd, TurnJob, TurnSource};

mod receipts;
pub(crate) use receipts::{start_user_request, TurnReceipts};

/// Shared turn-start core: validate the text, register the turn, spawn the
/// worker, with the source recorded as explicit user input.
///
/// `POST /v1/threads/{id}/turns` and `POST /v1/threads/{id}/review` both go
/// through this, so a review observes exactly the same size limit, unknown
/// thread, and one-turn-per-thread conflict semantics as a normal message.
pub async fn start_turn(
    state: &AppState,
    thread_id: ThreadId,
    raw_text: String,
    requested_attachments: Vec<ark_common::AttachmentId>,
) -> ark_common::Result<TurnSummary> {
    start_turn_as(
        state,
        thread_id,
        TurnSource::User(raw_text.clone()),
        raw_text,
        requested_attachments,
    )
    .await
}

/// [`start_turn`] with an explicit [`TurnSource`]: the IM service records the
/// channel/chat pair on the turn while the text still lands as a persisted user
/// message (via `turn_source_texts` in the composition root).
///
/// `source` carries its own copy of the text; the validation and seed text both
/// come from `raw_text`, so a mismatch between the two is a caller bug — that
/// is why this function is `pub(crate)`-shaped (exported for the IM service in
/// the same crate) rather than a second HTTP entry point.
pub async fn start_turn_as(
    state: &AppState,
    thread_id: ThreadId,
    source: TurnSource,
    raw_text: String,
    requested_attachments: Vec<ark_common::AttachmentId>,
) -> ark_common::Result<TurnSummary> {
    start_turn_as_inner(
        state,
        thread_id,
        source,
        raw_text,
        requested_attachments,
        None,
    )
    .await
}

pub(crate) async fn start_turn_as_at_epoch(
    state: &AppState,
    thread_id: ThreadId,
    source: TurnSource,
    raw_text: String,
    requested_attachments: Vec<ark_common::AttachmentId>,
    expected_epoch: Option<TurnId>,
) -> ark_common::Result<TurnSummary> {
    start_turn_as_inner(
        state,
        thread_id,
        source,
        raw_text,
        requested_attachments,
        expected_epoch,
    )
    .await
}

async fn start_turn_as_inner(
    state: &AppState,
    thread_id: ThreadId,
    source: TurnSource,
    raw_text: String,
    requested_attachments: Vec<ark_common::AttachmentId>,
    expected_epoch: Option<TurnId>,
) -> ark_common::Result<TurnSummary> {
    if !state.automatic_followups_enabled()
        && matches!(
            source,
            TurnSource::AutoContinuation | TurnSource::AutoRecovery { .. }
        )
    {
        return Err(ark_common::ArkError::new(
            ark_common::ArkErrorCode::RuntimeUnavailable,
            "automatic follow-up turns are disabled for this runtime",
        ));
    }
    if expected_epoch.is_some_and(|epoch| state.turns.latest_for(thread_id) != Some(epoch)) {
        return Err(ark_common::ArkError::new(
            ark_common::ArkErrorCode::Conflict,
            "turn lifecycle changed while the automatic follow-up was waiting",
        ));
    }
    let raw_text = source_text(&source, raw_text);
    validate_turn_text(&raw_text)?;
    let turn_id = TurnId::new();
    let cancel = CancelToken::new();
    run_pre_start_hook(state, thread_id, turn_id, &source).await?;
    let attachment_ids =
        crate::service::authorize_turn_attachments(state, thread_id, requested_attachments).await?;
    let registration =
        register_turn(state, thread_id, turn_id, &cancel, expected_epoch, None).await?;
    name_user_thread(state, thread_id, &source, &raw_text).await;
    let job = TurnJob {
        thread_id,
        turn_id,
        source,
        cancel,
        steering: registration.steering,
        notice: registration.notice,
        input_open: registration.input_open,
        attachment_ids,
    };
    spawn_turn(state.clone(), job);
    Ok(registration.summary)
}

fn source_text(source: &TurnSource, raw_text: String) -> String {
    match source {
        TurnSource::AutoRecovery { text, .. } | TurnSource::Scheduled(text) => text.clone(),
        _ => raw_text,
    }
}

pub(crate) fn validate_turn_text(raw_text: &str) -> ark_common::Result<()> {
    if raw_text.len() > MAX_TURN_TEXT_BYTES {
        return Err(ark_common::ArkError::validation(format!(
            "turn text exceeds the {MAX_TURN_TEXT_BYTES}-byte UTF-8 limit"
        )));
    }
    if raw_text.trim().is_empty() {
        return Err(ark_common::ArkError::validation(
            "turn text must not be empty",
        ));
    }
    Ok(())
}

async fn run_pre_start_hook(
    state: &AppState,
    thread_id: ThreadId,
    turn_id: TurnId,
    source: &TurnSource,
) -> ark_common::Result<()> {
    // The hook runs before workspace_gate, so re-entry cannot deadlock it and
    // a denial cannot leave a half-registered turn behind.
    state
        .hooks
        .on_turn_pre_start(
            HookScope {
                thread_id: &thread_id,
                turn_id: &turn_id,
            },
            turn_source_label(source),
        )
        .await
}

async fn register_turn(
    state: &AppState,
    thread_id: ThreadId,
    turn_id: TurnId,
    cancel: &CancelToken,
    expected_epoch: Option<TurnId>,
    goal: Option<goals::Wake>,
) -> ark_common::Result<crate::state::TurnRegistration> {
    // The gate covers the in-memory registry decision only (AGENTS 7.5): the
    // slot it hands out is what makes a concurrent delete or rewind refuse, so
    // the store round-trip below cannot race either of them.
    let registration = {
        let _workspace_guard = state.workspace_gate.lock().await;
        if expected_epoch.is_some_and(|epoch| state.turns.latest_for(thread_id) != Some(epoch)) {
            return Err(ark_common::ArkError::new(
                ark_common::ArkErrorCode::Conflict,
                "turn lifecycle changed while the automatic follow-up was waiting",
            ));
        }
        if let Some(wake) = goal {
            wake.check(state, thread_id)?;
        }
        if state.is_shutting_down() {
            return Err(ark_common::ArkError::new(
                ark_common::ArkErrorCode::RuntimeUnavailable,
                "runtime is shutting down",
            ));
        }
        let Some(registration) = state.turns.try_register(thread_id, turn_id, cancel.clone())
        else {
            if state.is_shutting_down() {
                return Err(ark_common::ArkError::new(
                    ark_common::ArkErrorCode::RuntimeUnavailable,
                    "runtime is shutting down",
                ));
            }
            let running = state
                .turns
                .active_for(thread_id)
                .map(|slot| slot.turn_id.to_string())
                .unwrap_or_else(|| "unknown".to_string());
            return Err(ark_common::ArkError::new(
                ark_common::ArkErrorCode::Conflict,
                format!("thread already has a running turn: {running}"),
            ));
        };
        // Clear the previous suppression in the same critical section as
        // registration. Never undo an interrupt arriving during the store read.
        state.continuations.allow(thread_id);
        registration
    };
    // Existence check outside the gate: a registered slot already answers
    // `delete_settled` and rewind with a conflict, so a thread that is missing
    // here can only have been deleted before this registration won the gate.
    // Releasing the slot keeps the store error the answer instead of a turn
    // that would append into a directory without `thread.json`.
    if let Err(error) = state.store.get_thread(thread_id).await {
        state.turns.release(thread_id, turn_id);
        return Err(error);
    }
    Ok(registration)
}

async fn name_user_thread(
    state: &AppState,
    thread_id: ThreadId,
    source: &TurnSource,
    raw_text: &str,
) {
    if matches!(source, TurnSource::User(_)) {
        crate::service::thread_titles::name_thread_on_first_turn(
            state.store.as_ref(),
            thread_id,
            raw_text,
        )
        .await;
    }
}

/// Metadata retained while the detached worker owns the turn job.
struct TurnSupervisor {
    turn_id: TurnId,
    thread_id: ThreadId,
    is_auto_continuation: bool,
    recovery: Option<(String, u32, Vec<ark_common::AttachmentId>)>,
}

impl TurnSupervisor {
    fn from_job(job: &TurnJob) -> Self {
        let recovery = match &job.source {
            TurnSource::AutoRecovery { text, attempt } => {
                Some((text.clone(), *attempt, job.attachment_ids.clone()))
            }
            TurnSource::User(text) | TurnSource::Scheduled(text) | TurnSource::Im { text, .. } => {
                Some((text.clone(), 0, job.attachment_ids.clone()))
            }
            TurnSource::AutoContinuation => None,
        };
        Self {
            turn_id: job.turn_id,
            thread_id: job.thread_id,
            is_auto_continuation: matches!(&job.source, TurnSource::AutoContinuation),
            recovery,
        }
    }
}

/// Run the turn in the background and fold the outcome back into the registry.
pub fn spawn_turn(state: AppState, job: TurnJob) {
    spawn_registered(state, job, false);
}

fn spawn_registered(state: AppState, job: TurnJob, goal: bool) {
    let supervisor = TurnSupervisor::from_job(&job);
    let runner = Arc::clone(&state.runner);
    tokio::spawn(async move {
        let steering = Arc::clone(&job.steering);
        let end = run_worker(runner, job).await;
        // The reactor is gone, so a late `/steer` must not 202 into a queue
        // nobody will drain. The slot itself stays open until hooks finish.
        state.turns.stop_accepting_input(supervisor.turn_id);
        persist_undelivered_steers(&state, &supervisor, &steering).await;
        if let Err(error) = observe_turn_end(&state, &supervisor, &end).await {
            // The worker has returned, so nothing is live on this thread any
            // more. Holding the slot would answer 409 to every later start and
            // delete until the process restarts, and it cannot repair the log:
            // the durable verdict stays whatever the failed append left behind.
            // A drain is the one caller that needs the entry, because it must
            // report an unsettled terminal record instead of convergence.
            if !state.is_shutting_down() {
                state.turns.finish(supervisor.turn_id, &end);
            }
            tracing::error!(
                turn = %supervisor.turn_id,
                code = ?error.code,
                %error,
                "turn terminal persistence failed; follow-ups were skipped"
            );
            return;
        }
        state.turns.finish(supervisor.turn_id, &end);
        if goal {
            goals::settle(&state, supervisor.thread_id, supervisor.turn_id, &end).await;
        } else {
            schedule_after_turn(state, supervisor, end).await;
        }
    });
}

/// Keep a 202-accepted correction visible after the reactor has stopped.
///
/// Cancel and budget exhaustion deliberately do not journal `turn_steered`,
/// because that event claims the model saw the text. The queue would otherwise
/// be dropped with the turn slot, so the leftover text is written as a Notice
/// the transcript can show without pretending it was delivered.
async fn persist_undelivered_steers(
    state: &AppState,
    supervisor: &TurnSupervisor,
    steering: &Arc<ark_agent::SteerQueue>,
) {
    let leftover = steering.drain();
    if leftover.is_empty() {
        return;
    }
    for entry in leftover {
        let mut item =
            ark_contract::ThreadItem::new(supervisor.turn_id, ark_contract::ItemKind::Notice)
                .with_text(entry.text)
                .with_marker(ark_contract::ItemMarker::UndeliveredSteering)
                .completed();
        if !entry.attachment_ids.is_empty() {
            item = item.with_attachments(
                entry
                    .attachment_ids
                    .into_iter()
                    .map(|attachment_id| ark_contract::TurnAttachmentOutcome {
                        attachment_id,
                        original_filename: None,
                        delivered: ark_contract::TurnAttachmentDelivery::Unavailable,
                        detail: Some("steer was not delivered".to_string()),
                    })
                    .collect(),
            );
        }
        if let Err(error) = state
            .store
            .append_event(
                supervisor.thread_id,
                ark_contract::RuntimeEvent::ItemCreated {
                    seq: 0,
                    thread_id: supervisor.thread_id,
                    turn_id: supervisor.turn_id,
                    timestamp: chrono::Utc::now(),
                    item,
                },
            )
            .await
        {
            tracing::warn!(
                thread = %supervisor.thread_id,
                turn = %supervisor.turn_id,
                %error,
                "could not persist an undelivered steering notice"
            );
        }
    }
}

/// A 202 is returned before the reactor journals the opening user item. If the
/// runner fails in that window, compensation must still leave the user's text
/// on the transcript so clearing the composer draft cannot erase the request.
/// The start record is written first so the durable order stays
/// `TurnStarted` → `UserMessage` → terminal.
async fn compensate_missing_prefix(
    state: &AppState,
    supervisor: &TurnSupervisor,
) -> ark_common::Result<bool> {
    let (attempt, attachments) = supervisor
        .recovery
        .as_ref()
        .map(|(_, attempt, ids)| (*attempt, ids.as_slice()))
        .unwrap_or_default();
    let open = state
        .ensure_turn_open(
            supervisor.thread_id,
            supervisor.turn_id,
            supervisor.is_auto_continuation,
            attempt,
            attachments,
        )
        .await?;
    if open {
        persist_missing_user_message(state, supervisor).await;
    }
    Ok(open)
}

async fn persist_missing_user_message(state: &AppState, supervisor: &TurnSupervisor) {
    let Some((text, attempt, attachment_ids)) = supervisor.recovery.as_ref() else {
        return;
    };
    if *attempt != 0 {
        return;
    }
    let items = match state.store.read_items(supervisor.thread_id).await {
        Ok(items) => items,
        Err(error) => {
            tracing::warn!(
                thread = %supervisor.thread_id,
                turn = %supervisor.turn_id,
                %error,
                "could not inspect items before compensating a missing user message"
            );
            return;
        }
    };
    if items.iter().any(|item| {
        item.turn_id == supervisor.turn_id && item.kind == ark_contract::ItemKind::UserMessage
    }) {
        return;
    }
    let mut item =
        ark_contract::ThreadItem::new(supervisor.turn_id, ark_contract::ItemKind::UserMessage)
            .with_text(text.clone())
            .completed();
    let outcomes = attachment_outcomes(state, attachment_ids);
    if !outcomes.is_empty() {
        item = item.with_attachments(outcomes);
    }
    if let Err(error) = state
        .store
        .append_event(
            supervisor.thread_id,
            ark_contract::RuntimeEvent::ItemCreated {
                seq: 0,
                thread_id: supervisor.thread_id,
                turn_id: supervisor.turn_id,
                timestamp: chrono::Utc::now(),
                item,
            },
        )
        .await
    {
        tracing::warn!(
            thread = %supervisor.thread_id,
            turn = %supervisor.turn_id,
            %error,
            "could not persist the user message for a turn that failed before prepare"
        );
    }
}

fn attachment_outcomes(
    state: &AppState,
    attachment_ids: &[ark_common::AttachmentId],
) -> Vec<ark_contract::TurnAttachmentOutcome> {
    attachment_ids
        .iter()
        .map(|id| {
            let filename = state
                .attachments
                .as_ref()
                .and_then(|store| store.get(*id).ok())
                .map(|entry| entry.original_filename);
            ark_contract::TurnAttachmentOutcome {
                attachment_id: *id,
                original_filename: filename,
                delivered: ark_contract::TurnAttachmentDelivery::Unavailable,
                detail: Some("turn failed before attachments were resolved".into()),
            }
        })
        .collect()
}

async fn run_worker(runner: Arc<dyn crate::state::TurnRunner>, job: TurnJob) -> TurnEnd {
    match tokio::spawn(async move { runner.run_turn(job).await }).await {
        Ok(Ok(end)) => end,
        Ok(Err(error)) => TurnEnd::Failed {
            model_request_failed: error.code == ark_common::ArkErrorCode::ModelRequestFailed,
            message: error.message,
        },
        Err(join) => TurnEnd::Failed {
            message: if join.is_panic() {
                "turn executor panicked"
            } else {
                "turn was cancelled before it finished"
            }
            .to_string(),
            model_request_failed: false,
        },
    }
}

async fn observe_turn_end(
    state: &AppState,
    supervisor: &TurnSupervisor,
    end: &TurnEnd,
) -> ark_common::Result<()> {
    // Compensate the opening records before hooks so observers see
    // TurnStarted → UserMessage → terminal, not a user item after the close.
    let open = compensate_missing_prefix(state, supervisor).await?;
    let fact = match end {
        TurnEnd::Completed | TurnEnd::CompletedWithPendingCompletions => TurnOutcomeFact::Completed,
        TurnEnd::Failed { message, .. } => TurnOutcomeFact::Failed {
            message: message.clone(),
        },
        TurnEnd::Aborted(reason) => TurnOutcomeFact::Aborted {
            reason: reason.clone(),
        },
    };
    state
        .hooks
        .observe_turn_end(
            ark_ports::HookScope {
                thread_id: &supervisor.thread_id,
                turn_id: &supervisor.turn_id,
            },
            &fact,
        )
        .await;
    // The worker has exited, the supervisor still owns the turn slot and
    // hooks only observe the outcome. No second interaction replay is needed.
    if open {
        state
            .append_turn_terminal(supervisor.thread_id, supervisor.turn_id, end)
            .await?;
    }
    Ok(())
}

async fn schedule_after_turn(state: AppState, supervisor: TurnSupervisor, end: TurnEnd) {
    if !state.automatic_followups_enabled() {
        if matches!(
            end,
            TurnEnd::Completed | TurnEnd::CompletedWithPendingCompletions
        ) {
            state.note_turn_completed();
        }
        return;
    }
    match end {
        TurnEnd::CompletedWithPendingCompletions => {
            state.note_turn_completed();
            crate::service::schedule_auto_continuation(state, supervisor.thread_id).await;
        }
        TurnEnd::Completed => {
            state.note_turn_completed();
            if !supervisor.is_auto_continuation {
                crate::service::schedule_auto_continuation(state, supervisor.thread_id).await;
            }
        }
        TurnEnd::Failed {
            message,
            model_request_failed: true,
        } => schedule_model_recovery(state, supervisor, message).await,
        TurnEnd::Failed { .. } | TurnEnd::Aborted(_) if supervisor.is_auto_continuation => {
            tracing::warn!(
                turn = %supervisor.turn_id,
                "automatic continuation failed or was aborted; awaiting explicit input or a new child completion"
            );
        }
        TurnEnd::Failed { .. } | TurnEnd::Aborted(_) => {}
    }
}

async fn schedule_model_recovery(state: AppState, supervisor: TurnSupervisor, message: String) {
    if let Some((text, previous, attachments)) = supervisor.recovery {
        let attempt = if previous == 0 { 1 } else { previous + 1 };
        crate::service::schedule_recovery(
            state,
            supervisor.thread_id,
            supervisor.turn_id,
            Some(text),
            attempt,
            message,
            attachments,
        )
        .await;
    } else {
        tracing::warn!(
            thread = %supervisor.thread_id,
            %message,
            "model-request failure on a continuation turn; awaiting explicit input or a new child completion"
        );
    }
}

/// Hook-payload label for the turn source (design: `turn.*` payloads carry
/// metadata only). One shared spelling keeps the continuation path and the
/// explicit-input path from drifting apart.
pub(crate) fn turn_source_label(source: &TurnSource) -> &'static str {
    match source {
        TurnSource::User(_) => "user",
        TurnSource::Scheduled(_) => "scheduled",
        TurnSource::Im { .. } => "im",
        TurnSource::AutoContinuation => "auto_continuation",
        TurnSource::AutoRecovery { .. } => "auto_recovery",
    }
}

#[cfg(test)]
#[path = "turns/tests.rs"]
mod tests;
