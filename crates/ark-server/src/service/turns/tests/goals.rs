use super::*;
use axum::{
    body::{to_bytes, Body},
    http::Request,
};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn request(state: &AppState, thread: ThreadId, body: Value) -> (u16, Value) {
    let response = crate::router(state.clone())
        .oneshot(
            Request::post(format!("/v1/threads/{thread}/goal/control"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status().as_u16();
    let bytes = to_bytes(response.into_body(), 65536).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn goal_control_is_opt_in_and_has_a_hard_turn_limit() {
    let dir = tempfile::tempdir().unwrap();
    let broker = RecordingBroker::new(false);
    let state = state_with(dir.path(), broker.clone());
    let id = state.store.create_thread("goal").await.unwrap().thread_id;
    for invalid in [
        json!({"action":"start","goal":" "}),
        json!({"action":"start","goal":"foo","max_turns":0}),
        json!({"action":"start","goal":"foo","max_turns":51}),
    ] {
        assert_eq!(request(&state, id, invalid).await.0, 400);
    }
    assert!(broker.events().is_empty());
    let (status, started) = request(
        &state,
        id,
        json!({"action":"start","goal":"ship","max_turns":1}),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(started["goal_run"]["status"], "active");
    assert_eq!(started["goal_run"]["turns"], 1);
    let final_plan = wait_for_goal(&state, id, "blocked").await;
    assert_eq!(final_plan["goal_run"]["reason"], "budget");
    assert_eq!(
        broker
            .events()
            .iter()
            .filter(|v| v.starts_with("pre_start:"))
            .count(),
        1
    );
}

async fn wait_for_goal(state: &AppState, id: ThreadId, status: &str) -> Value {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let events = state.store.replay_events(id, 0).await.unwrap();
            let plan = serde_json::to_value(crate::plan(&events)).unwrap();
            if plan["goal_run"]["status"] == status && state.turns.active_for(id).is_none() {
                return plan;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("goal did not settle")
}

#[tokio::test]
async fn goal_no_progress_stops_after_two_turns_and_edit_does_not_spawn() {
    let dir = tempfile::tempdir().unwrap();
    let broker = RecordingBroker::new(false);
    let state = state_with(dir.path(), broker.clone());
    let id = state.store.create_thread("goal").await.unwrap().thread_id;
    let (status, _) = request(&state, id, json!({"action":"start","goal":"fix"})).await;
    assert_eq!(status, 200);
    let plan = wait_for_goal(&state, id, "blocked").await;
    assert_eq!(plan["goal_run"]["reason"], "no_progress");
    assert_eq!(plan["goal_run"]["turns"], 2);
    let (_, edited) = request(&state, id, json!({"action":"edit","goal":"next"})).await;
    assert_eq!(edited["goal_run"]["turns"], 0);
    assert_eq!(edited["goal_run"]["status"], "paused");
    assert_eq!(edited["goal"], "next");
    assert_eq!(
        broker
            .events()
            .iter()
            .filter(|v| v.starts_with("pre_start:"))
            .count(),
        2
    );
    assert_eq!(
        request(&state, id, json!({"action":"resume","max_turns":1}))
            .await
            .0,
        200
    );
    let final_plan = wait_for_goal(&state, id, "blocked").await;
    assert_eq!(final_plan["goal_run"]["reason"], "budget");
    assert_eq!(request(&state, id, json!({"action":"resume"})).await.0, 409);
}

struct TerminalRunner(&'static str);

#[async_trait::async_trait]
impl crate::TurnRunner for TerminalRunner {
    async fn run_turn(&self, job: TurnJob) -> ark_common::Result<TurnEnd> {
        if self.0 == "wait" {
            job.cancel.cancelled().await;
            return Ok(TurnEnd::Aborted("user".into()));
        }
        Ok(TurnEnd::Failed {
            message: "mock failure".into(),
            model_request_failed: true,
        })
    }
}

#[tokio::test]
async fn pause_clear_and_stale_replies_cannot_restart_a_goal() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = state_with(dir.path(), RecordingBroker::new(false));
    state.runner = Arc::new(TerminalRunner("wait"));
    let id = state.store.create_thread("goal").await.unwrap().thread_id;
    let start = json!({"action":"start","goal":"run tests"});
    assert_eq!(request(&state, id, start.clone()).await.0, 200);
    let old = state.turns.active_for(id).unwrap().turn_id;
    assert_eq!(request(&state, id, start).await.0, 409);
    let (code, paused) = request(&state, id, json!({"action":"pause"})).await;
    assert_eq!(code, 200);
    assert_eq!(paused["goal_run"]["status"], "paused");
    wait_for_goal(&state, id, "paused").await;
    assert_eq!(request(&state, id, json!({"action":"resume"})).await.0, 200);
    let new = state.turns.active_for(id).unwrap().turn_id;
    assert_ne!(old, new);
    super::super::goals::settle(&state, id, old, &TurnEnd::Aborted("stale".into())).await;
    assert_eq!(state.turns.active_for(id).unwrap().turn_id, new);
    let plan = super::super::goals::passive(&state, id, None)
        .await
        .unwrap();
    assert!(plan.goal.is_none() && plan.goal_run.is_none());
    assert_eq!(request(&state, id, json!({"action":"resume"})).await.0, 409);
    wait_idle(&state, id).await;
}

async fn wait_idle(state: &AppState, id: ThreadId) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while state.turns.active_for(id).is_some() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn failed_goal_does_not_enter_ordinary_recovery_or_take_over_user_turns() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = state_with(dir.path(), RecordingBroker::new(false));
    state.runner = Arc::new(TerminalRunner("fail"));
    let id = state.store.create_thread("goal").await.unwrap().thread_id;
    let start = json!({"action":"start","goal":"run tests"});
    let headless = state.clone().with_automatic_followups(false);
    assert_eq!(request(&headless, id, start.clone()).await.0, 409);
    let state = state.with_automatic_followups(true);
    assert_eq!(request(&state, id, start).await.0, 200);
    let plan = wait_for_goal(&state, id, "blocked").await;
    assert_eq!(plan["goal_run"]["reason"], "failed");
    let mut state = state;
    state.runner = Arc::new(TerminalRunner("wait"));
    let user = start_turn(&state, id, "normal".into(), vec![])
        .await
        .unwrap();
    super::super::goals::passive(&state, id, None)
        .await
        .unwrap();
    assert_eq!(state.turns.active_for(id).unwrap().state, "running");
    state.turns.cancel_active(id, user.turn_id);
    wait_idle(&state, id).await;
}

#[tokio::test]
async fn replay_without_a_local_owner_pauses_instead_of_running() {
    use ark_contract::{GoalRun, GoalStatus, RuntimeEvent};
    let dir = tempfile::tempdir().unwrap();
    let broker = RecordingBroker::new(false);
    let state = state_with(dir.path(), broker.clone());
    let id = state.store.create_thread("goal").await.unwrap().thread_id;
    state
        .store
        .append_event(
            id,
            RuntimeEvent::GoalRunUpdated {
                seq: 0,
                thread_id: id,
                timestamp: chrono::Utc::now(),
                goal: "keep me".into(),
                run: GoalRun {
                    status: GoalStatus::Active,
                    turns: 1,
                    max_turns: 5,
                    owner_turn_id: Some(TurnId::new()),
                    reason: None,
                },
            },
        )
        .await
        .unwrap();
    let plan = super::super::goals::current(&state, id).await.unwrap();
    assert_eq!(plan.goal.unwrap(), "keep me");
    assert_eq!(plan.goal_run.unwrap().status, GoalStatus::Paused);
    assert!(broker.events().is_empty());
    let passive = super::super::goals::passive(&state, id, Some("memo".into()))
        .await
        .unwrap();
    assert_eq!(passive.goal.as_deref(), Some("memo"));
    assert!(passive.goal_run.is_none());
    assert!(state.turns.active_for(id).is_none());
}

struct ChildInboxRunner;
#[async_trait::async_trait]
impl crate::TurnRunner for ChildInboxRunner {
    async fn run_turn(&self, job: TurnJob) -> ark_common::Result<TurnEnd> {
        Ok(match job.source {
            TurnSource::User(_) => TurnEnd::CompletedWithPendingCompletions,
            TurnSource::AutoContinuation => TurnEnd::Completed,
            _ => panic!("unexpected turn source"),
        })
    }
}

#[tokio::test]
async fn a_child_notification_resumes_the_waiting_goal_once_and_spends_its_budget() {
    let dir = tempfile::tempdir().unwrap();
    let broker = RecordingBroker::new(false);
    let mut state = state_with(dir.path(), broker.clone());
    state.runner = Arc::new(ChildInboxRunner);
    let id = state.store.create_thread("goal").await.unwrap().thread_id;
    let (code, _) = request(
        &state,
        id,
        json!({"action":"start","goal":"work","max_turns":2}),
    )
    .await;
    assert_eq!(code, 200);
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let view = super::super::goals::current(&state, id).await.unwrap();
            if view.goal_run.unwrap().reason.as_deref() == Some("waiting") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    state
        .store
        .append_event(
            id,
            ark_contract::RuntimeEvent::ChildCompleted {
                seq: 0,
                thread_id: id,
                timestamp: chrono::Utc::now(),
                notification_id: "goal-child".into(),
                child_id: ark_common::ChildId::new(),
                label: "worker".into(),
                status: ark_common::ChildRunStatus::Completed,
                summary: Some("done".into()),
                error: None,
                usage: None,
                tool_invocations: None,
            },
        )
        .await
        .unwrap();
    for _ in 0..2 {
        crate::schedule_auto_continuation(state.clone(), id).await;
    }
    let plan = wait_for_goal(&state, id, "blocked").await;
    assert_eq!(plan["goal_run"]["turns"], 2);
    assert_eq!(plan["goal_run"]["reason"], "budget");
    assert_eq!(
        broker
            .events()
            .iter()
            .filter(|v| v.starts_with("pre_start:"))
            .count(),
        2
    );
}
