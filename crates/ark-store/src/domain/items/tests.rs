use super::*;

fn turn() -> TurnId {
    TurnId::new()
}

#[test]
fn keyed_ids_are_stable_and_distinct() {
    let a = keyed_item_id("tool_call:c1");
    let b = keyed_item_id("tool_call:c1");
    let c = keyed_item_id("tool_call:c2");
    assert_eq!(a, b);
    assert_ne!(a, c);
    assert_eq!(a.to_string().len(), 36);
}

#[test]
fn text_deltas_accumulate_into_one_item() {
    let turn = turn();
    let item = ItemId::new();
    let now = Utc::now();
    let thread = ark_common::ThreadId::new();
    let events = vec![
        RuntimeEvent::AssistantTextDelta {
            seq: 1,
            thread_id: thread,
            turn_id: turn,
            item_id: item,
            timestamp: now,
            delta: "he".into(),
        },
        RuntimeEvent::AssistantTextDelta {
            seq: 2,
            thread_id: thread,
            turn_id: turn,
            item_id: item,
            timestamp: now,
            delta: "llo".into(),
        },
    ];
    let items = project_items(&events);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].text.as_deref(), Some("hello"));
    assert_eq!(items[0].status, ItemStatus::Streaming);
    assert_eq!(items[0].kind, ItemKind::AssistantMessage);
}

#[test]
fn tool_lifecycle_folds_into_one_completed_item() {
    let turn = turn();
    let thread = ark_common::ThreadId::new();
    let now = Utc::now();
    let events = vec![
        RuntimeEvent::ToolCallStarted {
            seq: 1,
            thread_id: thread,
            turn_id: turn,
            item_id: None,
            timestamp: now,
            call_id: "call_1".into(),
            tool: "read".into(),
            arguments: serde_json::json!({ "path": "src/main.rs" }),
            round: Some(1),
            round_index: Some(0),
        },
        RuntimeEvent::ToolCallFinished {
            seq: 2,
            thread_id: thread,
            turn_id: turn,
            item_id: None,
            timestamp: now,
            call_id: "call_1".into(),
            tool: "read".into(),
            ok: true,
            duration_ms: 12,
            output: "fn main() {}".into(),
            detail: None,
        },
    ];
    let items = project_items(&events);
    assert_eq!(items.len(), 1);
    let tool = items[0].tool.as_ref().expect("tool payload");
    assert_eq!(tool.tool, "read");
    assert_eq!(
        tool.arguments,
        Some(serde_json::json!({ "path": "src/main.rs" }))
    );
    assert_eq!(tool.output.as_deref(), Some("fn main() {}"));
    assert_eq!(tool.ok, Some(true));
    assert_eq!(tool.duration_ms, Some(12));
    assert_eq!(items[0].status, ItemStatus::Completed);
}

#[test]
fn approvals_and_user_input_keep_their_prompt_text() {
    let turn = turn();
    let thread = ark_common::ThreadId::new();
    let now = Utc::now();
    let events = vec![
        RuntimeEvent::ApprovalRequested {
            seq: 1,
            thread_id: thread,
            turn_id: turn,
            timestamp: now,
            approval_id: "ap_1".into(),
            tool: "bash".into(),
            summary: "run rm".into(),
        },
        RuntimeEvent::UserInputRequested {
            seq: 2,
            thread_id: thread,
            turn_id: turn,
            item_id: None,
            timestamp: now,
            request_id: "ui_1".into(),
            prompt: "which file?".into(),
        },
    ];
    let items = project_items(&events);
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].kind, ItemKind::Approval);
    assert_eq!(items[0].text.as_deref(), Some("run rm"));
    assert_eq!(items[1].kind, ItemKind::UserInput);
    assert_eq!(items[1].text.as_deref(), Some("which file?"));
}

