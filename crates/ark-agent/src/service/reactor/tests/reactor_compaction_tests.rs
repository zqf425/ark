use super::compaction::is_context_overflow_error;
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
    let schema = vec![serde_json::json!({
        "name": "read",
        "description": "schema ".repeat(200),
    })];
    // The catalogue and its cached token costs must move together.
    reactor.tools_schema_cost = schema
        .iter()
        .map(TokenEstimator::tool_schema_cost)
        .collect();
    reactor.tools_schema = schema;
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

    let (removed, _, _) = reactor.compact_history(2);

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
    // One reading of a large prompt pins the multiplier: the heuristic error is
    // systematic, so smoothing it would leave the gate deciding on an estimate
    // the provider has already contradicted.
    assert!((reactor.token_scale - 1.5).abs() < f64::EPSILON);
}

#[test]
fn context_overflow_raises_the_multiplier_to_the_threshold() {
    let mut reactor = reactor(Arc::new(MemoryWriter::new()));
    reactor.machine = TurnMachine::new(crate::domain::TurnLimits {
        context_limit_tokens: 4_000,
        ..crate::domain::TurnLimits::tiny()
    });
    reactor.last_prompt_estimate = 2_000;

    reactor.note_context_overflow();

    // A rejection is a lower bound on the real size: the estimate that was
    // below the trigger point must now read as at-or-over it.
    assert!((reactor.token_scale - 2.0).abs() < f64::EPSILON);
}

