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

#[cfg(test)]
use ark_agent::CancelToken;
use ark_common::{ThreadId, TurnId};
use ark_contract::{TurnSummary, MAX_TURN_TEXT_BYTES};
use ark_ports::{HookScope, TurnOutcomeFact};

use crate::state::{AppState, TurnEnd, TurnJob, TurnSource};

mod admission;
mod completion;
pub(crate) use admission::start_continuation;
use admission::Reservation;
pub(crate) use completion::{BackgroundTurns, StartedTurn, TurnReply};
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
        TurnSource::User(raw_text),
        requested_attachments,
    )
    .await
}

/// Start a TurnSource on a ThreadId with requested Vec<AttachmentId>.
/// Returns the registered TurnSummary. Validation and worker share one prompt.
pub async fn start_turn_as(
    state: &AppState,
    thread_id: ThreadId,
    source: TurnSource,
    requested_attachments: Vec<ark_common::AttachmentId>,
) -> ark_common::Result<TurnSummary> {
    Ok(
        start_turn_as_at_epoch(state, thread_id, source, requested_attachments, None)
            .await?
            .summary,
    )
}

/// Start a TurnSource and Vec<AttachmentId> on a ThreadId if its optional
/// TurnId epoch still matches. Returns StartedTurn with the accepted summary.
pub(crate) async fn start_turn_as_at_epoch(
    state: &AppState,
    thread_id: ThreadId,
    source: TurnSource,
    requested_attachments: Vec<ark_common::AttachmentId>,
    expected_epoch: Option<TurnId>,
) -> ark_common::Result<StartedTurn> {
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
    admission::check_epoch(&state.turns, thread_id, expected_epoch)?;
    validate_turn_text(source.text().unwrap_or_default())?;
    let turn_id = TurnId::new();
    run_pre_start_hook(state, thread_id, turn_id, &source).await?;
    let attachment_ids =
        crate::service::authorize_turn_attachments(state, thread_id, requested_attachments).await?;
    let mut reserved =
        Reservation::acquire(state, thread_id, turn_id, expected_epoch, None).await?;
    name_user_thread(state.store.as_ref(), thread_id, &source).await;
    reserved.dispatch(state, source, attachment_ids, false)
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

async fn name_user_thread(
    store: &dyn ark_ports::SessionStore,
    thread_id: ThreadId,
    source: &TurnSource,
) {
    if let TurnSource::User(text) = source {
        crate::service::thread_titles::name_thread_on_first_turn(store, thread_id, text).await;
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
        let previous = match &job.source {
            TurnSource::AutoRecovery { attempt, .. } => *attempt,
            _ => 0,
        };
        let recovery = job
            .source
            .text()
            .map(|text| (text.to_owned(), previous, job.attachment_ids.clone()));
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
    drop(spawn_registered(state, job, false));
}

fn spawn_registered(
    state: AppState,
    job: TurnJob,
    goal: bool,
) -> tokio::sync::oneshot::Receiver<ark_common::Result<TurnEnd>> {
    let (notify, done) = tokio::sync::oneshot::channel();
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
            let _ = notify.send(Err(error));
            return;
        }
        state.turns.finish(supervisor.turn_id, &end);
        if !notify.is_closed() {
            let _ = notify.send(Ok(end.clone()));
        }
        if goal {
            goals::settle(&state, supervisor.thread_id, supervisor.turn_id, &end).await;
        } else {
            schedule_after_turn(state, supervisor, end).await;
        }
    });
    done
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
