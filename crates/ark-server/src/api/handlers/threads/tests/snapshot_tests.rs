use super::*;
use crate::api::handlers::{child_runs, sessions, test_support::GatedStore};
use ark_common::{AttachmentId, ItemId};
use ark_contract::{ItemKind, ThreadItem};
use runtime_override_tests::counting_state;

async fn interrupt_read(gate: &GatedStore, write: impl std::future::Future<Output = ()>) {
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        gate.after_projection.entered.notified(),
    )
    .await
    .expect("handler reached the snapshot boundary");
    write.await;
    gate.after_projection.disable();
    gate.after_projection.resume();
}

async fn start_text(state: &AppState, thread_id: ThreadId, turn_id: TurnId) -> ItemId {
    let item = ThreadItem::new(turn_id, ItemKind::AssistantMessage).with_text("A");
    let id = item.item_id;
    state
        .store
        .append_event(
            thread_id,
            RuntimeEvent::ItemCreated {
                thread_id,
                turn_id,
                timestamp: Utc::now(),
                seq: 0,
                item,
            },
        )
        .await
        .unwrap();
    id
}

async fn append_text(state: &AppState, thread_id: ThreadId, turn_id: TurnId, item_id: ItemId) {
    state
        .store
        .append_event(
            thread_id,
            RuntimeEvent::AssistantTextDelta {
                thread_id,
                turn_id,
                item_id,
                timestamp: Utc::now(),
                seq: 0,
                delta: "B".into(),
            },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn detail_and_resume_deliver_each_delta_once_with_the_matching_side_events() {
    for resume in [false, true] {
        let dir = test_dir("read-race");
        let (state, gate) = counting_state(dir.path());
        let id = state.store.create_thread("parent").await.unwrap().thread_id;
        let turn = TurnId::new();
        let item = start_text(&state, id, turn).await;
        let before = state.store.highest_seq(id).await.unwrap();
        gate.after_projection.enable();
        let read = async {
            if resume {
                sessions::resume_thread(State(state.clone()), Path(id.to_string()))
                    .await
                    .unwrap()
                    .0
                    .thread
            } else {
                load_detail(&state, id).await.unwrap()
            }
        };
        let write = async {
            append_text(&state, id, turn, item).await;
            state
                .store
                .append_event(
                    id,
                    RuntimeEvent::AttachmentAssociated {
                        thread_id: id,
                        timestamp: Utc::now(),
                        seq: 0,
                        attachment_id: AttachmentId::new(),
                    },
                )
                .await
                .unwrap();
            state
                .store
                .append_event(
                    id,
                    RuntimeEvent::ChildCompleted {
                        thread_id: id,
                        timestamp: Utc::now(),
                        seq: 0,
                        child_id: ChildId::new(),
                        notification_id: "done".into(),
                        status: ark_common::ChildRunStatus::Completed,
                        label: "child".into(),
                        summary: None,
                        error: None,
                        usage: None,
                        tool_invocations: None,
                    },
                )
                .await
                .unwrap();
        };
        let (detail, ()) = tokio::join!(read, interrupt_read(&gate, write));
        assert_eq!(detail.summary.last_seq, Some(before));
        assert!(detail.attachment_ids.is_empty());
        assert!(detail.child_completions.is_empty());
        let ticket = state
            .store
            .subscribe(id, detail.summary.last_seq.unwrap())
            .await
            .unwrap();
        assert_eq!(ticket.backlog.len(), 3);
        let RuntimeEvent::AssistantTextDelta { delta, .. } = &ticket.backlog[0] else {
            panic!("missing delta")
        };
        let text = detail.items[0].text.clone().unwrap() + delta;
        let full = load_detail(&state, id).await.unwrap();
        assert_eq!(full.items[0].text.as_ref(), Some(&text));
        assert_eq!(text, "AB");
        assert_eq!(full.attachment_ids.len(), 1);
        assert_eq!(full.child_completions.len(), 1);
        assert_eq!(full.summary.last_seq, Some(ticket.watermark));
    }
}

async fn child_session(state: &mut AppState) -> (ThreadId, ChildId) {
    let parent = state.store.create_thread("parent").await.unwrap().thread_id;
    let child = ChildId::new();
    state
        .store
        .create_child_run(parent, child, "child")
        .await
        .unwrap();
    let record =
        ark_ports::ChildRunRecord::queued(child, parent, TurnId::new(), "child", Utc::now());
    state.store.append_child_run(record.clone()).await.unwrap();
    children_active_tests::attach(state, vec![record]);
    (parent, child)
}

#[tokio::test]
async fn child_detail_stops_at_its_own_projection_watermark() {
    let dir = test_dir("child-read");
    let (mut state, gate) = counting_state(dir.path());
    let (parent, child) = child_session(&mut state).await;
    let id = ThreadId::from_uuid(child.as_uuid());
    let turn = TurnId::new();
    let item = start_text(&state, id, turn).await;
    let before = state.store.highest_seq(id).await.unwrap();
    let query = child_runs::ChildRunsQuery {
        parent_thread_id: Some(parent.to_string()),
        ..Default::default()
    };
    gate.after_projection.enable();
    let read = child_runs::thread(State(state.clone()), Path(child.to_string()), Query(query));
    let (detail, ()) = tokio::join!(
        read,
        interrupt_read(&gate, append_text(&state, id, turn, item))
    );
    let detail = detail.unwrap().0;
    assert_eq!(detail.summary.last_seq, Some(before));
    assert_eq!(detail.items[0].text.as_deref(), Some("A"));
}

#[tokio::test]
async fn child_poll_only_advances_through_its_returned_events() {
    let dir = test_dir("child-page");
    let (mut state, gate) = counting_state(dir.path());
    let (parent, child) = child_session(&mut state).await;
    let id = ThreadId::from_uuid(child.as_uuid());
    let turn = TurnId::new();
    let item = start_text(&state, id, turn).await;
    let before = state.store.highest_seq(id).await.unwrap();
    append_text(&state, id, turn, item).await;
    let poll = |since| {
        child_runs::events(
            State(state.clone()),
            Path(child.to_string()),
            Query(child_runs::ChildEventsQuery {
                parent_thread_id: Some(parent.to_string()),
                since_seq: Some(since),
            }),
        )
    };
    gate.after_projection.enable();
    let (page, ()) = tokio::join!(
        poll(before),
        interrupt_read(&gate, append_text(&state, id, turn, item))
    );
    let page = page.unwrap().0;
    assert_eq!(page.events.len(), 1);
    assert_eq!(page.highest_seq, page.events[0].seq());
    let next = poll(page.highest_seq).await.unwrap().0;
    assert_eq!(next.events.len(), 1);
    assert_eq!(next.highest_seq, page.highest_seq + 1);
    assert!(poll(next.highest_seq).await.unwrap().0.events.is_empty());
}

#[tokio::test]
async fn a_broken_child_watermark_never_returns_a_successful_detail_or_page() {
    let dir = test_dir("child-error");
    let (mut state, gate) = counting_state(dir.path());
    let (parent, child) = child_session(&mut state).await;
    gate.fail_highest_seq();
    let query = child_runs::ChildRunsQuery {
        parent_thread_id: Some(parent.to_string()),
        ..Default::default()
    };
    assert!(
        child_runs::thread(State(state.clone()), Path(child.to_string()), Query(query))
            .await
            .is_err()
    );
    let page = child_runs::ChildEventsQuery {
        parent_thread_id: Some(parent.to_string()),
        since_seq: Some(0),
    };
    assert!(
        child_runs::events(State(state), Path(child.to_string()), Query(page))
            .await
            .is_err()
    );
}
#[tokio::test]
async fn a_terminal_turn_in_the_snapshot_wins_over_a_lingering_registration() {
    use ark_agent::{ApprovalRequest, GateBroker, ToolCallRequest, TurnEvents};
    let dir = test_dir("ended-turn");
    let state = state(dir.path());
    let thread_id = state.store.create_thread("ending").await.unwrap().thread_id;
    let turn_id = TurnId::new();
    state
        .turns
        .try_register(thread_id, turn_id, ark_agent::CancelToken::new())
        .unwrap();
    let events = TurnEvents::new(thread_id, turn_id);
    state
        .store
        .append_event(thread_id, events.turn_started())
        .await
        .unwrap();
    let _pending = state
        .gates
        .prepare_approval(ApprovalRequest::new(
            "approval",
            ToolCallRequest::new("call", "bash", serde_json::json!({})),
            "allow?",
        ))
        .unwrap();
    state
        .store
        .append_event(
            thread_id,
            RuntimeEvent::ApprovalRequested {
                thread_id,
                turn_id,
                seq: 0,
                timestamp: Utc::now(),
                tool: "bash".into(),
                summary: "allow?".into(),
                approval_id: "approval".into(),
            },
        )
        .await
        .unwrap();
    state
        .store
        .append_event(thread_id, events.turn_completed())
        .await
        .unwrap();

    let detail = load_detail(&state, thread_id).await.unwrap();
    assert!(detail.runtime_snapshot.active_turn.is_none());
    assert!(detail.runtime_snapshot.pending_approvals.is_empty());
}

#[tokio::test]
async fn a_requested_input_above_the_watermark_arrives_only_on_the_stream() {
    use ark_agent::{GateBroker, ToolCallRequest, UserInputRequest};
    let dir = test_dir("input-race");
    let (state, gate) = counting_state(dir.path());
    let thread_id = state.store.create_thread("input").await.unwrap().thread_id;
    let turn_id = TurnId::new();
    state
        .turns
        .try_register(thread_id, turn_id, ark_agent::CancelToken::new())
        .unwrap();
    let _input = state
        .gates
        .prepare_user_input(UserInputRequest {
            request_id: "prompt".into(),
            call: ToolCallRequest::new("call", "request_user_input", serde_json::json!({})),
            prompt: "answer?".into(),
        })
        .unwrap();
    let request = RuntimeEvent::UserInputRequested {
        thread_id,
        turn_id,
        seq: 0,
        timestamp: Utc::now(),
        request_id: "prompt".into(),
        item_id: None,
        prompt: "answer?".into(),
    };
    gate.after_projection.enable();
    let write = async {
        for _ in 0..2 {
            state
                .store
                .append_event(thread_id, request.clone())
                .await
                .unwrap();
        }
    };
    let (read, ()) = tokio::join!(load_detail(&state, thread_id), interrupt_read(&gate, write));
    let detail = read.unwrap();
    assert!(detail.runtime_snapshot.pending_user_inputs.is_empty());
    let replay = state
        .store
        .subscribe(thread_id, detail.summary.last_seq.unwrap())
        .await
        .unwrap();
    assert_eq!(replay.backlog.len(), 2);
    let later = load_detail(&state, thread_id).await.unwrap();
    assert_eq!(later.runtime_snapshot.pending_user_inputs.len(), 1);
    assert!(state.gates.resolve_user_input("prompt", "ok".into()));
    let resolved = load_detail(&state, thread_id).await.unwrap();
    assert!(resolved.runtime_snapshot.pending_user_inputs.is_empty());
}

#[tokio::test]
async fn a_turn_registered_during_an_idle_read_replaces_the_entire_snapshot() {
    use ark_agent::{ApprovalRequest, GateBroker, ToolCallRequest};
    let dir = test_dir("late-turn");
    let (state, gate) = counting_state(dir.path());
    let thread_id = state.store.create_thread("idle").await.unwrap().thread_id;
    let turn_id = TurnId::new();
    gate.after_projection.enable();
    let mut waiter = None;
    let write = async {
        state
            .turns
            .try_register(thread_id, turn_id, ark_agent::CancelToken::new())
            .unwrap();
        start_text(&state, thread_id, turn_id).await;
        waiter = Some(
            state
                .gates
                .prepare_approval(ApprovalRequest::new(
                    "approval",
                    ToolCallRequest::new("call", "bash", serde_json::json!({})),
                    "allow?",
                ))
                .unwrap(),
        );
        state
            .store
            .append_event(
                thread_id,
                RuntimeEvent::ApprovalRequested {
                    thread_id,
                    turn_id,
                    seq: 0,
                    timestamp: Utc::now(),
                    tool: "bash".into(),
                    summary: "allow?".into(),
                    approval_id: "approval".into(),
                },
            )
            .await
            .unwrap();
    };
    let (read, ()) = tokio::join!(load_detail(&state, thread_id), interrupt_read(&gate, write));
    let detail = read.unwrap();
    assert_eq!(detail.summary.last_seq, Some(2));
    assert_eq!(
        detail.items,
        state.store.read_items(thread_id).await.unwrap()
    );
    assert_eq!(detail.items[0].kind, ItemKind::AssistantMessage);
    assert_eq!(detail.items[1].kind, ItemKind::Approval);
    assert_eq!(detail.runtime_snapshot.pending_approvals.len(), 1);
    assert_eq!(gate.interaction_calls(), 1);
    drop(waiter);
    let stale = load_detail(&state, thread_id).await.unwrap();
    assert!(stale.runtime_snapshot.pending_approvals.is_empty());
}
