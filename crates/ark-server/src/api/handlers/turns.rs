//! Turn routes (design §7.9): start, get, steer, interrupt, compact.
//!
//! Starting a turn registers it, hands the job to the injected [`TurnRunner`]
//! and answers `202` immediately: the client follows progress over SSE, never by
//! long-polling this endpoint.

use ark_common::{ThreadId, TurnId};
use ark_contract::{TurnRequest, TurnSummary};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;

use crate::api::error::ApiError;
use crate::api::handlers::threads::parse_thread;
use crate::state::{AppState, SteerError};

/// `POST /v1/threads/{id}/turns`.
pub async fn start(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<TurnRequest>,
) -> Result<(StatusCode, Json<TurnSummary>), ApiError> {
    let thread_id = parse_thread(&id)?;
    let summary = crate::service::turns::start_user_request(&state, thread_id, body).await?;
    Ok((StatusCode::ACCEPTED, Json(summary)))
}

/// `GET /v1/threads/{id}/turns/{turn_id}`.
pub async fn get(
    State(state): State<AppState>,
    Path((id, turn)): Path<(String, String)>,
) -> Result<Json<TurnSummary>, ApiError> {
    let thread_id = parse_thread(&id)?;
    let turn_id = parse_turn(&turn)?;
    // The path scopes the turn to this thread: a valid turn id belonging to a
    // different thread must read as not-found, matching steer/child-run checks.
    state
        .turns
        .get(turn_id)
        .filter(|summary| summary.thread_id == thread_id)
        .map(Json)
        .ok_or_else(|| ApiError::new(ark_common::ArkErrorCode::NotFound, "turn is not known"))
}

/// `POST /v1/threads/{id}/turns/{turn_id}/steer`.
///
/// Steering enters the active reactor's bounded queue. The reactor journals the
/// `turn_steered` event only after it has safely added the instruction to model
/// history at the next round boundary. Attachment ids ride the same queue
/// entry; they are authorized against this thread's association events here,
/// exactly like a turn start, so an unassociated id answers 404 before the
/// correction is ever queued.
pub async fn steer(
    State(state): State<AppState>,
    Path((id, turn)): Path<(String, String)>,
    Json(body): Json<TurnRequest>,
) -> Result<(StatusCode, Json<TurnSummary>), ApiError> {
    let thread_id = parse_thread(&id)?;
    let turn_id = parse_turn(&turn)?;
    crate::service::turns::validate_turn_text(&body.text)?;
    let text = body.text.trim().to_string();
    // Same authorization edge as a turn start: only ids already associated
    // with this thread may ride the correction.
    crate::service::authorize_turn_attachments(&state, thread_id, body.attachment_ids.clone())
        .await?;
    let summary = state
        .turns
        .enqueue_steering(thread_id, turn_id, &text, body.attachment_ids)
        .map_err(|error| match error {
            SteerError::NotFound => {
                ApiError::new(ark_common::ArkErrorCode::NotFound, "turn is not known")
            }
            SteerError::Finished => ApiError::new(
                ark_common::ArkErrorCode::Conflict,
                "turn has already finished and cannot be steered",
            ),
            SteerError::QueueFull => ApiError::new(
                ark_common::ArkErrorCode::Conflict,
                "turn steering queue is full; wait for the next model round",
            ),
        })?;
    Ok((StatusCode::ACCEPTED, Json(summary)))
}

/// `POST /v1/threads/{id}/turns/{turn_id}/interrupt`.
pub async fn interrupt(
    State(state): State<AppState>,
    Path((id, turn)): Path<(String, String)>,
) -> Result<(StatusCode, Json<TurnSummary>), ApiError> {
    let thread_id = parse_thread(&id)?;
    let turn_id = parse_turn(&turn)?;
    // Trip the active turn immediately; do not make user cancellation wait for
    // an unrelated workspace operation that currently owns the lifecycle gate.
    let cancelled = state.turns.cancel_active(thread_id, turn_id);
    if cancelled.is_some() {
        if let Some(registry) = &state.subagents.registry {
            registry.abort_turn_children(thread_id, turn_id);
        }
    }
    let _workspace_guard = state.workspace_gate.lock().await;
    // Suppress only while this is still the newest epoch. A newer explicit turn
    // may have registered while we waited for the gate and must take precedence.
    if state.turns.is_latest_for(thread_id, turn_id) {
        state.continuations.suppress(thread_id);
    }
    cancelled
        .map(|summary| (StatusCode::ACCEPTED, Json(summary)))
        .ok_or_else(|| {
            ApiError::new(
                ark_common::ArkErrorCode::NotFound,
                "active turn is not known",
            )
        })
}

