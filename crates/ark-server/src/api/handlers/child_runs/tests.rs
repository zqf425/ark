//! `child-runs` handler tests.
//!
//! Only the pure translation helpers are exercised here: folding the
//! append-only run log, folding aggregates, and the query validation. The
//! runtime behaviour behind the ports is covered by `ark-delegation`, and the
//! store behaviour by `ark-store`; duplicating those here would test the fakes
//! rather than the boundary.

use super::*;
use ark_common::{ChildId, ThreadId, TurnId, Usage};
use chrono::Utc;

fn record(
    parent: ThreadId,
    child: ChildId,
    status: ark_common::ChildRunStatus,
    minutes_ago: i64,
) -> ChildRunRecord {
    let mut record = ChildRunRecord::queued(
        child,
        parent,
        TurnId::new(),
        "scan",
        Utc::now() - chrono::Duration::minutes(minutes_ago),
    );
    record.status = status;
    record
}

#[test]
fn a_child_id_must_be_a_uuid() {
    let err = parse_child("ch_1").unwrap_err();
    assert_eq!(err.0.code, ArkErrorCode::ValidationError);
    assert!(err.0.message.contains("not a valid child id"));
}

#[test]
fn a_valid_child_id_round_trips() {
    let child = ChildId::new();
    assert_eq!(parse_child(&child.to_string()).unwrap(), child);
}

#[test]
fn a_missing_parent_is_a_validation_error_not_a_guess() {
    // Ownership is always re-checked against a parent, so an unscoped request
    // must fail loudly instead of reading every thread's children.
    let err = require_parent(&ChildRunsQuery::default()).unwrap_err();
    assert_eq!(err.0.code, ArkErrorCode::ValidationError);
    assert!(err.0.message.contains("parent_thread_id is required"));
}

#[test]
fn a_present_parent_is_parsed() {
    let parent = ThreadId::new();
    let query = ChildRunsQuery {
        thread_id: None,
        parent_thread_id: Some(parent.to_string()),
    };
    assert_eq!(require_parent(&query).unwrap(), parent);
}

#[test]
fn folding_keeps_the_latest_row_per_child() {
    // `children/runs.jsonl` is append-only: queued, running and completed rows
    // all exist for one child, and the panel must show the last one.
    let parent = ThreadId::new();
    let child = ChildId::new();
    let folded = fold_latest(vec![
        record(parent, child, ark_common::ChildRunStatus::Queued, 10),
        record(parent, child, ark_common::ChildRunStatus::Running, 5),
        record(parent, child, ark_common::ChildRunStatus::Completed, 1),
    ]);
    assert_eq!(folded.len(), 1);
    assert_eq!(folded[0].status, ark_common::ChildRunStatus::Completed);
}

#[test]
fn folding_orders_children_newest_first_with_a_stable_tiebreak() {
    let parent = ThreadId::new();
    let older = ChildId::new();
    let newer = ChildId::new();
    let folded = fold_latest(vec![
        record(parent, older, ark_common::ChildRunStatus::Completed, 30),
        record(parent, newer, ark_common::ChildRunStatus::Running, 1),
    ]);
    assert_eq!(folded[0].child_id, newer);
    assert_eq!(folded[1].child_id, older);

    // Same timestamp: the id decides, so two runs can never swap places between
    // refreshes and make the list flicker.
    let same = Utc::now();
    let mut a = record(parent, older, ark_common::ChildRunStatus::Completed, 0);
    let mut b = record(parent, newer, ark_common::ChildRunStatus::Completed, 0);
    a.created_at = same;
    b.created_at = same;
    let again = fold_latest(vec![b.clone(), a.clone()]);
    let reversed = fold_latest(vec![a, b]);
    assert_eq!(
        again.iter().map(|r| r.child_id).collect::<Vec<_>>(),
        reversed.iter().map(|r| r.child_id).collect::<Vec<_>>()
    );
}

#[test]
fn aggregates_count_every_terminal_status() {
    let parent = ThreadId::new();
    let mut failed = record(
        parent,
        ChildId::new(),
        ark_common::ChildRunStatus::Failed,
        5,
    );
    failed.tool_invocations = Some(2);
    let mut done = record(
        parent,
        ChildId::new(),
        ark_common::ChildRunStatus::Completed,
        4,
    );
    done.tool_invocations = Some(3);
    done.usage = Some(Usage::new(10, 5));
    let aggregates = aggregates_of(&[
        record(
            parent,
            ChildId::new(),
            ark_common::ChildRunStatus::Queued,
            3,
        ),
        record(
            parent,
            ChildId::new(),
            ark_common::ChildRunStatus::Running,
            2,
        ),
        record(
            parent,
            ChildId::new(),
            ark_common::ChildRunStatus::Aborted,
            1,
        ),
        failed,
        done,
    ]);
    assert_eq!(aggregates.queued, 1);
    assert_eq!(aggregates.running, 1);
    assert_eq!(aggregates.completed, 1);
    assert_eq!(aggregates.failed, 1);
    assert_eq!(aggregates.aborted, 1);
    assert_eq!(aggregates.tool_invocations, 5);
    assert_eq!(aggregates.usage.total_tokens, 15);
}

