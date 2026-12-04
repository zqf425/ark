use super::*;

#[test]
fn dynamic_system_context_survives_repeated_compaction() {
    let mut reactor = reactor(Arc::new(MemoryWriter::new()));
    reactor.history = vec![
        ModelMessage::system("static prefix"),
        ModelMessage::user("Goal: preserve the original task"),
        ModelMessage::assistant("old answer"),
        ModelMessage::system("project instructions: always run cargo fmt"),
        ModelMessage::system("user memory: deploy target is staging"),
        ModelMessage::user("recent request"),
        ModelMessage::assistant("recent answer"),
    ];

    reactor.compact_history(2);
    reactor.history.push(ModelMessage::user("new request"));
    reactor.history.push(ModelMessage::assistant("new answer"));
    reactor.compact_history(2);

    for context in [
        "static prefix",
        "project instructions: always run cargo fmt",
        "user memory: deploy target is staging",
    ] {
        assert_eq!(
            reactor
                .history
                .iter()
                .filter(|message| message.content == context)
                .count(),
            1,
            "protected context must survive every rebuild: {context}"
        );
    }
    assert!(reactor.history.iter().any(|message| {
        message.content.starts_with("[context checkpoint")
            && message.content.contains("preserve the original task")
    }));
}

#[test]
fn compaction_budget_includes_tools_dynamic_context_and_staged_steering() {
    let mut reactor = reactor(Arc::new(MemoryWriter::new()));
    reactor.machine = TurnMachine::new(crate::domain::TurnLimits {
        context_limit_tokens: 3_000,
        ..crate::domain::TurnLimits::tiny()
    });
    reactor.tools_schema = vec![serde_json::json!({
        "name": "read",
        "description": "schema ".repeat(200),
    })];
    let queue = Arc::new(SteerQueue::new());
    queue.push("steering ".repeat(160));
    reactor = reactor.with_steering(queue);
    reactor.drain_steering();
    let oversized = "oversized-tail-marker ".repeat(400);
    reactor.history = vec![
        ModelMessage::system("static prefix"),
        ModelMessage::user("old request"),
        ModelMessage::assistant("old answer"),
        ModelMessage::system("dynamic-context ".repeat(160)),
        ModelMessage::user(&oversized),
        ModelMessage::assistant("latest answer"),
    ];

    let (removed, _) = reactor.compact_history(2);

    assert!(removed > 0);
    assert!(!reactor
        .history
        .iter()
        .any(|message| message.content == oversized));
    assert!(reactor
        .history
        .iter()
        .any(|message| message.content == "latest answer"));
    assert!(TokenEstimator::new().estimate_request(&reactor.request()) < 3_000);
}

#[test]
fn provider_usage_calibrates_the_turn_token_estimator() {
    let mut reactor = reactor(Arc::new(MemoryWriter::new()));
    reactor.last_prompt_estimate = 2_000;

    reactor.calibrate_token_estimate(3_000);

    assert_eq!(reactor.last_actual_prompt_tokens, Some(3_000));
    assert!((reactor.token_scale - 1.125).abs() < f64::EPSILON);
}

#[tokio::test]
async fn microcompaction_shortens_stale_successful_tool_outputs_only() {
    let writer = Arc::new(MemoryWriter::new());
    let mut reactor = reactor(writer);
    reactor.machine = TurnMachine::new(crate::domain::TurnLimits {
        context_limit_tokens: 2_000,
        ..crate::domain::TurnLimits::tiny()
    });
    let call = |id: &str| {
        ModelMessage::assistant_with_tool_calls(
            "",
            vec![ToolCallRef {
                call_id: id.into(),
                name: "bash".into(),
                arguments: serde_json::json!({ "command": "run" }),
            }],
        )
    };
    reactor.history = vec![
        call("c1"),
        tool_message("c1", "bash", &"old-success ".repeat(2_000)),
        call("c2"),
        tool_message("c2", "bash", &"recent-success ".repeat(2_000)),
        call("c3"),
        tool_message("c3", "bash", &"newest-success ".repeat(2_000)),
        call("c4"),
        tool_message("c4", "bash", &"newest-failure ".repeat(2_000)),
    ];

    reactor.compact(1).await.unwrap();

    assert!(reactor.history[1].content.contains("microcompacted"));
    assert!(!reactor.history[3].content.contains("microcompacted"));
    assert!(!reactor.history[5].content.contains("microcompacted"));
    assert!(!reactor.history[7].content.contains("microcompacted"));
    assert!(HistoryHygiene::new().is_legal(&reactor.history));
}