#[test]
fn stale_tool_output_is_shortened_only_when_the_tail_does_not_fit() {
    let mut reactor = reactor(Arc::new(MemoryWriter::new()));
    reactor.machine = TurnMachine::new(crate::domain::TurnLimits {
        context_limit_tokens: 20_000,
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
    let oversized = "x".repeat(40_000);
    for index in 0..6 {
        reactor.history.push(call(&format!("c{index}")));
        let output = if index < 3 {
            oversized.clone()
        } else {
            "ok".to_string()
        };
        reactor
            .history
            .push(tool_message(&format!("c{index}"), "bash", &output));
    }

    let (removed, _, microcompacted) = reactor.compact_history(12);

    assert_eq!(microcompacted, 3, "only the stale results are shortened");
    // Shortening bought two more verbatim rows than folding them would have.
    assert_eq!(removed, 2);
    let tool_rows: Vec<&ModelMessage> = reactor
        .history
        .iter()
        .filter(|message| message.role == ModelRole::Tool)
        .collect();
    // The oldest shortened result is folded away with its call row; the other
    // two stay in the tail, which is exactly the point of shortening them.
    assert_eq!(
        tool_rows
            .iter()
            .filter(|message| message.content.contains("microcompacted"))
            .count(),
        2
    );
    assert!(tool_rows
        .iter()
        .rev()
        .take(3)
        .all(|message| message.content == "ok"));
    assert!(HistoryHygiene::new().is_legal(&reactor.history));
}

#[test]
fn a_tail_that_fits_keeps_every_tool_result_verbatim() {
    let mut reactor = reactor(Arc::new(MemoryWriter::new()));
    reactor.machine = TurnMachine::new(crate::domain::TurnLimits {
        context_limit_tokens: 20_000,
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
    for index in 0..6 {
        reactor.history.push(call(&format!("c{index}")));
        reactor.history.push(tool_message(
            &format!("c{index}"),
            "bash",
            &"x".repeat(40_000),
        ));
    }

    let (_, _, microcompacted) = reactor.compact_history(2);

    assert_eq!(microcompacted, 0);
    assert!(!reactor
        .history
        .iter()
        .any(|message| message.content.contains("microcompacted")));
}

#[tokio::test]
async fn microcompaction_still_writes_a_durable_boundary() {
    let writer = Arc::new(MemoryWriter::new());
    let mut reactor = reactor(writer.clone());
    reactor.machine = TurnMachine::new(crate::domain::TurnLimits {
        context_limit_tokens: 20_000,
        ..crate::domain::TurnLimits::tiny()
    });
    for index in 0..6 {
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
            &"payload ".repeat(5_000),
        ));
    }

    reactor.compact(12).await.unwrap();

    // Shortening never replaces the boundary: without a checkpoint the next turn
    // replays every oversized result and repeats the whole compaction.
    let completed = writer
        .recorded()
        .into_iter()
        .find_map(|event| match event {
            ark_contract::RuntimeEvent::CompactionCompleted {
                removed_items,
                microcompacted_tool_outputs,
                ..
            } => Some((removed_items, microcompacted_tool_outputs)),
            _ => None,
        })
        .expect("compaction completion");
    assert!(completed.0 > 0, "the fold must persist a boundary");
    assert_eq!(completed.1, 3);
    assert!(reactor
        .history
        .iter()
        .any(|message| message.content.starts_with("[context checkpoint")));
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

#[test]
fn only_a_window_answer_counts_as_a_context_overflow() {
    // Quota and field-length answers talk about size too; folding history for
    // either is an irreversible loss that buys nothing.
    assert!(!is_context_overflow_error(
        "429 Too Many Requests: too many tokens per minute"
    ));
    assert!(!is_context_overflow_error(
        "field 输入长度 exceeds the maximum length"
    ));
    assert!(!is_context_overflow_error(
        "please reduce the length of the completion"
    ));
    // A message that names the window is a window answer.
    assert!(is_context_overflow_error(
        "This model's maximum context length is 128000 tokens"
    ));
    assert!(is_context_overflow_error(
        "input length and `max_tokens` exceed context limit: 199398 + 8192 > 200000"
    ));
    assert!(is_context_overflow_error(
        "prompt is too long: 250000 tokens > 200000 maximum"
    ));
    assert!(is_context_overflow_error("输入长度超过最大上下文"));
}

#[test]
fn a_rejection_the_clamp_cannot_reach_still_reaches_the_gate() {
    let mut reactor = reactor(Arc::new(MemoryWriter::new()));
    reactor.machine = TurnMachine::new(crate::domain::TurnLimits {
        context_limit_tokens: 40_000,
        ..crate::domain::TurnLimits::tiny()
    });
    // A 20x under-report: the multiplier clamp cannot close that gap on its own.
    reactor.last_prompt_estimate = 2_000;

    reactor.note_context_overflow();

    assert!(
        reactor.machine.progress().prompt_estimate >= 40_000,
        "the provider already rejected this prefix, so the gate must see it"
    );
}

#[tokio::test]
async fn a_fold_cannot_rearm_consecutive_overflow_retries() {
    let mut reactor = reactor(Arc::new(MemoryWriter::new()));
    reactor.machine = TurnMachine::new(crate::domain::TurnLimits {
        context_limit_tokens: 3_000,
        ..crate::domain::TurnLimits::tiny()
    });
    reactor.history = vec![
        ModelMessage::system("static prefix"),
        ModelMessage::user("old request"),
        ModelMessage::assistant("old answer ".repeat(200)),
        ModelMessage::user("recent request"),
        ModelMessage::assistant("recent answer"),
    ];
    let rejection = "maximum context length exceeded";
    let first = reactor.failure_input(rejection.into());
    assert!(matches!(
        step(crate::domain::TurnState::AwaitingModel, &first),
        Action::Compact { .. }
    ));

    reactor.compact(2).await.expect("compaction");

    let second = reactor.failure_input(rejection.into());
    assert_eq!(
        step(crate::domain::TurnState::AwaitingModel, &second),
        Action::Finish {
            outcome: TurnOutcome::failed(rejection)
        }
    );
}

#[test]
fn checkpoint_yields_space_to_the_minimum_legal_tail() {
    let mut reactor = reactor(Arc::new(MemoryWriter::new()));
    reactor.machine = TurnMachine::new(crate::domain::TurnLimits {
        context_limit_tokens: 2000,
        ..crate::domain::TurnLimits::tiny()
    });
    let requests: Vec<_> = (0..40)
        .map(|i| format!("request {i} {}", "a".repeat(180)))
        .collect();
    let last = ModelMessage::assistant("z".repeat(900));
    reactor.history = vec![ModelMessage::user(requests.join("\n")), last.clone()];
    assert_eq!(reactor.compact_history(1).0, 1);
    assert_eq!(reactor.history.last().unwrap().content, last.content);
    assert!(reactor.estimate_request(&reactor.request()) <= 2000 - 1024);
}
