use super::*;
use crate::api::handlers::test_support::GatedStore;
use tokio::time::{timeout, Duration};

fn fixture(dir: &std::path::Path) -> (AppState, Arc<GatedStore>) {
    let store = FileSessionStore::open(StoreConfig::new(dir)).unwrap();
    let gate = GatedStore::new(Arc::new(store));
    (
        state_with_store(gate.clone(), RecordingBroker::new(false), dir),
        gate,
    )
}

#[tokio::test]
async fn handoff_drop_before_or_after_validation_releases_only_the_owned_slot() {
    for at_title in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (state, gate) = fixture(dir.path());
        let id = state
            .store
            .create_thread("New thread")
            .await
            .unwrap()
            .thread_id;
        let pause = if at_title {
            &gate.rename
        } else {
            &gate.after_get
        };
        pause.enable();
        let mut start = Box::pin(start_turn(&state, id, "test".into(), vec![]));
        tokio::select! {
            _ = &mut start => panic!("unexpected dispatch"),
            result = timeout(Duration::from_secs(3), pause.entered.notified()) => result.unwrap(),
        }
        assert!(state.turns.active_for(id).is_some());
        assert!(state.workspace_gate.try_lock().is_ok());
        drop(start);
        pause.disable();
        assert!(
            state.turns.active_for(id).is_none(),
            "orphaned running slot"
        );
        assert!(state.turns.latest_for(id).is_none());
        let next = start_turn(&state, id, "new".into(), vec![]).await.unwrap();
        wait_until_settled(&state, next.turn_id).await;
    }
}

#[tokio::test]
async fn handoff_failed_existence_check_does_not_unsuppress_followups() {
    let dir = tempfile::tempdir().unwrap();
    let state = state_with(dir.path(), RecordingBroker::new(false));
    let id = ThreadId::new();
    state.continuations.suppress(id);
    assert!(start_turn(&state, id, "missing".into(), vec![])
        .await
        .is_err());
    assert!(state.continuations.is_suppressed(id));
}