#[tokio::test]
async fn microcompaction_that_recovers_headroom_skips_full_checkpoint() {
    let writer = Arc::new(MemoryWriter::new());
    let mut reactor = reactor(writer.clone());
    reactor.machine = TurnMachine::new(crate::domain::TurnLimits {
        context_limit_tokens: 20_000,
        ..crate::domain::TurnLimits::tiny()
    });
    for index in 0..4 {
        reactor
            .history
            .push(ModelMessage::assistant_with_tool_calls(
                "",
                vec![ToolCallRef {
                    call_id: format!("c{index}"),
                    name: "bash".into(),
                    arguments: serde_json::json!({ "command": "run" }),
                }],
            ));
        reactor.history.push(tool_message(
            &format!("c{index}"),
            "bash",
            &"payload ".repeat(3_000),
        ));
    }
    assert!(TokenEstimator::new().estimate_request(&reactor.request()) > 20_000);

    reactor.compact(1).await.unwrap();

    assert!(!reactor
        .history
        .iter()
        .any(|message| message.content.starts_with("[context checkpoint")));
    assert!(reactor.history[1].content.contains("microcompacted"));
    let completed = writer
        .recorded()
        .into_iter()
        .find_map(|event| match event {
            ark_contract::RuntimeEvent::CompactionCompleted {
                removed_items,
                microcompacted_tool_outputs,
                prompt_tokens_after,
                ..
            } => Some((
                removed_items,
                microcompacted_tool_outputs,
                prompt_tokens_after,
            )),
            _ => None,
        })
        .expect("compaction completion");
    assert_eq!(
        completed,
        (0, 1, reactor.machine().progress().prompt_estimate)
    );
    assert!(completed.2 < 20_000);
}

#[test]
fn checkpoint_chain_counts_only_new_failure_occurrences() {
    let mut reactor = reactor(Arc::new(MemoryWriter::new()));
    reactor.history = vec![
        ModelMessage::system("static prefix"),
        ModelMessage::assistant_with_tool_calls(
            "",
            vec![ToolCallRef {
                call_id: "c1".to_string(),
                name: "bash".to_string(),
                arguments: serde_json::json!({ "command": "cargo test" }),
            }],
        ),
        tool_message("c1", "bash", "Error: exit status 101"),
        ModelMessage::user("keep this request"),
    ];
    reactor.compact_history(1);
    reactor
        .history
        .push(ModelMessage::assistant_with_tool_calls(
            "",
            vec![ToolCallRef {
                call_id: "c2".to_string(),
                name: "bash".to_string(),
                arguments: serde_json::json!({ "command": "cargo test" }),
            }],
        ));
    reactor
        .history
        .push(tool_message("c2", "bash", "Error: exit status 101"));
    reactor.history.push(ModelMessage::user("newest request"));

    reactor.compact_history(1);

    let checkpoint = reactor
        .history
        .iter()
        .find(|message| message.content.starts_with("[context checkpoint"))
        .expect("checkpoint");
    assert!(checkpoint.content.contains("(repeated x2)"));
    assert!(!checkpoint.content.contains("(repeated x3)"));
    assert!(checkpoint.content.contains("bash(command=cargo test)"));
}

#[test]
fn retained_failure_tail_is_not_counted_again_at_the_next_boundary() {
    let mut reactor = reactor(Arc::new(MemoryWriter::new()));
    reactor.history = vec![
        ModelMessage::system("static prefix"),
        ModelMessage::user("request before the failed call"),
        ModelMessage::assistant_with_tool_calls(
            "",
            vec![ToolCallRef {
                call_id: "c1".to_string(),
                name: "bash".to_string(),
                arguments: serde_json::json!({ "command": "cargo test" }),
            }],
        ),
        tool_message("c1", "bash", "Error: exit status 101"),
    ];

    reactor.compact_history(2);
    let first = reactor
        .history
        .iter()
        .find(|message| message.content.starts_with("[context checkpoint"))
        .expect("first checkpoint");
    assert!(first
        .content
        .contains("[retained tail already summarized: 2; fingerprint: "));
    reactor.history.push(ModelMessage::user("new request"));

    reactor.compact_history(1);

    let checkpoint = reactor
        .history
        .iter()
        .find(|message| message.content.starts_with("[context checkpoint"))
        .expect("second checkpoint");
    assert!(checkpoint.content.contains("Error: exit status 101"));
    assert!(!checkpoint.content.contains("(repeated x2)"));
    assert!(checkpoint.content.contains("new request"));
}

#[test]
fn replayed_suffix_is_not_skipped_by_the_previous_tail_fingerprint() {
    let mut reactor = reactor(Arc::new(MemoryWriter::new()));
    reactor.history = vec![
        ModelMessage::system("static prefix"),
        ModelMessage::user("request before the failed call"),
        ModelMessage::assistant_with_tool_calls(
            "",
            vec![ToolCallRef {
                call_id: "c1".to_string(),
                name: "bash".to_string(),
                arguments: serde_json::json!({ "command": "cargo test" }),
            }],
        ),
        tool_message("c1", "bash", "Error: exit status 101"),
    ];
    reactor.compact_history(2);
    let checkpoint = reactor
        .history
        .iter()
        .find(|message| message.content.starts_with("[context checkpoint"))
        .expect("checkpoint")
        .clone();

    reactor.history = vec![
        checkpoint,
        ModelMessage::user("first request after replay"),
        ModelMessage::assistant("answer after replay"),
    ];
    reactor.compact_history(1);

    let checkpoint = reactor
        .history
        .iter()
        .find(|message| message.content.starts_with("[context checkpoint"))
        .expect("replayed checkpoint");
    assert!(checkpoint.content.contains("first request after replay"));
    assert!(checkpoint.content.contains("Error: exit status 101"));
    assert!(!checkpoint.content.contains("(repeated x2)"));
}