/// `POST /v1/threads/{id}/compact`.
///
/// Transport only: existence checks, checkpoint rebuild and persistence are
/// `service::ensure_checkpoint`'s job; this route declares the intent and keeps
/// the boundary honest about what it did.
pub async fn compact(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let thread_id = parse_thread(&id)?;
    match crate::service::ensure_checkpoint(&state, thread_id).await? {
        crate::service::CompactionOutcome::Created {
            turn_id,
            checkpoint,
        } => Ok(Json(serde_json::json!({
            "thread_id": thread_id,
            "turn_id": turn_id,
            "checkpoint": checkpoint,
        }))),
    }
}

/// Parse a turn id with a validation error instead of a 500.
pub fn parse_turn(raw: &str) -> Result<TurnId, ApiError> {
    raw.parse::<TurnId>().map_err(|err| {
        ApiError::new(
            ark_common::ArkErrorCode::ValidationError,
            format!("`{raw}` is not a valid turn id: {err}"),
        )
    })
}

/// Helper used by tests: the thread id a turn summary belongs to.
pub fn thread_of(summary: &TurnSummary) -> ThreadId {
    summary.thread_id
}

#[cfg(test)]
mod tests {
    use crate::service::turns::spawn_turn;
    use crate::state::{TurnEnd, TurnJob, TurnSource};
    use ark_agent::CancelToken;
    use ark_contract::RuntimeEvent;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use ark_config::{ConfigStore, RuntimeConfig};
    use ark_obs::UsageRecorder;
    use ark_ports::{SessionStore, ToolRegistryPort};
    use ark_store::{FileSessionStore, StoreConfig};
    use axum::extract::{Path, State};
    use axum::http::StatusCode;

    use super::*;

    #[tokio::test]
    async fn queued_request_reuses_accepted_turn_even_after_completion() {
        let dir = test_dir();
        let runner = Arc::new(CountingRunner(AtomicUsize::new(0)));
        let app = state(dir.path(), runner.clone());
        let thread = app.store.create_thread("queued").await.unwrap().thread_id;
        let request = |text: &str| {
            let body = serde_json::from_value(serde_json::json!({
                "text":text,"request_id":"fc4abbc1-d98d-467c-bfc9-cfc827192669"
            }))
            .unwrap();
            start(State(app.clone()), Path(thread.to_string()), Json(body))
        };
        let first = request("work").await.unwrap().1.turn_id;
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while app.turns.active_for(thread).is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let again = request("work").await.unwrap().1.turn_id;
        assert_eq!(again, first);
        assert_eq!(runner.0.load(Ordering::SeqCst), 1);
        assert_eq!(
            request("different").await.unwrap_err().0.code,
            ark_common::ArkErrorCode::ValidationError
        );
    }

