//! The turn-level hook seams are asserted here because both registration
//! paths (explicit input and auto-continuation) share them: the pre-start
/// decision and the supervisor's terminal observation.
use super::*;
use ark_config::{ConfigStore, RuntimeConfig};
use ark_obs::UsageRecorder;
use ark_ports::{SessionStore, ToolRegistryPort};
use ark_store::{FileSessionStore, StoreConfig};
use std::sync::Mutex;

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

struct ImmediateRunner;

#[async_trait::async_trait]
impl crate::TurnRunner for ImmediateRunner {
    async fn run_turn(&self, _job: crate::TurnJob) -> ark_common::Result<crate::TurnEnd> {
        Ok(crate::TurnEnd::Completed)
    }
}

/// Records every hook call; optionally denies the pre-start.
struct RecordingBroker {
    deny_pre_start: bool,
    events: Mutex<Vec<String>>,
    end_entered: Option<Arc<tokio::sync::Notify>>,
    end_release: Option<Arc<tokio::sync::Notify>>,
}

impl RecordingBroker {
    fn new(deny_pre_start: bool) -> Arc<Self> {
        Arc::new(Self {
            deny_pre_start,
            events: Mutex::new(Vec::new()),
            end_entered: None,
            end_release: None,
        })
    }

    fn blocking() -> (
        Arc<Self>,
        Arc<tokio::sync::Notify>,
        Arc<tokio::sync::Notify>,
    ) {
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        (
            Arc::new(Self {
                deny_pre_start: false,
                events: Mutex::new(Vec::new()),
                end_entered: Some(Arc::clone(&entered)),
                end_release: Some(Arc::clone(&release)),
            }),
            entered,
            release,
        )
    }