#[test]
fn an_answered_user_input_keeps_one_row_with_its_call_identity() {
    let turn = turn();
    let thread = ark_common::ThreadId::new();
    let now = Utc::now();
    let item_id = ark_common::keyed_item_id("user_input:ui_1");
    let events = vec![
        RuntimeEvent::UserInputRequested {
            seq: 1,
            thread_id: thread,
            turn_id: turn,
            item_id: Some(item_id),
            timestamp: now,
            request_id: "ui_1".into(),
            prompt: "which file?".into(),
        },
        RuntimeEvent::UserInputResolved {
            seq: 2,
            thread_id: thread,
            turn_id: turn,
            item_id: Some(item_id),
            timestamp: now,
            request_id: "ui_1".into(),
            answer: "b.rs".into(),
        },
        RuntimeEvent::ToolCallStarted {
            seq: 3,
            thread_id: thread,
            turn_id: turn,
            item_id: Some(item_id),
            timestamp: now,
            call_id: "call_ask".into(),
            tool: "request_user_input".into(),
            arguments: serde_json::json!({ "prompt": "which file?" }),
            round: Some(2),
            round_index: Some(0),
        },
        RuntimeEvent::ToolCallFinished {
            seq: 4,
            thread_id: thread,
            turn_id: turn,
            item_id: Some(item_id),
            timestamp: now,
            call_id: "call_ask".into(),
            tool: "request_user_input".into(),
            ok: true,
            duration_ms: 0,
            output: "b.rs".into(),
            detail: None,
        },
    ];

    let items = project_items(&events);
    assert_eq!(items.len(), 1, "one gate must stay one transcript card");
    assert_eq!(items[0].kind, ItemKind::UserInput);
    assert_eq!(items[0].text.as_deref(), Some("b.rs"));
    assert_eq!(items[0].status, ItemStatus::Completed);
    let tool = items[0].tool.as_ref().expect("call payload");
    assert_eq!(tool.call_id, "call_ask");
    assert_eq!(tool.tool, "request_user_input");
    assert_eq!(tool.round, Some(2));
    assert_eq!(tool.round_index, Some(0));
}

#[test]
fn projected_events_use_the_supplied_item_id() {
    let turn = turn();
    let thread = ark_common::ThreadId::new();
    let now = Utc::now();
    let supplied = ItemId::new();
    let events = vec![
        RuntimeEvent::ToolCallStarted {
            seq: 1,
            thread_id: thread,
            turn_id: turn,
            item_id: Some(supplied),
            timestamp: now,
            call_id: "call_1".into(),
            tool: "read".into(),
            arguments: serde_json::json!({ "path": "src/main.rs" }),
            round: None,
            round_index: None,
        },
        RuntimeEvent::UserInputRequested {
            seq: 2,
            thread_id: thread,
            turn_id: turn,
            item_id: Some(ItemId::new()),
            timestamp: now,
            request_id: "ui_1".into(),
            prompt: "which file?".into(),
        },
        RuntimeEvent::TurnFailed {
            seq: 3,
            thread_id: thread,
            turn_id: turn,
            item_id: Some(ItemId::new()),
            timestamp: now,
            message: "failed".into(),
            model_request_failed: false,
        },
    ];

    let items = project_items(&events);

    assert_eq!(items[0].item_id, supplied);
}

#[test]
fn legacy_projected_events_fall_back_to_stable_ids() {
    let turn = turn();
    let thread = ark_common::ThreadId::new();
    let event = RuntimeEvent::ToolCallFinished {
        seq: 1,
        thread_id: thread,
        turn_id: turn,
        item_id: None,
        timestamp: Utc::now(),
        call_id: "legacy_call".into(),
        tool: "read".into(),
        ok: true,
        duration_ms: 1,
        output: "contents".into(),
        detail: None,
    };
    let json = serde_json::to_value(event).unwrap();
    assert!(json.get("item_id").is_none());
    let event: RuntimeEvent = serde_json::from_value(json).unwrap();

    let items = project_items(&[event]);

    assert_eq!(items[0].item_id, keyed_item_id("tool_call:legacy_call"));
}

