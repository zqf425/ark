use super::*;

/// A folded tool item as the store projects it: one `ToolCall` entry whose
/// payload embeds the result (see `apply_tool_finished`).
/// Make a folded ThreadItem from the call id, tool name, optional output and ItemStatus.
pub(super) fn tool_item(
    call_id: &str,
    tool: &str,
    output: Option<&str>,
    status: ark_contract::item::ItemStatus,
) -> ark_contract::ThreadItem {
    let mut item =
        ark_contract::ThreadItem::new(TurnId::new(), ark_contract::item::ItemKind::ToolCall);
    item.status = status;
    item.tool = Some(ark_contract::item::ToolPayload {
        call_id: call_id.into(),
        tool: tool.into(),
        arguments: Some(serde_json::json!({"path": "a.txt"})),
        output: output.map(Into::into),
        ok: Some(status == ark_contract::item::ItemStatus::Completed),
        duration_ms: None,
        round: None,
        round_index: None,
    });
    item
}

#[test]
fn paired_tool_rows_fold_into_the_assistant_history() {
    let items = vec![
        ark_contract::ThreadItem::new(TurnId::new(), ark_contract::item::ItemKind::UserMessage)
            .with_text("hi")
            .completed(),
        ark_contract::ThreadItem::new(
            TurnId::new(),
            ark_contract::item::ItemKind::AssistantMessage,
        )
        .with_text("calling")
        .completed(),
        tool_item(
            "c1",
            "read",
            Some("file body"),
            ark_contract::item::ItemStatus::Completed,
        ),
    ];
    assert_eq!(
        conversation_history(&items),
        vec![
            ModelMessage::user("hi"),
            ModelMessage::assistant_with_tool_calls(
                "calling",
                vec![ark_ports::ToolCallRef {
                    call_id: "c1".into(),
                    name: "read".into(),
                    arguments: serde_json::json!({"path": "a.txt"}),
                }],
            ),
            ModelMessage {
                role: ModelRole::Tool,
                images: Vec::new(),
                content: "file body".into(),
                tool_call_id: Some("c1".into()),
                name: Some("read".into()),
                tool_calls: Vec::new(),
            },
        ]
    );
}

#[test]
fn non_terminal_tool_items_are_not_replayed() {
    let streaming = tool_item(
        "c1",
        "read",
        None,
        ark_contract::item::ItemStatus::Streaming,
    );
    assert_eq!(conversation_history(&[streaming]), Vec::new());
}

#[test]
fn failed_tool_results_without_output_still_report_failure() {
    let failed = tool_item("c1", "bash", None, ark_contract::item::ItemStatus::Failed);
    let history = conversation_history(&[failed]);
    assert_eq!(history.len(), 2);
    assert_eq!(history[1].content.trim(), "Error: tool execution failed");
    assert_eq!(history[1].tool_call_id.as_deref(), Some("c1"));
}

#[test]
fn oversized_tool_output_replays_the_bounded_projection() {
    let big = "x".repeat(20 * 1024);
    let item = tool_item(
        "c1",
        "read",
        Some(&big),
        ark_contract::item::ItemStatus::Completed,
    );
    let item_id = item.item_id;
    let history = conversation_history(&[item]);
    // Same projection the live turn appended, so the next turn's prefix keeps
    // matching the previous request.
    assert_eq!(
        history[1].content,
        ark_agent::project_tool_output_with_ref(&big, Some(item_id))
    );
    assert!(history[1].content.len() <= ark_agent::TOOL_OUTPUT_BUDGET_BYTES);
    assert!(history[1].content.contains("tool output truncated"));
    assert!(history[1].content.contains("read_tool_output"));
}

#[test]
fn tool_history_keeps_the_time_order_of_items() {
    let items = vec![
        ark_contract::ThreadItem::new(TurnId::new(), ark_contract::item::ItemKind::UserMessage)
            .with_text("q1")
            .completed(),
        tool_item(
            "c1",
            "read",
            Some("r1"),
            ark_contract::item::ItemStatus::Completed,
        ),
        ark_contract::ThreadItem::new(
            TurnId::new(),
            ark_contract::item::ItemKind::AssistantMessage,
        )
        .with_text("answer")
        .completed(),
        ark_contract::ThreadItem::new(TurnId::new(), ark_contract::item::ItemKind::UserMessage)
            .with_text("q2")
            .completed(),
    ];
    let history = conversation_history(&items);
    let roles: Vec<ModelRole> = history.iter().map(|m| m.role).collect();
    assert_eq!(
        roles,
        vec![
            ModelRole::User,
            ModelRole::Assistant,
            ModelRole::Tool,
            ModelRole::Assistant,
            ModelRole::User
        ]
    );
    // The tool call has no leading assistant text, so it lands on a
    // synthetic empty-content assistant row before its result.
    assert_eq!(history[1].content, "");
    assert_eq!(history[2].content, "r1");
    assert_eq!(history[3].content, "answer");
}