    fn events(&self) -> Vec<String> {
        self.events.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl ark_ports::HookBroker for RecordingBroker {
    async fn on_turn_pre_start(
        &self,
        _scope: ark_ports::HookScope<'_>,
        source: &str,
    ) -> ark_common::Result<()> {
        self.events
            .lock()
            .unwrap()
            .push(format!("pre_start:{source}"));
        if self.deny_pre_start {
            return Err(ark_common::ArkError::validation("hook refused the turn"));
        }
        Ok(())
    }

    async fn on_model_request(
        &self,
        _scope: ark_ports::HookScope<'_>,
        _request: &ark_ports::ModelRequest,
    ) -> ark_common::Result<ark_ports::ModelRequestTuning> {
        Ok(ark_ports::ModelRequestTuning::default())
    }

    async fn on_tool_pre_call(
        &self,
        _scope: ark_ports::HookScope<'_>,
        _tool: &str,
        _args_head: &str,
        _args_truncated: bool,
    ) -> ark_common::Result<ark_ports::ToolPreCallVerdict> {
        Ok(ark_ports::ToolPreCallVerdict::Allow)
    }

    async fn observe_turn_end(
        &self,
        _scope: ark_ports::HookScope<'_>,
        outcome: &ark_ports::TurnOutcomeFact,
    ) {
        self.events
            .lock()
            .unwrap()
            .push(format!("turn_end:{outcome:?}"));
        if let Some(entered) = &self.end_entered {
            entered.notify_one();
        }
        if let Some(release) = &self.end_release {
            release.notified().await;
        }
    }

    async fn observe_llm_call(
        &self,
        _scope: ark_ports::HookScope<'_>,
        _fact: &ark_ports::LlmCallFact<'_>,
    ) {
    }
}

fn state_with(data_dir: &std::path::Path, broker: Arc<RecordingBroker>) -> AppState {
    let sessions =
        Arc::new(FileSessionStore::open(StoreConfig::new(data_dir)).expect("session store"));
    state_with_store(sessions, broker, data_dir)
}

fn state_with_store(
    store: Arc<dyn SessionStore>,
    broker: Arc<RecordingBroker>,
    data_dir: &std::path::Path,
) -> AppState {
    AppState::new(
        store,
        Arc::new(EmptyTools),
        Arc::new(ConfigStore::new(RuntimeConfig::default())),
        Arc::new(UsageRecorder::new()),
        Arc::new(ImmediateRunner),
        data_dir.to_path_buf(),
        "test",
    )
    .with_hooks(broker)
}

#[tokio::test]
async fn a_denied_pre_start_registers_no_turn() {
    let dir = tempfile::Builder::new()
        .prefix("ark-hook-deny-")
        .tempdir()
        .expect("temp dir");
    let broker = RecordingBroker::new(true);
    let state = state_with(dir.path(), Arc::clone(&broker));
    let thread = state.store.create_thread("t").await.expect("thread");

    let err = start_turn_as(
        &state,
        thread.thread_id,
        TurnSource::User("hello".to_string()),
        "hello".to_string(),
        Vec::new(),
    )
    .await
    .expect_err("the hook denial must refuse the turn");
    assert!(err.message.contains("hook refused"));
    assert!(
        state.turns.active_for(thread.thread_id).is_none(),
        "a denied turn must leave nothing registered"
    );
    assert_eq!(broker.events(), vec!["pre_start:user".to_string()]);
}

/// The existence check now runs after the registry decision, so a refused
/// start must hand its slot back: an unknown thread answers 404 and leaves
/// no registration (and no epoch marker) behind.
#[tokio::test]
async fn a_turn_for_a_missing_thread_leaves_no_registration_behind() {
    let dir = tempfile::tempdir().expect("temp dir");
    let state = state_with(dir.path(), RecordingBroker::new(false));
    let ghost = ark_common::ThreadId::new();

    let error = start_turn_as(
        &state,
        ghost,
        TurnSource::User("hello".to_string()),
        "hello".to_string(),
        Vec::new(),
    )
    .await
    .expect_err("an unknown thread must refuse the turn");

    assert_eq!(error.code, ark_common::ArkErrorCode::NotFound);
    assert!(state.turns.active_for(ghost).is_none());
    assert_eq!(state.turns.latest_for(ghost), None);
    assert!(
        state
            .turns
            .try_register(ghost, TurnId::new(), CancelToken::new())
            .is_some(),
        "the released slot must not answer 409 to the next start"
    );
}

/// Registration wins the gate before the delete commit can, so the delete
/// refuses; when the delete commits first, the late registration must see
/// the missing thread and give its slot back instead of spawning a worker
/// that would append into a directory without `thread.json`.
#[tokio::test]
async fn a_turn_registering_after_a_delete_commit_refuses_and_frees_its_slot() {
    let dir = tempfile::tempdir().expect("temp dir");
    let sessions =
        Arc::new(FileSessionStore::open(StoreConfig::new(dir.path())).expect("session store"));
    let gated = crate::api::handlers::test_support::GatedStore::new(
        sessions.clone() as Arc<dyn SessionStore>
    );
    let state = state_with_store(gated.clone(), RecordingBroker::new(false), dir.path());
    let thread = state.store.create_thread("doomed").await.expect("thread");
    gated.delete.enable();
    let entered = gated.delete.entered.notified();
    let delete_state = state.clone();
    let thread_id = thread.thread_id;
    let delete_task = tokio::spawn(async move {
        crate::service::threads::delete_settled(&delete_state, thread_id, None, None).await
    });
    tokio::time::timeout(std::time::Duration::from_secs(1), entered)
        .await
        .expect("the delete reaches its commit");

    let turn_state = state.clone();
    let turn_task = tokio::spawn(async move {
        start_turn_as(
            &turn_state,
            thread_id,
            TurnSource::User("too late".to_string()),
            "too late".to_string(),
            Vec::new(),
        )
        .await
    });
    gated.delete.resume();
    delete_task
        .await
        .expect("delete task")
        .expect("the delete commits");
    let error = turn_task
        .await
        .expect("turn task")
        .expect_err("a turn must not start on a deleted thread");

    assert_eq!(error.code, ark_common::ArkErrorCode::NotFound);
    assert!(state.turns.active_for(thread_id).is_none());
    assert_eq!(state.turns.latest_for(thread_id), None);
}

#[tokio::test]
async fn shutdown_rejects_a_new_turn_without_registering_it() {
    let dir = tempfile::tempdir().expect("temp dir");
    let state = state_with(dir.path(), RecordingBroker::new(false));
    let thread = state.store.create_thread("t").await.expect("thread");
    state.begin_shutdown();

    let error = start_turn_as(
        &state,
        thread.thread_id,
        TurnSource::User("hello".to_string()),
        "hello".to_string(),
        Vec::new(),
    )
    .await
    .expect_err("shutdown must reject a late turn");

    assert_eq!(error.code, ark_common::ArkErrorCode::RuntimeUnavailable);
    assert!(state.turns.active_for(thread.thread_id).is_none());
    assert!(state
        .turns
        .try_register(thread.thread_id, TurnId::new(), CancelToken::new())
        .is_none());
}

#[tokio::test]
async fn the_terminal_hook_finishes_before_the_turn_slot_is_released() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (broker, entered, release) = RecordingBroker::blocking();
    let state = state_with(dir.path(), Arc::clone(&broker));
    let thread = state.store.create_thread("t").await.expect("thread");
    let first = start_turn_as(
        &state,
        thread.thread_id,
        TurnSource::User("first".to_string()),
        "first".to_string(),
        Vec::new(),
    )
    .await
    .expect("the first turn starts");
    tokio::time::timeout(std::time::Duration::from_secs(1), entered.notified())
        .await
        .expect("the terminal hook starts");

    let second = start_turn_as(
        &state,
        thread.thread_id,
        TurnSource::User("second".to_string()),
        "second".to_string(),
        Vec::new(),
    )
    .await;
    release.notify_waiters();

    let error = second.expect_err("the first turn must still own its slot");
    assert_eq!(error.code, ark_common::ArkErrorCode::Conflict);
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while state
            .turns
            .get(first.turn_id)
            .is_none_or(|slot| slot.ended_at.is_none())
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the first turn settles after its terminal hook");
}

#[tokio::test]
async fn a_completed_runner_without_journal_events_gets_a_synthetic_lifecycle() {
    let dir = tempfile::tempdir().expect("temp dir");
    let state = state_with(dir.path(), RecordingBroker::new(false));
    let thread = state.store.create_thread("t").await.expect("thread");
    let summary = start_turn_as(
        &state,
        thread.thread_id,
        TurnSource::User("hello".to_string()),
        "hello".to_string(),
        Vec::new(),
    )
    .await
    .expect("the turn starts");
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while state
            .turns
            .get(summary.turn_id)
            .is_none_or(|slot| slot.ended_at.is_none())
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the supervisor settles the turn");

    let events = state
        .store
        .replay_interaction_events(thread.thread_id)
        .await
        .expect("lifecycle events");
    assert!(events.iter().any(|event| matches!(
        event,
        ark_contract::RuntimeEvent::TurnStarted { turn_id, .. } if *turn_id == summary.turn_id
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ark_contract::RuntimeEvent::TurnCompleted { turn_id, .. } if *turn_id == summary.turn_id
    )));
}

#[tokio::test]
async fn an_allowed_turn_reports_its_outcome_to_the_supervisor_hook() {
    let dir = tempfile::Builder::new()
        .prefix("ark-hook-observe-")
        .tempdir()
        .expect("temp dir");
    let broker = RecordingBroker::new(false);
    let state = state_with(dir.path(), Arc::clone(&broker));
    let thread = state.store.create_thread("t").await.expect("thread");

    let summary = start_turn_as(
        &state,
        thread.thread_id,
        TurnSource::User("hello".to_string()),
        "hello".to_string(),
        Vec::new(),
    )
    .await
    .expect("the hook allows the turn");
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while state
            .turns
            .get(summary.turn_id)
            .is_none_or(|slot| slot.ended_at.is_none())
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the supervisor settles the turn");

    assert_eq!(
        broker.events(),
        vec![
            "pre_start:user".to_string(),
            "turn_end:Completed".to_string(),
        ]
    );
}

#[tokio::test]
async fn failed_terminal_persistence_releases_the_slot_and_leaves_the_log_unsettled() {
    let dir = tempfile::tempdir().expect("temp dir");
    let sessions =
        Arc::new(FileSessionStore::open(StoreConfig::new(dir.path())).expect("session store"));
    let gated = crate::api::handlers::test_support::GatedStore::new(
        sessions.clone() as Arc<dyn SessionStore>
    );
    // The synthesized TurnStarted succeeds; its compensating terminal fails.
    gated.fail_append_at(2);
    let state = state_with_store(gated.clone(), RecordingBroker::new(false), dir.path());
    let thread = state.store.create_thread("t").await.expect("thread");
    let summary = start_turn_as(
        &state,
        thread.thread_id,
        TurnSource::User("hello".to_string()),
        "hello".to_string(),
        Vec::new(),
    )
    .await
    .expect("turn starts");
    tokio::time::timeout(
        std::time::Duration::from_secs(1),
        gated.append_failed.notified(),
    )
    .await
    .expect("terminal persistence is attempted");
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while state.turns.active_for(thread.thread_id).is_some() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("a returned worker must not wedge the thread");

    assert_eq!(
        state.turns_completed(),
        0,
        "an unpersisted close must not count as a completed turn"
    );
    let events = sessions
        .replay_interaction_events(thread.thread_id)
        .await
        .expect("persisted start");
    assert!(events.iter().any(|event| {
        matches!(event, ark_contract::RuntimeEvent::TurnStarted { turn_id, .. }
                if *turn_id == summary.turn_id)
    }));
    assert!(!events.iter().any(|event| {
        matches!(event, ark_contract::RuntimeEvent::TurnCompleted { turn_id, .. }
                if *turn_id == summary.turn_id)
    }));
}

/// The first user turn names a still-placeholder thread **before** the
/// worker runs: when the runner observes the turn, the title is already
/// durable and the rename event is already in the log ahead of the turn's
/// own events. A user-renamed thread keeps its name.
#[tokio::test]
async fn the_first_user_turn_renames_the_thread_before_the_worker_runs() {
    let dir = tempfile::Builder::new()
        .prefix("ark-turn-name-")
        .tempdir()
        .expect("temp dir");
    let state = state_with(dir.path(), RecordingBroker::new(false));
    let thread = state.store.create_thread("新会话").await.expect("thread");

    start_turn_as(
        &state,
        thread.thread_id,
        TurnSource::User("帮我评审这段   Rust 代码".to_string()),
        "帮我评审这段   Rust 代码".to_string(),
        Vec::new(),
    )
    .await
    .expect("the turn starts");

    // The runner is immediate, so by the time `start_turn_as` returns the
    // worker has run: a title that arrives earlier must already be here.
    let renamed = state
        .store
        .get_thread(thread.thread_id)
        .await
        .expect("thread");
    assert_eq!(renamed.title, "帮我评审这段 Rust 代码");
    let events = state
        .store
        .replay_events(thread.thread_id, 0)
        .await
        .expect("events");
    assert!(matches!(
        events.first().expect("the first event"),
        ark_contract::RuntimeEvent::ThreadUpdated { title, .. }
            if title == "帮我评审这段 Rust 代码"
    ));

    // A thread the user renamed keeps its title across further turns.
    state
        .store
        .rename_thread(thread.thread_id, "我的名字")
        .await
        .expect("rename");
    start_turn_as(
        &state,
        thread.thread_id,
        TurnSource::User("再来一轮".to_string()),
        "再来一轮".to_string(),
        Vec::new(),
    )
    .await
    .expect("the second turn starts");
    assert_eq!(
        state
            .store
            .get_thread(thread.thread_id)
            .await
            .expect("thread")
            .title,
        "我的名字"
    );
}

async fn wait_until_settled(state: &AppState, turn: ark_common::TurnId) {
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
    .expect("turn settles");
}

fn state_with_runner(data_dir: &std::path::Path, runner: Arc<dyn crate::TurnRunner>) -> AppState {
    let sessions =
        Arc::new(FileSessionStore::open(StoreConfig::new(data_dir)).expect("session store"));
    AppState::new(
        sessions,
        Arc::new(EmptyTools),
        Arc::new(ConfigStore::new(RuntimeConfig::default())),
        Arc::new(UsageRecorder::new()),
        runner,
        data_dir.to_path_buf(),
        "test",
    )
}

struct FailingRunner;

#[async_trait::async_trait]
impl crate::TurnRunner for FailingRunner {
    async fn run_turn(&self, _job: crate::TurnJob) -> ark_common::Result<crate::TurnEnd> {
        Err(ark_common::ArkError::new(
            ark_common::ArkErrorCode::RuntimeUnavailable,
            "prepare failed",
        ))
    }
}

struct HoldingRunner {
    started: Arc<tokio::sync::Notify>,
}

#[async_trait::async_trait]
impl crate::TurnRunner for HoldingRunner {
    async fn run_turn(&self, job: crate::TurnJob) -> ark_common::Result<crate::TurnEnd> {
        self.started.notify_one();
        job.cancel.cancelled().await;
        Ok(crate::TurnEnd::Aborted("user interrupt".into()))
    }
}

struct DrainThenCompleteRunner {
    started: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

#[async_trait::async_trait]
impl crate::TurnRunner for DrainThenCompleteRunner {
    async fn run_turn(&self, job: crate::TurnJob) -> ark_common::Result<crate::TurnEnd> {
        self.started.notify_one();
        self.release.notified().await;
        let _ = job.steering.drain();
        Ok(crate::TurnEnd::Completed)
    }
}

struct JournalingRunner;

#[async_trait::async_trait]
impl crate::TurnRunner for JournalingRunner {
    async fn run_turn(&self, _job: crate::TurnJob) -> ark_common::Result<crate::TurnEnd> {
        Ok(crate::TurnEnd::Completed)
    }
}

struct ClosingInputRunner {
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

#[async_trait::async_trait]
impl crate::TurnRunner for ClosingInputRunner {
    async fn run_turn(&self, job: crate::TurnJob) -> ark_common::Result<crate::TurnEnd> {
        job.input_open
            .store(false, std::sync::atomic::Ordering::SeqCst);
        self.entered.notify_one();
        self.release.notified().await;
        Ok(crate::TurnEnd::Completed)
    }
}

#[tokio::test]
async fn steer_after_the_reactor_returns_is_conflict() {
    let dir = tempfile::tempdir().expect("temp dir");
    let state = state_with_runner(dir.path(), Arc::new(ImmediateRunner));
    let thread = state.store.create_thread("steer").await.expect("thread");
    let summary = start_turn(&state, thread.thread_id, "hello".into(), Vec::new())
        .await
        .expect("start");
    wait_until_settled(&state, summary.turn_id).await;
    let err = state
        .turns
        .enqueue_steering(thread.thread_id, summary.turn_id, "late", Vec::new())
        .expect_err("a finished turn must refuse steer");
    assert_eq!(err, crate::state::SteerError::Finished);
}

#[tokio::test]
async fn abort_persists_unconsumed_steer_as_undelivered_notice() {
    let dir = tempfile::tempdir().expect("temp dir");
    let started = Arc::new(tokio::sync::Notify::new());
    let state = state_with_runner(
        dir.path(),
        Arc::new(HoldingRunner {
            started: Arc::clone(&started),
        }),
    );
    let thread = state.store.create_thread("abort").await.expect("thread");
    let summary = start_turn(&state, thread.thread_id, "hello".into(), Vec::new())
        .await
        .expect("start");
    started.notified().await;
    state
        .turns
        .enqueue_steering(thread.thread_id, summary.turn_id, "keep going", Vec::new())
        .expect("steer accepted");
    state
        .turns
        .cancel_active(thread.thread_id, summary.turn_id)
        .expect("cancel");
    wait_until_settled(&state, summary.turn_id).await;
    let items = state
        .store
        .read_items(thread.thread_id)
        .await
        .expect("items");
    let notice = items
        .iter()
        .find(|item| item.kind == ark_contract::ItemKind::Notice)
        .expect("undelivered notice");
    assert_eq!(
        notice.marker,
        Some(ark_contract::ItemMarker::UndeliveredSteering)
    );
    assert_eq!(notice.text.as_deref(), Some("keep going"));
    let events = state
        .store
        .replay_events(thread.thread_id, 0)
        .await
        .expect("events");
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, ark_contract::RuntimeEvent::TurnSteered { .. })),
        "cancel must not claim the model saw the steer"
    );
}