#[test]
fn errors_are_attributed_to_the_current_turn() {
    let turn = turn();
    let thread = ark_common::ThreadId::new();
    let now = Utc::now();
    let events = vec![
        RuntimeEvent::TurnStarted {
            auto_recovery: 0,
            seq: 1,
            thread_id: thread,
            turn_id: turn,
            timestamp: now,
            auto_continuation: false,
            attachment_ids: Vec::new(),
            attachment_outcomes: Vec::new(),
        },
        RuntimeEvent::Error {
            seq: 2,
            thread_id: thread,
            timestamp: now,
            code: ark_common::ArkErrorCode::ModelRequestFailed,
            message: "502".into(),
        },
    ];
    let items = project_items(&events);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].turn_id, turn);
    assert_eq!(items[0].status, ItemStatus::Failed);
}

#[test]
fn turn_failed_folds_into_one_durable_error_item() {
    // The terminal failure is the interruption point the renderer shows
    // inline: exactly one `error` item per failed turn, attributed to that
    // turn and replay-stable through the deterministic id.
    let turn = turn();
    let thread = ark_common::ThreadId::new();
    let now = Utc::now();
    let events = vec![
        RuntimeEvent::TurnStarted {
            auto_recovery: 0,
            seq: 1,
            thread_id: thread,
            turn_id: turn,
            timestamp: now,
            auto_continuation: false,
            attachment_ids: Vec::new(),
            attachment_outcomes: Vec::new(),
        },
        RuntimeEvent::TurnFailed {
            seq: 2,
            thread_id: thread,
            turn_id: turn,
            item_id: None,
            timestamp: now,
            message: "turn budget: max model rounds reached".into(),
            model_request_failed: false,
        },
    ];
    let items = project_items(&events);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].kind, ItemKind::Error);
    assert_eq!(items[0].turn_id, turn);
    assert_eq!(items[0].status, ItemStatus::Failed);
    assert_eq!(
        items[0].text.as_deref(),
        Some("turn budget: max model rounds reached")
    );

    // Replaying the same log (a restart rebuild) produces identical rows.
    let replayed = project_items(&events);
    assert_eq!(replayed, items);
}

#[test]
fn turn_aborted_projects_no_error_item() {
    // An abort is a deliberate user action, not a failure: no error row.
    let turn = turn();
    let thread = ark_common::ThreadId::new();
    let now = Utc::now();
    let events = vec![RuntimeEvent::TurnAborted {
        seq: 1,
        thread_id: thread,
        turn_id: turn,
        timestamp: now,
        reason: "user requested".into(),
    }];
    assert!(project_items(&events).is_empty());
}

#[test]
fn fold_of_snapshots_matches_the_projector_output() {
    let turn = turn();
    let thread = ark_common::ThreadId::new();
    let now = Utc::now();
    let item = ItemId::new();
    let events = vec![
        RuntimeEvent::AssistantTextDelta {
            seq: 1,
            thread_id: thread,
            turn_id: turn,
            item_id: item,
            timestamp: now,
            delta: "a".into(),
        },
        RuntimeEvent::AssistantTextDelta {
            seq: 2,
            thread_id: thread,
            turn_id: turn,
            item_id: item,
            timestamp: now,
            delta: "b".into(),
        },
    ];
    let mut projector = ItemProjector::new();
    let mut snapshots = Vec::new();
    for event in &events {
        if let Some(snapshot) = projector.apply(event) {
            snapshots.push(snapshot);
        }
    }
    assert_eq!(fold_item_snapshots(snapshots), project_items(&events));
}

#[test]
fn unrelated_events_project_to_nothing() {
    let thread = ark_common::ThreadId::new();
    let events = vec![RuntimeEvent::Heartbeat {
        seq: 1,
        thread_id: thread,
        timestamp: Utc::now(),
    }];
    assert!(project_items(&events).is_empty());
}