#[tokio::test]
async fn handoff_disconnected_goal_cannot_leave_an_active_owner_without_a_worker() {
    let dir = tempfile::tempdir().unwrap();
    let (state, gate) = fixture(dir.path());
    let id = state
        .store
        .create_thread("New thread")
        .await
        .unwrap()
        .thread_id;
    gate.rename.enable();
    let mut launch = Box::pin(super::super::goals::control(
        &state,
        id,
        ark_contract::GoalControlRequest {
            action: ark_contract::GoalAction::Start,
            goal: Some("go".into()),
            max_turns: Some(1),
        },
    ));
    tokio::select! {
        _ = &mut launch => panic!("owner should still be preparing"),
        result = timeout(Duration::from_secs(3), gate.rename.entered.notified()) => result.unwrap(),
    }
    let before = state.store.replay_events(id, 0).await.unwrap();
    assert_eq!(
        crate::plan(&before).goal_run.unwrap().status,
        ark_contract::GoalStatus::Active
    );
    drop(launch);
    gate.rename.disable();
    gate.rename.resume();
    timeout(Duration::from_secs(2), async {
        while state.turns.active_for(id).is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("owner left without a worker");
    let after = state.store.replay_events(id, 0).await.unwrap();
    let run = crate::plan(&after).goal_run.unwrap();
    assert_eq!(run.status, ark_contract::GoalStatus::Paused);
    assert_eq!(run.turns, 0);
    assert!(run.owner_turn_id.is_none());
}

#[tokio::test]
async fn handoff_missing_notification_uses_only_this_turn_and_bounds_unknown_results() {
    let dir = tempfile::tempdir().unwrap();
    let state = state_with(dir.path(), RecordingBroker::new(false));
    let id = state
        .store
        .create_thread("unobserved")
        .await
        .unwrap()
        .thread_id;
    let turn = TurnId::new();
    let summary = state
        .turns
        .try_register(id, turn, CancelToken::new())
        .unwrap()
        .summary;
    state.turns.finish(turn, &TurnEnd::Completed);
    let lost = || StartedTurn {
        summary: summary.clone(),
        done: tokio::sync::oneshot::channel().1,
    };
    let other = TurnId::new();
    let events = ark_agent::TurnEvents::new(id, other);
    let row = ark_contract::ThreadItem::new(other, ark_contract::ItemKind::AssistantMessage)
        .with_text("another turn")
        .completed();
    state
        .store
        .append_event(id, events.item_completed(row))
        .await
        .unwrap();
    state
        .store
        .append_event(id, events.turn_completed())
        .await
        .unwrap();
    // A live registry summary alone cannot authorize a successful reply.
    let unknown = timeout(Duration::from_secs(1), state.wait_observed(lost(), None))
        .await
        .unwrap();
    assert!(unknown.is_err());
    state
        .store
        .append_event(id, ark_agent::TurnEvents::new(id, turn).turn_completed())
        .await
        .unwrap();
    let recovered = state.wait_observed(lost(), None).await.unwrap();
    assert_eq!(recovered, TurnReply::Completed(None));
    state.store.delete_thread(id).await.unwrap();
    assert!(state.wait_observed(lost(), None).await.is_err());
}

#[tokio::test]
async fn handoff_live_wait_ignores_unrelated_events_and_shutdown_releases_waiters() {
    let dir = tempfile::tempdir().unwrap();
    let state = state_with(dir.path(), RecordingBroker::new(false));
    let thread = state
        .store
        .create_thread("observe")
        .await
        .unwrap()
        .thread_id;
    let turn = TurnId::new();
    let summary = state
        .turns
        .try_register(thread, turn, CancelToken::new())
        .unwrap()
        .summary;
    let (_keep, done) = tokio::sync::oneshot::channel();
    let (sender, live) = tokio::sync::mpsc::channel(4);
    for (owner, id) in [(thread, TurnId::new()), (ThreadId::new(), turn)] {
        sender
            .send(ark_agent::TurnEvents::new(owner, id).turn_failed("other"))
            .await
            .unwrap();
    }
    sender
        .send(ark_agent::TurnEvents::new(thread, turn).turn_failed("this"))
        .await
        .unwrap();
    let receipt = StartedTurn {
        summary: summary.clone(),
        done,
    };
    let reply = state.wait_observed(receipt, Some(live)).await.unwrap();
    assert_eq!(reply, TurnReply::Failed("this".into()));
    let (_keep, done) = tokio::sync::oneshot::channel();
    let receipt = StartedTurn { summary, done };
    let waiting = state.wait_observed(receipt, None);
    state.begin_shutdown();
    let result = timeout(Duration::from_secs(1), waiting)
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(result.code, ark_common::ArkErrorCode::RuntimeUnavailable);
}

#[tokio::test]
async fn handoff_persistence_failure_is_not_reported_as_success() {
    let dir = tempfile::tempdir().unwrap();
    let (state, gate) = fixture(dir.path());
    let id = state.store.create_thread("fail").await.unwrap().thread_id;
    gate.fail_append_at(1);
    let started = state
        .start_observed(id, TurnSource::Scheduled("run".into()))
        .await
        .unwrap();
    let outcome = timeout(Duration::from_secs(3), state.wait_observed(started, None))
        .await
        .unwrap();
    assert!(outcome.is_err());
    assert!(state.turns.active_for(id).is_none());
}

#[tokio::test]
async fn handoff_old_reservation_cannot_clear_a_new_epoch_or_cancel_its_work() {
    let dir = tempfile::tempdir().unwrap();
    let state = state_with(dir.path(), RecordingBroker::new(false));
    let id = state.store.create_thread("epochs").await.unwrap().thread_id;
    state.continuations.suppress(id);
    let old = TurnId::new();
    let reserved = Reservation::acquire(&state, id, old, None, None)
        .await
        .unwrap();
    state.turns.release(id, old);
    let new = TurnId::new();
    let cancellation = CancelToken::new();
    state
        .turns
        .try_register(id, new, cancellation.clone())
        .unwrap();
    drop(reserved);
    assert_eq!(state.turns.latest_for(id), Some(new));
    assert_eq!(state.turns.active_for(id).unwrap().turn_id, new);
    assert!(!state.continuations.is_suppressed(id));
    assert!(!cancellation.is_cancelled());
}

#[test]
fn handoff_uses_one_prompt_for_validation_and_turn_seeding() {
    for source in [
        TurnSource::User("user".into()),
        TurnSource::Scheduled("scheduled".into()),
        TurnSource::Im {
            channel_id: "channel".into(),
            chat_id: "chat".into(),
            text: "im".into(),
        },
        TurnSource::AutoRecovery {
            text: "auto_recovery".into(),
            attempt: 1,
        },
    ] {
        assert_eq!(source.text(), Some(turn_source_label(&source)));
    }
    assert!(TurnSource::AutoContinuation.text().is_none());
}

#[tokio::test]
async fn handoff_lost_reply_body_does_not_make_a_confirmed_turn_replayable() {
    let dir = tempfile::tempdir().unwrap();
    let state = state_with(dir.path(), RecordingBroker::new(false));
    let id = state
        .store
        .create_thread("deleted")
        .await
        .unwrap()
        .thread_id;
    let turn = TurnId::new();
    let summary = state
        .turns
        .try_register(id, turn, CancelToken::new())
        .unwrap()
        .summary;
    state.turns.finish(turn, &TurnEnd::Completed);
    let (tx, done) = tokio::sync::oneshot::channel();
    tx.send(Ok(TurnEnd::Completed)).unwrap();
    state.store.delete_thread(id).await.unwrap();
    let answer = state
        .wait_observed(StartedTurn { summary, done }, None)
        .await;
    assert_eq!(answer.unwrap(), TurnReply::ReplyUnavailable);
}

#[tokio::test]
async fn handoff_goal_cancellation_preserves_an_explicit_edit() {
    let dir = tempfile::tempdir().unwrap();
    let (state, gate) = fixture(dir.path());
    let id = state
        .store
        .create_thread("New thread")
        .await
        .unwrap()
        .thread_id;
    gate.rename.enable();
    let mut start = Box::pin(super::super::goals::control(
        &state,
        id,
        ark_contract::GoalControlRequest {
            action: ark_contract::GoalAction::Start,
            goal: Some("old".into()),
            max_turns: Some(2),
        },
    ));
    tokio::select! {
        _ = &mut start => panic!("goal should be naming its thread"),
        result = timeout(Duration::from_secs(3), gate.rename.entered.notified()) => result.unwrap(),
    }
    let edit = super::super::goals::control(
        &state,
        id,
        ark_contract::GoalControlRequest {
            action: ark_contract::GoalAction::Edit,
            goal: Some("revised".into()),
            max_turns: None,
        },
    );
    timeout(Duration::from_secs(3), edit)
        .await
        .unwrap()
        .unwrap();
    assert!(timeout(Duration::from_secs(3), start)
        .await
        .unwrap()
        .is_err());
    let plan = crate::plan(&state.store.replay_events(id, 0).await.unwrap());
    assert_eq!(plan.goal.as_deref(), Some("revised"));
    assert_eq!(plan.goal_run.unwrap().turns, 0);
    assert!(state.turns.active_for(id).is_none());
    assert_eq!(state.turns_completed(), 0);
}