#[tokio::test]
async fn completed_rescue_does_not_repeat_a_consumed_steer() {
    let dir = tempfile::tempdir().expect("temp dir");
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let state = state_with_runner(
        dir.path(),
        Arc::new(DrainThenCompleteRunner {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
        }),
    );
    let thread = state.store.create_thread("rescue").await.expect("thread");
    let summary = start_turn(&state, thread.thread_id, "hello".into(), Vec::new())
        .await
        .expect("start");
    started.notified().await;
    state
        .turns
        .enqueue_steering(
            thread.thread_id,
            summary.turn_id,
            "already seen",
            Vec::new(),
        )
        .expect("steer accepted");
    release.notify_one();
    wait_until_settled(&state, summary.turn_id).await;
    let items = state
        .store
        .read_items(thread.thread_id)
        .await
        .expect("items");
    assert!(
        items
            .iter()
            .all(|item| { item.marker != Some(ark_contract::ItemMarker::UndeliveredSteering) }),
        "a consumed steer must not be rewritten as a notice"
    );
}

#[tokio::test]
async fn prepare_failure_journals_start_then_user_then_failed() {
    let dir = tempfile::tempdir().expect("temp dir");
    let state = state_with_runner(dir.path(), Arc::new(FailingRunner));
    let thread = state.store.create_thread("d4").await.expect("thread");
    let attachment = ark_common::AttachmentId::new();
    let turn = ark_common::TurnId::new();
    let cancel = ark_agent::CancelToken::new();
    let registration = state
        .turns
        .try_register(thread.thread_id, turn, cancel.clone())
        .expect("register");
    spawn_turn(
        state.clone(),
        TurnJob {
            thread_id: thread.thread_id,
            turn_id: turn,
            source: TurnSource::User("keep the draft".into()),
            cancel,
            steering: registration.steering,
            notice: registration.notice,
            input_open: registration.input_open,
            attachment_ids: vec![attachment],
        },
    );
    wait_until_settled(&state, turn).await;
    let events = state
        .store
        .replay_events(thread.thread_id, 0)
        .await
        .expect("events");
    let kinds: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            ark_contract::RuntimeEvent::TurnStarted { turn_id, .. } if *turn_id == turn => {
                Some("start")
            }
            ark_contract::RuntimeEvent::ItemCreated { item, .. }
                if item.turn_id == turn && item.kind == ark_contract::ItemKind::UserMessage =>
            {
                Some("user")
            }
            ark_contract::RuntimeEvent::TurnFailed { turn_id, .. } if *turn_id == turn => {
                Some("failed")
            }
            _ => None,
        })
        .collect();
    assert_eq!(kinds, vec!["start", "user", "failed"]);
    let items = state
        .store
        .read_items(thread.thread_id)
        .await
        .expect("items");
    let user = items
        .iter()
        .find(|item| item.kind == ark_contract::ItemKind::UserMessage)
        .expect("compensated user");
    assert_eq!(user.text.as_deref(), Some("keep the draft"));
    let outcomes = user.attachments.as_ref().expect("attachment outcomes");
    assert_eq!(outcomes.len(), 1);
    assert_eq!(outcomes[0].attachment_id, attachment);
    assert_eq!(
        outcomes[0].delivered,
        ark_contract::TurnAttachmentDelivery::Unavailable
    );
}

