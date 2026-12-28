use super::ContextCheckpoint;
use ark_ports::{ModelMessage, ToolCallRef};

#[test]
fn many_single_line_messages_keep_recent_quotes_and_cross_line_pairings() {
    let mut rows: Vec<_> = (0..512)
        .map(|i| ModelMessage::assistant(format!("retain 'id-{i}' and 'shared'")))
        .collect();
    // The open quote shifts the pairing across the newline. Per-line and
    // whole-message scans each find one identifier the other cannot see.
    rows.push(ModelMessage::assistant("'open\n'local'paired'"));
    let rendered = ContextCheckpoint::from_messages(&rows).render();
    assert!(rendered.contains("- id-511"));
    assert!(rendered.contains("- local"));
    assert!(rendered.contains("- paired"));
}

#[test]
fn tool_evidence_keeps_typed_arguments_and_bounded_results() {
    let checkpoint = ContextCheckpoint::from_messages(&[
        ModelMessage::assistant_with_tool_calls(
            "",
            vec![ToolCallRef {
                call_id: "call-1".to_string(),
                name: "bash".to_string(),
                arguments: serde_json::json!({
                    "command": "cargo test -p ark-agent",
                    "cwd": "/repo",
                    "content": "bulk payload that must not be copied",
                }),
            }],
        ),
        ModelMessage {
            role: ark_ports::ModelRole::Tool,
            images: Vec::new(),
            content: format!("{}\nFINAL-DIGEST-42", "output ".repeat(500)),
            tool_call_id: Some("call-1".to_string()),
            name: Some("bash".to_string()),
            tool_calls: Vec::new(),
        },
    ]);

    let rendered = checkpoint.render();
    assert!(rendered.contains("[tool evidence]"));
    assert!(rendered.contains("bash(command=cargo test -p ark-agent, cwd=/repo)"));
    assert!(!rendered.contains("bulk payload"));
    assert!(rendered.contains("truncated"));
    assert!(rendered.contains("FINAL-DIGEST-42"));
}

#[test]
fn test_output_evidence_keeps_the_summary_line() {
    let checkpoint = ContextCheckpoint::from_messages(&[ModelMessage {
        role: ark_ports::ModelRole::Tool,
        images: Vec::new(),
        content: "running 12 tests...\ntest result: ok. 12 passed; 0 failed".into(),
        tool_call_id: Some("call-test".into()),
        name: Some("bash".into()),
        tool_calls: Vec::new(),
    }]);

    let rendered = checkpoint.render();
    assert!(
        rendered.contains("test result: ok. 12 passed"),
        "{rendered}"
    );
}

#[test]
fn overlong_single_line_user_request_keeps_both_ends() {
    let request = format!("BEGIN-{} END-{}", "a".repeat(2_000), "Z".repeat(2_000));
    let rendered = ContextCheckpoint::from_messages(&[ModelMessage::user(request)]).render();

    assert!(rendered.contains("BEGIN-"));
    assert!(rendered.contains("ZZZZ"));
    assert!(rendered.contains("[... truncated ...]"));
    assert!(rendered.lines().any(|line| line.chars().count() <= 242));
}

#[test]
fn overlong_failure_lines_keep_both_ends_and_still_collapse_on_absorption() {
    let failure = format!(
        "Error: BEGIN-{} END-{}",
        "a".repeat(2_000),
        "Z".repeat(2_000)
    );
    let first = ContextCheckpoint::from_texts([failure.as_str(), failure.as_str()]).render();
    assert!(first.contains("BEGIN-"), "{first}");
    assert!(first.contains("ZZZZ"), "{first}");
    assert!(first.contains("[... truncated ...]"), "{first}");
    assert!(first.contains("(repeated x2)"), "{first}");

    let second = ContextCheckpoint::from_messages(&[ModelMessage::system(first)]).render();
    assert!(second.contains("BEGIN-"), "{second}");
    assert!(second.contains("ZZZZ"), "{second}");
    assert_eq!(second.matches("Error: BEGIN-").count(), 1, "{second}");
    assert_eq!(second.matches("(repeated x2)").count(), 1, "{second}");
}

#[test]
fn json_tool_evidence_keeps_summary_fields() {
    let checkpoint = ContextCheckpoint::from_messages(&[ModelMessage {
        role: ark_ports::ModelRole::Tool,
        images: Vec::new(),
        content: r#"{"status":"ok","count":3,"path":"src/main.rs","payload":"x"}"#.into(),
        tool_call_id: Some("call-json".into()),
        name: Some("search".into()),
        tool_calls: Vec::new(),
    }]);

    let rendered = checkpoint.render();
    assert!(rendered.contains("status=ok"), "{rendered}");
    assert!(rendered.contains("count=3"), "{rendered}");
    assert!(rendered.contains("path=src/main.rs"), "{rendered}");
    assert!(!rendered.contains("payload"), "{rendered}");
}

#[test]
fn a_diagnostic_inside_a_successful_result_keeps_the_evidence() {
    // A search result quoting source lines that start with `error` is a
    // successful call: only the leading line decides whether the output is a
    // diagnostic, otherwise the evidence row the next model needs disappears.
    let checkpoint = ContextCheckpoint::from_messages(&[ModelMessage {
        role: ark_ports::ModelRole::Tool,
        images: Vec::new(),
        content: "3 matches\nerror: mismatched types in src/a.rs\nsrc/b.rs:40: ok".into(),
        tool_call_id: Some("call-grep".into()),
        name: Some("grep".into()),
        tool_calls: Vec::new(),
    }]);

    let rendered = checkpoint.render();
    assert!(rendered.contains("grep result:"), "{rendered}");
}

