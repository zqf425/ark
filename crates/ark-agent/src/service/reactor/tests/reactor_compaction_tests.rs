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
fn replay_counts_a_new_failure_identical_to_the_previous_retained_tail() {
    let mut live = reactor(Arc::new(MemoryWriter::new()));
    let failure = "Error: build failed";
    live.history = vec![ModelMessage::user("build it"), ModelMessage::user(failure)];
    let (_, boundary, _) = live.compact_history(1);
    let boundary = boundary.unwrap();
    let turn = TurnId::new();
    let replay = crate::context::model_history(&[
        ThreadItem::new(turn, ItemKind::Notice)
            .with_text(boundary.clone())
            .with_marker(ark_contract::ItemMarker::ContextCheckpoint)
            .completed(),
        ThreadItem::new(TurnId::new(), ItemKind::UserMessage)
            .with_text(failure)
            .completed(),
    ]);
    assert_eq!(replay[0].content, boundary);

    let manual = crate::context::ContextCheckpoint::from_compaction_history(&replay);
    assert!(manual
        .render()
        .contains("Error: build failed (repeated x2)"));
    let mut next = reactor(Arc::new(MemoryWriter::new()));
    next.history = replay;
    next.history.push(ModelMessage::assistant("trying again"));
    let (_, checkpoint, _) = next.compact_history(1);
    assert!(checkpoint
        .unwrap()
        .contains("Error: build failed (repeated x2)"));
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
async fn an_unfoldable_rejected_prompt_keeps_the_provider_lower_bound() {
    let writer = Arc::new(MemoryWriter::new());
    let mut r = reactor(writer.clone());
    r.history = vec![ModelMessage::user("short but rejected")];
    r.last_prompt_estimate = r.estimate_live_prompt();
    let rejection = r.failure_input("maximum context length exceeded".into());
    assert!(matches!(
        step(TurnState::AwaitingModel, &rejection),
        Action::Compact { .. }
    ));
    let local = r.estimate_live_prompt();
    assert!(local < r.machine.limits().context_limit_tokens);

    let result = r.compact(1).await.unwrap();
    assert_eq!(
        step(TurnState::Compacting, &result),
        Action::Finish {
            outcome: TurnOutcome::failed(BudgetVerdict::ContextExhausted.message().unwrap())
        }
    );
    assert_eq!(r.machine.progress().compactions, 1);
    assert!(writer.recorded().iter().any(|event| matches!(event,
        RuntimeEvent::CompactionCompleted {
            checkpoint_chars: 0, prompt_tokens_before, prompt_tokens_after, ..
        } if *prompt_tokens_before == local && *prompt_tokens_after == local
    )));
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
fn tail_budget_falls_back_to_the_last_complete_group_if_a_declaration_does_not_fit() {
    let mut r = reactor(Arc::new(MemoryWriter::new()));
    let recent = ModelMessage::user("inspect the result");
    r.history = vec![
        ModelMessage::user("create the file"),
        ModelMessage::assistant_with_tool_calls(
            "",
            vec![ToolCallRef {
                call_id: "write-1".into(),
                name: "write".into(),
                arguments: serde_json::json!({"content": "x".repeat(12_000)}),
            }],
        ),
        tool_message("write-1", "write", "ok"),
        recent.clone(),
    ];
    let (removed, checkpoint, shortened) = r.compact_history(2);
    assert_eq!(removed, 3);
    assert_eq!(shortened, 0);
    assert!(checkpoint.is_some());
    assert_eq!(&r.history[1..], &[recent]);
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
    assert!(reactor.estimator().estimate_request(&reactor.request()) <= 2000 - 1024);
}

#[test]
fn compaction_counts_staged_child_results_once_when_planning_the_tail() {
    let mut r = reactor(Arc::new(MemoryWriter::new()));
    r.machine = TurnMachine::new(crate::domain::TurnLimits {
        context_limit_tokens: 6200,
        ..Default::default()
    });
    r.history = vec![ModelMessage::system("rules")];
    for i in 0..12 {
        r.history.push(ModelMessage::user(format!(
            "old user {i} {}",
            "test ".repeat(270)
        )));
        r.history.push(ModelMessage::assistant(format!(
            "answer {i} {}",
            "text ".repeat(270)
        )));
    }
    r.history.push(ModelMessage::user("please continue"));
    for i in 0..8 {
        r.staged_notices.push(NoticeEntry {
            text: format!("[child result {i}] {}", "\u{5b8c}\u{6210}".repeat(192)),
            notification_ids: vec![format!("child:{i}")],
        });
    }

    let (removed, _, _) = r.compact_history(12);
    assert!(removed > 0);
    let actual = r.estimator().estimate_request(&r.request());
    assert!(actual <= 6200 - 1024, "actual request costs {actual}");
    assert_eq!(actual, r.estimate_live_prompt());
    assert_eq!(
        r.request()
            .messages
            .iter()
            .filter(|m| m.content.starts_with("[child result"))
            .count(),
        8
    );
    assert_eq!(r.staged_notices.len(), 8);
    assert!(r
        .history
        .iter()
        .all(|m| !m.content.starts_with("[child result")));
}

#[tokio::test]
async fn compaction_can_shrink_a_checkpoint_before_one_new_request_and_replay_it() {
    let writer = Arc::new(MemoryWriter::new());
    let mut r = reactor(writer.clone());
    r.machine = TurnMachine::new(crate::domain::TurnLimits {
        context_limit_tokens: 2000,
        ..Default::default()
    });
    let previous = (0..36)
        .map(|i| ModelMessage::user(format!("request {i} {}", "facts ".repeat(94))))
        .collect::<Vec<_>>();
    let old = crate::context::ContextCheckpoint::from_compaction_history(&previous).render();
    let new_request = ModelMessage::user("inspect the new workspace");
    r.history = vec![
        ModelMessage::system("rules"),
        ModelMessage::system(old),
        new_request.clone(),
    ];
    assert!(r.estimate_live_prompt() >= 2000);
    let input = r.compact(12).await.unwrap();
    assert!(matches!(
        step(crate::domain::TurnState::Compacting, &input),
        Action::CallModel { .. }
    ));
    assert!(r.estimate_live_prompt() <= 2000 - 1024);
    assert_eq!(r.history.last(), Some(&new_request));
    let items = writer
        .recorded()
        .into_iter()
        .filter_map(|event| match event {
            ark_contract::RuntimeEvent::ItemCreated { item, .. }
                if item.is_context_checkpoint() =>
            {
                Some(item)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let replay = crate::context::model_history(&items);
    assert_eq!(replay.len(), 1);
    assert!(replay[0].content.contains("request 0 "));
    assert!(replay[0].content.contains("inspect the new workspace"));
}

#[tokio::test]
async fn compaction_does_not_repeat_an_impossible_fold_or_persist_a_placeholder() {
    let writer = Arc::new(MemoryWriter::new());
    let mut r = reactor(writer.clone());
    r.machine = TurnMachine::new(crate::domain::TurnLimits {
        context_limit_tokens: 1200,
        ..Default::default()
    });
    r.history = vec![
        ModelMessage::user("first goal ".repeat(700)),
        ModelMessage::assistant("x".repeat(350)),
        ModelMessage::user("latest request ".repeat(11)),
    ];
    let original = r.history.clone();
    let input = r.compact(12).await.unwrap();
    assert_eq!(r.history, original);
    assert!(matches!(
        step(crate::domain::TurnState::Compacting, &input),
        Action::Finish { .. }
    ));
    assert!(!writer.recorded().iter().any(|event| matches!(event,
        ark_contract::RuntimeEvent::ItemCreated{item,..} if item.is_context_checkpoint())));
}

#[test]
fn compaction_many_failure_keys_keep_order_counts_and_absorbed_evidence() {
    let data = (1000..2000)
        .map(|i| format!("error: E{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let first = crate::context::ContextCheckpoint::from_compaction_history(&[
        ModelMessage::assistant(data),
        ModelMessage::assistant("error: E1999\nerror: E1999"),
    ])
    .render();
    assert!(first.contains("error: E1999 (repeated x3)"));
    assert!(first.find("error: E1998").unwrap() < first.find("error: E1999").unwrap());
    assert!(!first.contains("error: E1000"));
    let next = crate::context::ContextCheckpoint::from_compaction_history(&[
        ModelMessage::system(first),
        ModelMessage::assistant("error: E1999"),
    ])
    .render();
    assert!(next.contains("error: E1999 (repeated x4)"));
}

#[test]
fn compaction_bounds_a_structured_user_goal_without_reserving_it_twice() {
    let messages = [
        ModelMessage::user(format!("Goal: BEGIN-{}-END", "x".repeat(20_000))),
        ModelMessage::user("continue"),
    ];
    let checkpoint = crate::context::ContextCheckpoint::from_compaction_history(&messages);
    let estimator = TokenEstimator::new();
    let text = checkpoint.render_for_compaction(100, &estimator).unwrap();
    assert!(text.contains("BEGIN-") && text.contains("-END") && text.contains("continue"));
    assert!(estimator.estimate_text(&text) <= 100);
    assert_eq!(checkpoint.render_with_token_limit(0), "");
}