#[tokio::test]
async fn a_normal_turn_does_not_duplicate_the_user_message() {
    let dir = tempfile::tempdir().expect("temp dir");
    let state = state_with_runner(dir.path(), Arc::new(JournalingRunner));
    let thread = state.store.create_thread("normal").await.expect("thread");
    let turn = ark_common::TurnId::new();
    let cancel = ark_agent::CancelToken::new();
    let registration = state
        .turns
        .try_register(thread.thread_id, turn, cancel.clone())
        .expect("register");
    state
        .store
        .append_event(
            thread.thread_id,
            ark_contract::RuntimeEvent::TurnStarted {
                seq: 0,
                thread_id: thread.thread_id,
                turn_id: turn,
                timestamp: chrono::Utc::now(),
                auto_continuation: false,
                auto_recovery: 0,
                attachment_ids: Vec::new(),
                attachment_outcomes: Vec::new(),
            },
        )
        .await
        .expect("start");
    state
        .store
        .append_event(
            thread.thread_id,
            ark_contract::RuntimeEvent::ItemCreated {
                seq: 0,
                thread_id: thread.thread_id,
                turn_id: turn,
                timestamp: chrono::Utc::now(),
                item: ark_contract::ThreadItem::new(turn, ark_contract::ItemKind::UserMessage)
                    .with_text("hello")
                    .completed(),
            },
        )
        .await
        .expect("user");
    spawn_turn(
        state.clone(),
        TurnJob {
            thread_id: thread.thread_id,
            turn_id: turn,
            source: TurnSource::User("hello".into()),
            cancel,
            steering: registration.steering,
            notice: registration.notice,
            input_open: registration.input_open,
            attachment_ids: Vec::new(),
        },
    );
    wait_until_settled(&state, turn).await;
    let items = state
        .store
        .read_items(thread.thread_id)
        .await
        .expect("items");
    assert_eq!(
        items
            .iter()
            .filter(|item| item.kind == ark_contract::ItemKind::UserMessage)
            .count(),
        1
    );
}