#[test]
fn a_json_array_result_keeps_its_shape() {
    let checkpoint = ContextCheckpoint::from_messages(&[ModelMessage {
        role: ark_ports::ModelRole::Tool,
        images: Vec::new(),
        content: r#"[{"path":"src/main.rs","status":"ok"},{"path":"src/lib.rs","status":"ok"}]"#
            .into(),
        tool_call_id: Some("call-list".into()),
        name: Some("search".into()),
        tool_calls: Vec::new(),
    }]);

    let rendered = checkpoint.render();
    assert!(rendered.contains("json array of 2 items"), "{rendered}");
    assert!(rendered.contains("path=src/main.rs"), "{rendered}");
}

#[test]
fn successful_tool_call_marks_matching_failure_resolved() {
    let call = |id: &str| {
        ModelMessage::assistant_with_tool_calls(
            "",
            vec![ToolCallRef {
                call_id: id.into(),
                name: "bash".into(),
                arguments: serde_json::json!({ "command": "cargo test -p ark-agent" }),
            }],
        )
    };
    let result = |id: &str, output: &str| ModelMessage {
        role: ark_ports::ModelRole::Tool,
        images: Vec::new(),
        content: output.into(),
        tool_call_id: Some(id.into()),
        name: Some("bash".into()),
        tool_calls: Vec::new(),
    };
    let checkpoint = ContextCheckpoint::from_messages(&[
        call("c1"),
        result("c1", "Error: exit status 101"),
        call("c2"),
        result("c2", "test result: ok. 12 passed"),
    ]);

    let rendered = checkpoint.render();
    assert!(
        rendered.contains("[resolved failures - historical]"),
        "{rendered}"
    );
    assert!(rendered.contains("Error: exit status 101"), "{rendered}");
    assert!(
        !rendered.contains("[failed attempts - do not repeat]"),
        "{rendered}"
    );
}

#[test]
fn different_tool_arguments_do_not_resolve_an_earlier_failure() {
    let call = |id: &str, content: &str| {
        ModelMessage::assistant_with_tool_calls(
            "",
            vec![ToolCallRef {
                call_id: id.into(),
                name: "write".into(),
                arguments: serde_json::json!({ "path": "src/main.rs", "content": content }),
            }],
        )
    };
    let result = |id: &str, output: &str| ModelMessage {
        role: ark_ports::ModelRole::Tool,
        images: Vec::new(),
        content: output.into(),
        tool_call_id: Some(id.into()),
        name: Some("write".into()),
        tool_calls: Vec::new(),
    };
    let checkpoint = ContextCheckpoint::from_messages(&[
        call("c1", "bad"),
        result("c1", "Error: write rejected"),
        call("c2", "good"),
        result("c2", "ok"),
    ]);

    let rendered = checkpoint.render();
    assert!(
        rendered.contains("[failed attempts - do not repeat]"),
        "{rendered}"
    );
    assert!(
        !rendered.contains("[resolved failures - historical]"),
        "{rendered}"
    );
}

#[test]
fn one_success_does_not_resolve_the_same_failure_from_another_tool_signature() {
    let call = |id: &str, command: &str| {
        ModelMessage::assistant_with_tool_calls(
            "",
            vec![ToolCallRef {
                call_id: id.into(),
                name: "bash".into(),
                arguments: serde_json::json!({ "command": command }),
            }],
        )
    };
    let result = |id: &str, output: &str| ModelMessage {
        role: ark_ports::ModelRole::Tool,
        images: Vec::new(),
        content: output.into(),
        tool_call_id: Some(id.into()),
        name: Some("bash".into()),
        tool_calls: Vec::new(),
    };
    let checkpoint = ContextCheckpoint::from_messages(&[
        call("c1", "cargo test -p ark-agent"),
        result("c1", "Error: exit status 101"),
        call("c2", "cargo test -p ark-server"),
        result("c2", "Error: exit status 101"),
        call("c3", "cargo test -p ark-agent"),
        result("c3", "test result: ok"),
    ]);

    let rendered = checkpoint.render();
    assert!(
        rendered.contains("[failed attempts - do not repeat]"),
        "{rendered}"
    );
    assert!(
        !rendered.contains("[resolved failures - historical]"),
        "{rendered}"
    );
}

#[test]
fn latest_evidence_wins_the_section_quota() {
    let mut messages = Vec::new();
    for index in 0..45 {
        messages.push(ModelMessage::assistant(format!(
            "Decision: choice-{index:02}"
        )));
    }
    let rendered = ContextCheckpoint::from_messages(&messages).render();
    assert!(rendered.contains("choice-44"), "{rendered}");
    assert!(!rendered.contains("choice-00"), "{rendered}");
}

#[test]
fn tool_evidence_survives_checkpoint_absorption() {
    let first = ContextCheckpoint::from_messages(&[ModelMessage::assistant_with_tool_calls(
        "",
        vec![ToolCallRef {
            call_id: "call-1".to_string(),
            name: "read".to_string(),
            arguments: serde_json::json!({ "path": "src/main.rs" }),
        }],
    )])
    .render();
    let second = ContextCheckpoint::from_messages(&[ModelMessage::system(first)]).render();

    assert!(second.contains("read(path=src/main.rs)"));
}