#[test]
fn a_child_that_never_reached_a_model_reports_no_tokens() {
    // A queued child has no usage sample. Summing a zero would look like a real
    // measurement of a free run, which is exactly what the design forbids.
    let parent = ThreadId::new();
    let aggregates = aggregates_of(&[record(
        parent,
        ChildId::new(),
        ark_common::ChildRunStatus::Queued,
        1,
    )]);
    assert_eq!(aggregates.usage.total_tokens, 0);
    assert_eq!(aggregates.usage.cache_hit_rate, None);
}

#[test]
fn a_summary_payload_carries_the_child_identity_and_real_usage() {
    let parent = ThreadId::new();
    let child = ChildId::new();
    let mut source = record(parent, child, ark_common::ChildRunStatus::Completed, 1);
    source.summary = Some("done".into());
    source.tool_invocations = Some(7);
    source.usage = Some(Usage::new(20, 10));
    source.resume_count = Some(2);
    let summary = summary_of_record(&source);
    assert_eq!(summary.id, child);
    assert_eq!(summary.parent_thread_id, parent);
    assert_eq!(summary.status, ark_common::ChildRunStatus::Completed);
    assert_eq!(summary.summary.as_deref(), Some("done"));
    assert_eq!(summary.tool_invocations, Some(7));
    assert_eq!(summary.resume_count, Some(2));
    assert_eq!(summary.usage.map(|u| u.total_tokens), Some(30));
}

#[test]
fn the_summary_serializes_with_the_workspace_wire_naming() {
    // The whole contract is snake_case, child runs included; the renderer
    // consumes generated types, so a drift here is a TS compile error too.
    let parent = ThreadId::new();
    let child = ChildId::new();
    let summary = summary_of_record(&record(
        parent,
        child,
        ark_common::ChildRunStatus::Completed,
        1,
    ));
    let json = serde_json::to_value(&summary).unwrap();
    assert!(json.get("parent_thread_id").is_some(), "{json}");
    assert!(json.get("parent_turn_id").is_some(), "{json}");
    assert!(json.get("created_at").is_some(), "{json}");
    assert_eq!(json["id"], serde_json::json!(child.to_string()));
    assert!(json.get("parentThreadId").is_none());
}

#[test]
fn a_manual_resume_has_its_own_control_id_but_keeps_the_child_and_thread() {
    let parent = ThreadId::new();
    let child = ChildId::new();
    let original = record(parent, child, ark_common::ChildRunStatus::Failed, 1);
    let first = manual_resume_request(original.clone(), "retry".into());
    let next = manual_resume_request(original.clone(), "again".into());
    assert_eq!(first.parent_thread_id, parent);
    assert_eq!(first.resume_child_id, Some(child));
    assert_ne!(first.parent_turn_id, original.parent_turn_id);
    assert_ne!(first.parent_turn_id, next.parent_turn_id);
}

#[test]
fn a_resume_without_a_message_is_a_validation_error() {
    // The resume contract is "send this child another message": an empty body
    // must fail loudly instead of replaying the recorded task, which is what
    // made an interrupted child re-run the work the user was redirecting.
    let child = ChildId::new();
    let err = required_resume_text(child, None).unwrap_err();
    assert_eq!(err.0.code, ArkErrorCode::ValidationError);
    assert!(
        err.0.message.contains("requires a non-empty"),
        "{}",
        err.0.message
    );

    let missing = serde_json::from_str::<ResumeChildRequest>("{}").unwrap();
    let err = required_resume_text(child, Some(Json(missing))).unwrap_err();
    assert_eq!(err.0.code, ArkErrorCode::ValidationError);

    let blank = required_resume_text(
        child,
        Some(Json(ResumeChildRequest {
            text: "   ".to_string(),
        })),
    )
    .unwrap_err();
    assert_eq!(blank.0.code, ArkErrorCode::ValidationError);
}

#[test]
fn a_resume_message_is_trimmed_and_kept() {
    let child = ChildId::new();
    let text = required_resume_text(
        child,
        Some(Json(ResumeChildRequest {
            text: "  only the parser  ".to_string(),
        })),
    )
    .unwrap();
    assert_eq!(text, "only the parser");
}