#[tokio::test]
async fn auto_continuation_does_not_compensate_a_user_message() {
    let dir = tempfile::tempdir().expect("temp dir");
    let state = state_with_runner(dir.path(), Arc::new(FailingRunner));
    let thread = state
        .store
        .create_thread("continuation")
        .await
        .expect("thread");
    let turn = ark_common::TurnId::new();
    let cancel = ark_agent::CancelToken::new();
    let registration = state
        .turns
        .try_register(thread.thread_id, turn, cancel.clone())
        .expect("register");
    spawn_turn(
        state.clone(),
        TurnJob {
            thread_id: thread.thread_id,
            turn_id: turn,
            source: TurnSource::AutoContinuation,
            cancel,
            steering: registration.steering,
            notice: registration.notice,
            input_open: registration.input_open,
            attachment_ids: Vec::new(),
        },
    );
    wait_until_settled(&state, turn).await;
    let items = state
        .store
        .read_items(thread.thread_id)
        .await
        .expect("items");
    assert!(items
        .iter()
        .all(|item| item.kind != ark_contract::ItemKind::UserMessage));
}

#[tokio::test]
async fn closing_input_before_inbox_recheck_rejects_late_notices() {
    let dir = tempfile::tempdir().expect("temp dir");
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let state = state_with_runner(
        dir.path(),
        Arc::new(ClosingInputRunner {
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
        }),
    );
    let thread = state.store.create_thread("a1").await.expect("thread");
    let summary = start_turn(&state, thread.thread_id, "hello".into(), Vec::new())
        .await
        .expect("start");
    entered.notified().await;
    assert!(
        !state.turns.enqueue_child_notice(
            thread.thread_id,
            ark_agent::NoticeEntry {
                text: "child done".into(),
                notification_ids: vec!["n1".into()],
            },
        ),
        "a late completion must miss the closed inbox"
    );
    assert_eq!(
        state
            .turns
            .enqueue_steering(thread.thread_id, summary.turn_id, "late", Vec::new())
            .expect_err("steer closed"),
        crate::state::SteerError::Finished
    );
    release.notify_one();
    wait_until_settled(&state, summary.turn_id).await;
}

#[tokio::test]
async fn a_failed_recovery_start_preserves_the_attempt() {
    let d = tempfile::tempdir().unwrap();
    let s = state_with_runner(d.path(), Arc::new(FailingRunner));
    let thread = s.store.create_thread("recovery").await.unwrap().thread_id;
    let turn = ark_common::TurnId::new();
    let cancel = ark_agent::CancelToken::new();
    let reg = s.turns.try_register(thread, turn, cancel.clone()).unwrap();
    spawn_turn(
        s.clone(),
        TurnJob {
            thread_id: thread,
            turn_id: turn,
            cancel,
            source: TurnSource::AutoRecovery {
                text: "retry".into(),
                attempt: 2,
            },
            steering: reg.steering,
            notice: reg.notice,
            input_open: reg.input_open,
            attachment_ids: vec![],
        },
    );
    wait_until_settled(&s, turn).await;
    let ev = s.store.replay_interaction_events(thread).await.unwrap();
    assert!(
        matches!(
            ev[0],
            ark_contract::RuntimeEvent::TurnStarted {
                auto_recovery: 2,
                ..
            }
        ),
        "{ev:?}"
    );
}

#[path = "tests/goals.rs"]
mod goals;