    #[tokio::test]
    async fn queued_start_is_not_abandoned_by_a_disconnected_client() {
        let dir = test_dir();
        let runner = Arc::new(CountingRunner(AtomicUsize::new(0)));
        let mut app = state(dir.path(), runner.clone());
        let thread = app
            .store
            .create_thread("New thread")
            .await
            .unwrap()
            .thread_id;
        let gated = crate::api::handlers::test_support::GatedStore::new(Arc::clone(&app.store));
        app.store = gated.clone();
        gated.rename.enable();
        let body = TurnRequest {
            request_id: Some(ark_common::TurnRequestId::new()),
            text: "test request".into(),
            ..Default::default()
        };
        let pending = tokio::spawn(start(
            State(app.clone()),
            Path(thread.to_string()),
            Json(body.clone()),
        ));
        let deadline = std::time::Duration::from_secs(3);
        tokio::time::timeout(deadline, gated.rename.entered.notified())
            .await
            .unwrap();
        let registered = app.turns.active_for(thread).unwrap().turn_id;
        pending.abort();
        let _ = pending.await;
        gated.rename.disable();
        gated.rename.resume();
        let replay = tokio::time::timeout(
            deadline,
            start(State(app.clone()), Path(thread.to_string()), Json(body)),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(replay.1.turn_id, registered);
        tokio::time::timeout(deadline, async {
            while app.turns.active_for(thread).is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(runner.0.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn request_id_rejects_non_uuid_input() {
        let invalid = serde_json::json!({"text":"queue","request_id":"x".repeat(8192)});
        assert!(serde_json::from_value::<TurnRequest>(invalid).is_err());
    }

    struct EmptyTools;

    impl ToolRegistryPort for EmptyTools {
        fn names(&self) -> Vec<String> {
            Vec::new()
        }

        fn schemas(&self) -> Vec<serde_json::Value> {
            Vec::new()
        }

        fn version(&self) -> u64 {
            0
        }
    }

    struct CountingRunner(AtomicUsize);

    #[async_trait::async_trait]
    impl crate::TurnRunner for CountingRunner {
        async fn run_turn(&self, _job: crate::TurnJob) -> ark_common::Result<crate::TurnEnd> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(crate::TurnEnd::Completed)
        }
    }

    /// A fresh random data directory, removed when the guard drops.
    ///
    /// `tempfile` names it uniquely, so parallel tests never share a store
    /// directory (and never contend for the same data lock).
    fn test_dir() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("ark-turn-")
            .tempdir()
            .expect("temp dir is creatable")
    }

    fn state(data_dir: &std::path::Path, runner: Arc<CountingRunner>) -> AppState {
        let sessions =
            Arc::new(FileSessionStore::open(StoreConfig::new(data_dir)).expect("session store"));
        let store: Arc<dyn SessionStore> = sessions;
        AppState::new(
            store,
            Arc::new(EmptyTools),
            Arc::new(ConfigStore::new(RuntimeConfig::default())),
            Arc::new(UsageRecorder::new()),
            runner,
            data_dir.to_path_buf(),
            "test",
        )
    }

    #[tokio::test]
    async fn an_attachment_outside_the_thread_answers_attachment_not_associated() {
        // The boundary deliberately answers 404 instead of "not yours": the
        // code must not become a probe for which attachment ids exist.
        let dir = test_dir();
        let temp = dir.path().to_path_buf();
        let app_state = state(&temp, Arc::new(CountingRunner(AtomicUsize::new(0))));
        let thread = app_state
            .store
            .create_thread("attachments")
            .await
            .expect("thread");

        let error = crate::service::turns::start_turn(
            &app_state,
            thread.thread_id,
            "using an unassociated attachment".to_string(),
            vec![ark_common::AttachmentId::new()],
        )
        .await
        .expect_err("an unassociated attachment must refuse the turn");
        assert_eq!(
            error.code,
            ark_common::ArkErrorCode::AttachmentNotAssociated
        );
        assert_eq!(error.code.http_status(), 404);
        // Refusal happens before registration: the thread stays idle.
        assert!(app_state.turns.active_for(thread.thread_id).is_none());
    }

    /// The path scopes a turn to its thread: a turn id belonging to another
    /// thread must read as not-found, matching steer/child-run ownership checks.
    #[tokio::test]
    async fn a_turn_from_another_thread_is_not_readable_through_this_thread() {
        let dir = test_dir();
        let temp = dir.path().to_path_buf();
        let state = state(&temp, Arc::new(CountingRunner(AtomicUsize::new(0))));
        let owner = state.store.create_thread("owner").await.expect("thread");
        let other = state.store.create_thread("other").await.expect("thread");
        let turn_id = TurnId::new();
        state
            .turns
            .try_register(owner.thread_id, turn_id, CancelToken::new())
            .expect("turn registered on its own thread");

        let same = get(
            State(state.clone()),
            Path((owner.thread_id.to_string(), turn_id.to_string())),
        )
        .await
        .expect("the owning thread can read its turn");
        assert_eq!(thread_of(&same.0), owner.thread_id);

        let error = get(
            State(state),
            Path((other.thread_id.to_string(), turn_id.to_string())),
        )
        .await
        .expect_err("a foreign thread must not read another thread's turn");
        assert_eq!(error.0.code, ark_common::ArkErrorCode::NotFound);
    }

    #[tokio::test]
    async fn manual_compaction_conflicts_with_an_active_turn() {
        let dir = test_dir();
        let state = state(dir.path(), Arc::new(CountingRunner(AtomicUsize::new(0))));
        let thread = state.store.create_thread("compact").await.expect("thread");
        state
            .turns
            .try_register(thread.thread_id, TurnId::new(), CancelToken::new())
            .expect("active turn");

        let error = compact(State(state), Path(thread.thread_id.to_string()))
            .await
            .expect_err("manual compaction must not race a turn");

        assert_eq!(error.0.code, ark_common::ArkErrorCode::Conflict);
    }

    #[tokio::test]
    async fn manual_compaction_persists_a_marked_checkpoint() {
        let dir = test_dir();
        let state = state(dir.path(), Arc::new(CountingRunner(AtomicUsize::new(0))));
        let thread = state.store.create_thread("compact").await.expect("thread");

        let turn_id = TurnId::new();
        let item = ark_contract::ThreadItem::new(turn_id, ark_contract::ItemKind::UserMessage)
            .with_text("keep this request")
            .completed();
        state
            .store
            .append_event(
                thread.thread_id,
                RuntimeEvent::ItemCreated {
                    seq: 0,
                    thread_id: thread.thread_id,
                    turn_id,
                    timestamp: chrono::Utc::now(),
                    item,
                },
            )
            .await
            .unwrap();

        let response = compact(State(state.clone()), Path(thread.thread_id.to_string()))
            .await
            .expect("idle thread compacts");
        assert!(response.0["checkpoint"]
            .as_str()
            .expect("checkpoint text")
            .starts_with("[context checkpoint"));
        let items = state
            .store
            .read_items(thread.thread_id)
            .await
            .expect("items");
        assert!(items.iter().any(|item| item.is_context_checkpoint()));
    }

    #[test]
    fn invalid_turn_ids_are_validation_errors() {
        assert_eq!(
            parse_turn("nope").unwrap_err().0.code,
            ark_common::ArkErrorCode::ValidationError
        );
    }

    #[test]
    fn valid_turn_ids_roundtrip() {
        let id = TurnId::new();
        assert_eq!(parse_turn(&id.to_string()).unwrap(), id);
    }

    #[tokio::test]
    async fn oversized_turn_text_is_rejected_without_starting_a_turn() {
        let dir = test_dir();
        let temp = dir.path().to_path_buf();
        let runner = Arc::new(CountingRunner(AtomicUsize::new(0)));
        let state = state(&temp, Arc::clone(&runner));
        let thread = state.store.create_thread("limit").await.expect("thread");
        let text = "x".repeat(1024 * 1024 + 1);

        let error = start(
            State(state),
            Path(thread.thread_id.to_string()),
            Json(TurnRequest {
                request_id: None,
                text,
                attachment_ids: Vec::new(),
            }),
        )
        .await
        .expect_err("oversized text must be rejected");

        assert_eq!(error.0.code, ark_common::ArkErrorCode::ValidationError);
        assert_eq!(error.0.code.http_status(), StatusCode::BAD_REQUEST.as_u16());
        assert_eq!(runner.0.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn oversized_steer_text_is_rejected_before_queueing() {
        let dir = test_dir();
        let app_state = state(dir.path(), Arc::new(CountingRunner(AtomicUsize::new(0))));
        let thread = app_state.store.create_thread("steer limit").await.unwrap();
        let turn = TurnId::new();
        app_state
            .turns
            .try_register(thread.thread_id, turn, CancelToken::new())
            .expect("register active turn");

        let error = steer(
            State(app_state.clone()),
            Path((thread.thread_id.to_string(), turn.to_string())),
            Json(TurnRequest {
                request_id: None,
                text: "x".repeat(1024 * 1024 + 1),
                attachment_ids: Vec::new(),
            }),
        )
        .await
        .expect_err("oversized steering must be rejected");

        assert_eq!(error.0.code, ark_common::ArkErrorCode::ValidationError);
        assert!(app_state.turns.get(turn).is_some());
    }

    #[tokio::test]
    async fn late_interrupt_suppresses_a_pending_continuation() {
        let dir = test_dir();
        let temp = dir.path().to_path_buf();
        let runner = Arc::new(CountingRunner(AtomicUsize::new(0)));
        let state = state(&temp, runner);
        let thread = state.store.create_thread("parent").await.expect("thread");
        let turn = TurnId::new();
        state
            .turns
            .try_register(thread.thread_id, turn, CancelToken::new())
            .expect("turn registered");
        state.turns.finish(turn, &TurnEnd::Completed);
        state
            .continuations
            .try_schedule(thread.thread_id)
            .expect("pending continuation");

        let error = interrupt(
            State(state.clone()),
            Path((thread.thread_id.to_string(), turn.to_string())),
        )
        .await
        .expect_err("the target turn already ended");

        assert_eq!(error.0.code, ark_common::ArkErrorCode::NotFound);
        assert!(state.continuations.try_schedule(thread.thread_id).is_none());
    }

    #[tokio::test]
    async fn stale_interrupt_does_not_suppress_a_newer_turn_epoch() {
        let dir = test_dir();
        let temp = dir.path().to_path_buf();
        let runner = Arc::new(CountingRunner(AtomicUsize::new(0)));
        let state = state(&temp, runner);
        let thread = state.store.create_thread("parent").await.expect("thread");
        let stale = TurnId::new();
        state
            .turns
            .try_register(thread.thread_id, stale, CancelToken::new())
            .expect("first turn registered");
        state.turns.finish(stale, &TurnEnd::Completed);
        let current = TurnId::new();
        state
            .turns
            .try_register(thread.thread_id, current, CancelToken::new())
            .expect("newer turn registered");
        state.turns.finish(current, &TurnEnd::Completed);

        let error = interrupt(
            State(state.clone()),
            Path((thread.thread_id.to_string(), stale.to_string())),
        )
        .await
        .expect_err("the stale target already ended");

        assert_eq!(error.0.code, ark_common::ArkErrorCode::NotFound);
        assert!(state.continuations.try_schedule(thread.thread_id).is_some());
    }

    // ---- continuation lifecycle completeness (D1: a started turn always closes) ----

    /// How the fake worker behaves, i.e. which reactor path it stands in for.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Worker {
        /// The runner fails before the reactor journals `turn_started` — the
        /// model-client or provider-resolution failure path.
        FailBeforeStart,
        /// The reactor journals `turn_started`, then completes normally.
        ReactorCompleted,
    }

    struct LifecycleRunner {
        store: Arc<FileSessionStore>,
        worker: Worker,
    }

    #[async_trait::async_trait]
    impl crate::TurnRunner for LifecycleRunner {
        async fn run_turn(&self, job: crate::TurnJob) -> ark_common::Result<crate::TurnEnd> {
            if self.worker == Worker::FailBeforeStart {
                return Err(ark_common::ArkError::model(
                    "gateway 503 no healthy account",
                ));
            }
            let events = ark_agent::TurnEvents::new(job.thread_id, job.turn_id);
            self.store
                .append_event(job.thread_id, events.turn_started())
                .await?;
            self.store
                .append_event(job.thread_id, events.turn_completed())
                .await?;
            Ok(crate::TurnEnd::Completed)
        }
    }

    /// Count the `turn_started` and terminal records for one turn.
    fn lifecycle_counts(events: &[RuntimeEvent], turn: TurnId) -> (usize, usize) {
        let mut started = 0;
        let mut closed = 0;
        for event in events {
            match event {
                RuntimeEvent::TurnStarted { turn_id, .. } if *turn_id == turn => started += 1,
                RuntimeEvent::TurnCompleted { turn_id, .. }
                | RuntimeEvent::TurnFailed { turn_id, .. }
                | RuntimeEvent::TurnAborted { turn_id, .. }
                    if *turn_id == turn =>
                {
                    closed += 1
                }
                _ => {}
            }
        }
        (started, closed)
    }

    /// Start one auto-continuation turn and wait for its supervisor to settle it.
    async fn run_auto_turn(state: &AppState, thread: ThreadId) -> TurnId {
        let turn = TurnId::new();
        let cancel = CancelToken::new();
        let registration = state
            .turns
            .try_register(thread, turn, cancel.clone())
            .expect("idle thread accepts the continuation");
        spawn_turn(
            state.clone(),
            TurnJob {
                thread_id: thread,
                turn_id: turn,
                source: TurnSource::AutoContinuation,
                cancel,
                steering: registration.steering,
                notice: registration.notice,
                input_open: registration.input_open,
                attachment_ids: Vec::new(),
            },
        );
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while state
                .turns
                .get(turn)
                .is_none_or(|summary| summary.ended_at.is_none())
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the supervisor settles the turn");
        turn
    }

    async fn lifecycle_state(data_dir: &std::path::Path, worker: Worker) -> (AppState, ThreadId) {
        let sessions =
            Arc::new(FileSessionStore::open(StoreConfig::new(data_dir)).expect("session store"));
        let store: Arc<dyn SessionStore> = sessions.clone();
        let state = AppState::new(
            store,
            Arc::new(EmptyTools),
            Arc::new(ConfigStore::new(RuntimeConfig::default())),
            Arc::new(UsageRecorder::new()),
            Arc::new(LifecycleRunner {
                store: sessions,
                worker,
            }),
            data_dir.to_path_buf(),
            "test",
        );
        let thread = state.store.create_thread("parent").await.expect("thread");
        (state, thread.thread_id)
    }

    #[tokio::test]
    async fn model_failed_continuation_still_records_started_and_failed() {
        let dir = test_dir();
        let temp = dir.path().to_path_buf();
        let (state, thread) = lifecycle_state(&temp, Worker::FailBeforeStart).await;

        // Two consecutive model failures: the circuit breaker's input, and two
        // continuation turns that must each be auditable in the parent log.
        let first = run_auto_turn(&state, thread).await;
        let second = run_auto_turn(&state, thread).await;

        let events = state
            .store
            .replay_interaction_events(thread)
            .await
            .expect("interaction log");
        for turn in [first, second] {
            assert_eq!(
                lifecycle_counts(&events, turn),
                (1, 1),
                "every started continuation turn needs exactly one start and one terminal record"
            );
        }
        assert!(
            events.iter().any(|event| matches!(
                event,
                RuntimeEvent::TurnStarted {
                    turn_id,
                    auto_continuation: true,
                    ..
                } if *turn_id == first
            )),
            "the synthesized start must keep the automatic-continuation marker"
        );
        let failure = events
            .iter()
            .find_map(|event| match event {
                RuntimeEvent::TurnFailed {
                    turn_id,
                    message,
                    model_request_failed,
                    ..
                } if *turn_id == first => Some((message.clone(), *model_request_failed)),
                _ => None,
            })
            .expect("the failed continuation has a terminal record");
        assert!(
            failure.0.contains("gateway 503"),
            "turn_failed keeps a readable reason: {}",
            failure.0
        );
        assert!(failure.1, "the breaker needs model_request_failed");
        assert_eq!(
            ark_agent::consecutive_auto_model_request_failures(&events),
            2,
            "the breaker counts both failures from the durable log"
        );
    }

    #[tokio::test]
    async fn completed_continuation_records_started_and_completed_once() {
        let dir = test_dir();
        let temp = dir.path().to_path_buf();
        let (mut state, thread) = lifecycle_state(&temp, Worker::ReactorCompleted).await;
        let store = crate::api::handlers::test_support::GatedStore::new(Arc::clone(&state.store));
        state.store = store.clone();

        let turn = run_auto_turn(&state, thread).await;
        assert_eq!(
            store.interaction_calls(),
            1,
            "a closed turn needs only one replay"
        );

        // A late supervisor close must not append a second terminal record for a
        // turn the reactor already closed.
        state
            .record_turn_terminal(
                thread,
                turn,
                true,
                &TurnEnd::Failed {
                    message: "late duplicate".into(),
                    model_request_failed: false,
                },
            )
            .await
            .expect("idempotent terminal close");

        let events = state
            .store
            .replay_interaction_events(thread)
            .await
            .expect("interaction log");
        assert_eq!(
            lifecycle_counts(&events, turn),
            (1, 1),
            "the supervisor must not duplicate a lifecycle the reactor already wrote"
        );
    }

    struct RecordingRegistry {
        records: Vec<ark_ports::ChildRunRecord>,
        aborted: std::sync::Mutex<Vec<ark_common::ChildId>>,
    }

    #[async_trait::async_trait]
    impl ark_ports::SubagentRegistry for RecordingRegistry {
        fn list(&self, parent: Option<ark_common::ThreadId>) -> Vec<ark_ports::ChildRunRecord> {
            self.records
                .iter()
                .filter(|record| parent.is_none_or(|id| record.parent_thread_id == id))
                .cloned()
                .collect()
        }

        fn get(&self, child: ark_common::ChildId) -> Option<ark_ports::ChildRunRecord> {
            self.records
                .iter()
                .find(|record| record.child_id == child)
                .cloned()
        }

        fn abort(&self, child: ark_common::ChildId) -> bool {
            self.aborted.lock().unwrap().push(child);
            true
        }

        fn steer(&self, _child: ark_common::ChildId, _text: &str) -> bool {
            false
        }

        async fn destroy_child(
            &self,
            _parent: ark_common::ThreadId,
            _child: ark_common::ChildId,
        ) -> ark_common::Result<bool> {
            Ok(false)
        }

        fn active_count(&self) -> u32 {
            self.records
                .iter()
                .filter(|record| record.is_active())
                .count() as u32
        }

        fn is_enabled(&self) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn interrupt_aborts_only_children_started_by_that_turn() {
        let dir = test_dir();
        let mut state = state(dir.path(), Arc::new(CountingRunner(AtomicUsize::new(0))));
        let thread = state.store.create_thread("children").await.expect("thread");
        let current = TurnId::new();
        let earlier = TurnId::new();
        state
            .turns
            .try_register(thread.thread_id, current, CancelToken::new())
            .expect("register current turn");
        let current_child = ark_common::ChildId::new();
        let earlier_child = ark_common::ChildId::new();
        let registry = Arc::new(RecordingRegistry {
            records: vec![
                ark_ports::ChildRunRecord::queued(
                    current_child,
                    thread.thread_id,
                    current,
                    "current",
                    chrono::Utc::now(),
                ),
                ark_ports::ChildRunRecord::queued(
                    earlier_child,
                    thread.thread_id,
                    earlier,
                    "earlier",
                    chrono::Utc::now(),
                ),
            ],
            aborted: std::sync::Mutex::new(Vec::new()),
        });
        state.subagents.registry = Some(registry.clone());
        let _ = interrupt(
            State(state.clone()),
            Path((thread.thread_id.to_string(), current.to_string())),
        )
        .await
        .expect("interrupt");
        let aborted = registry.aborted.lock().unwrap().clone();
        assert_eq!(aborted, vec![current_child]);
        assert!(
            !aborted.contains(&earlier_child),
            "children from earlier turns must keep running"
        );
    }

    #[tokio::test]
    async fn interrupting_a_finished_turn_leaves_its_children_running() {
        let dir = test_dir();
        let mut state = state(dir.path(), Arc::new(CountingRunner(AtomicUsize::new(0))));
        let thread = state
            .store
            .create_thread("finished")
            .await
            .unwrap()
            .thread_id;
        let turn = TurnId::new();
        state
            .turns
            .try_register(thread, turn, CancelToken::new())
            .unwrap();
        state.turns.finish(turn, &crate::TurnEnd::Completed);
        let child = ark_common::ChildId::new();
        let registry = Arc::new(RecordingRegistry {
            records: vec![ark_ports::ChildRunRecord::queued(
                child,
                thread,
                turn,
                "still queued",
                chrono::Utc::now(),
            )],
            aborted: std::sync::Mutex::new(Vec::new()),
        });
        state.subagents.registry = Some(registry.clone());
        let result = interrupt(
            State(state.clone()),
            Path((thread.to_string(), turn.to_string())),
        )
        .await;
        let err = result.expect_err("stale turn");
        assert_eq!(err.0.code, ark_common::ArkErrorCode::NotFound);
        assert_eq!(
            registry.aborted.lock().unwrap().len(),
            0,
            "404 triggered abort"
        );
    }
}
