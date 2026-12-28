use super::*;
use ark_common::{ChildId, TurnId};
use chrono::Utc;
#[test]
fn thread_detail_keeps_only_the_latest_distinct_completion_cards() {
    let thread = ThreadId::new();
    let events = (1..=55)
        .map(|seq| RuntimeEvent::ChildCompleted {
            seq,
            thread_id: thread,
            timestamp: Utc::now(),
            notification_id: format!("child:{seq}"),
            child_id: ChildId::new(),
            label: "inspect runtime".to_string(),
            status: ark_common::ChildRunStatus::Completed,
            summary: None,
            error: None,
            usage: None,
            tool_invocations: None,
        })
        .collect::<Vec<_>>();

    let notices = recent_child_completions(&events);

    assert_eq!(notices.len(), MAX_CHILD_COMPLETION_NOTICES);
    assert_eq!(notices.first().unwrap().seq, 6);
    assert_eq!(notices.last().unwrap().seq, 55);
}

#[test]
fn interaction_projection_keeps_only_unresolved_gates_for_active_turn() {
    let thread = ThreadId::new();
    let active = TurnId::new();
    let finished = TurnId::new();
    let now = Utc::now();
    let runtime = pending_requests(
        ark_contract::TurnSummary {
            turn_id: active,
            thread_id: thread,
            state: "running".into(),
            started_at: now,
            ended_at: None,
            error: None,
        },
        &[
            RuntimeEvent::ApprovalRequested {
                seq: 1,
                thread_id: thread,
                turn_id: active,
                timestamp: now,
                approval_id: "live".into(),
                tool: "bash".into(),
                summary: "run command".into(),
            },
            RuntimeEvent::ApprovalRequested {
                seq: 2,
                thread_id: thread,
                turn_id: active,
                timestamp: now,
                approval_id: "resolved".into(),
                tool: "write".into(),
                summary: "update file".into(),
            },
            RuntimeEvent::ApprovalResolved {
                seq: 3,
                thread_id: thread,
                turn_id: active,
                timestamp: now,
                approval_id: "resolved".into(),
                approved: true,
            },
            RuntimeEvent::UserInputRequested {
                seq: 4,
                thread_id: thread,
                turn_id: finished,
                timestamp: now,
                request_id: "old".into(),
                prompt: "old prompt".into(),
                item_id: None,
            },
        ],
    );

    assert_eq!(runtime.active_turn.unwrap().turn_id, active);
    assert_eq!(runtime.pending_approvals.len(), 1);
    assert_eq!(runtime.pending_approvals[0].approval_id, "live");
    assert!(runtime.pending_user_inputs.is_empty());
}
