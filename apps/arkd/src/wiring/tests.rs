//! Wiring tests: startup config, turn lifecycle, history replay and tool sets.

use super::history::conversation_history;
use super::tools::{build_child_tools, build_tools};
use super::turns::{
    abort_interrupted_turns, completion_inbox, finish_parent_turn, gate_broker_for_turn,
    gates_for_turn, user_message_with_attachments, without_duplicate_recovery_text,
};
use super::*;

mod registration;
mod startup;

#[test]
fn system_prompt_names_the_mcp_and_delegation_escape_hatches() {
    // The audit that motivated these sentences: a research turn never learned
    // the browser tools existed, retried guessed 404 URLs, and slept in bash
    // waiting on child runs. The prompt is the one place every turn sees, so
    // both escape hatches must be named there.
    for needle in [
        "playwright",
        "re-derive the URL",
        "completion notice",
        "bash_output",
        // The wait exit has two halves: end the turn to receive the notice,
        // and go foreground when the result is needed in-turn.
        "background: false",
    ] {
        assert!(
            SYSTEM_PROMPT.contains(needle),
            "SYSTEM_PROMPT must mention `{needle}`"
        );
    }
}

#[test]
fn system_prompt_limits_shell_concurrency_to_read_only_commands() {
    // `bash` declares `Isolated`, which the port defines as process isolation
    // only ("the workspace itself is not isolated"), and `resource()` returns
    // `None` for it, so the planner batches two shells writing the same tree
    // without noticing. The prompt must therefore scope concurrency to
    // read-only shell commands instead of claiming shells run concurrently.
    assert!(
        !SYSTEM_PROMPT.contains("and shells run"),
        "shells are not unconditionally concurrent: two writing commands race"
    );
    assert!(
        SYSTEM_PROMPT.contains("read-only shell commands"),
        "the prompt must name the shell case that is safe to batch"
    );
    assert!(
        SYSTEM_PROMPT.contains("must be issued alone"),
        "the prompt must keep write commands serial"
    );
}

#[test]
fn serve_user_turn_keeps_the_interactive_gate() {
    assert!(!gates_for_turn(false, &TurnSource::User("hello".into())));
    assert!(gates_for_turn(
        false,
        &TurnSource::Im {
            channel_id: "c".into(),
            chat_id: "chat".into(),
            text: "hello".into(),
        }
    ));
    assert!(gates_for_turn(false, &TurnSource::AutoContinuation));
    assert!(gates_for_turn(
        false,
        &TurnSource::Scheduled("nightly review".into())
    ));
}

#[test]
fn headless_user_turn_uses_unattended_gate() {
    assert!(gates_for_turn(true, &TurnSource::User("review".into())));
}

#[test]
fn explicit_input_gets_the_default_background_delegation_policy() {
    let settings = ark_contract::SubagentSettings::default();
    let sources = [
        TurnSource::User("implement the feature".into()),
        TurnSource::Im {
            channel_id: "channel".into(),
            chat_id: "chat".into(),
            text: "implement the feature".into(),
        },
        TurnSource::AutoRecovery {
            text: "implement the feature".into(),
            attempt: 1,
        },
    ];

    for source in &sources {
        let message = turn_common::delegation_policy_message(false, source, &settings)
            .expect("explicit input should delegate substantive work by default");
        assert_eq!(message.role, ModelRole::System);
        assert!(message.content.starts_with("[delegation policy]\n"));
        assert!(message.content.contains("delegate_task"));
        assert!(message.content.contains("background"));
    }
}

#[test]
fn delegation_policy_stays_out_of_system_and_disabled_turns() {
    let settings = ark_contract::SubagentSettings::default();
    for source in [
        TurnSource::Scheduled("nightly review".into()),
        TurnSource::AutoContinuation,
    ] {
        assert!(turn_common::delegation_policy_message(false, &source, &settings).is_none());
    }
    assert!(turn_common::delegation_policy_message(
        true,
        &TurnSource::User("headless task".into()),
        &settings,
    )
    .is_none());

    let disabled = ark_contract::SubagentSettings {
        enabled: false,
        ..settings
    };
    assert!(turn_common::delegation_policy_message(
        false,
        &TurnSource::User("task".into()),
        &disabled,
    )
    .is_none());

    let foreground = ark_contract::SubagentSettings {
        default_background: false,
        ..settings
    };
    assert!(turn_common::delegation_policy_message(
        false,
        &TurnSource::User("task".into()),
        &foreground,
    )
    .is_none());
}

#[tokio::test]
async fn unattended_allow_approves_without_registering_an_interactive_gate() {
    use ark_agent::{ApprovalRequest, ToolCallRequest};
    use ark_contract::{ApprovalSettings, UnattendedApproval};

    let interactive = Arc::new(ark_server::InteractiveGates::new());
    let settings = ApprovalSettings {
        rules: Vec::new(),
        on_unattended: UnattendedApproval::Allow,
    };
    let broker = gate_broker_for_turn(true, interactive.clone(), &settings);
    let reply = tokio::time::timeout(
        std::time::Duration::from_millis(100),
        broker
            .prepare_approval(ApprovalRequest::new(
                "approval-unattended",
                ToolCallRequest::new("call-1", "bash", serde_json::json!({})),
                "run",
            ))
            .expect("approval future"),
    )
    .await
    .expect("unattended allow must settle immediately")
    .expect("approval reply");

    assert!(reply.approved());
    assert!(interactive.pending_approval_ids().is_empty());
}

#[test]
fn conversation_history_replays_context_checkpoints_as_system_messages() {
    let checkpoint =
        ark_contract::ThreadItem::new(TurnId::new(), ark_contract::item::ItemKind::Notice)
            .with_text("[context checkpoint]\nGoal: preserve state")
            .with_marker(ark_contract::ItemMarker::ContextCheckpoint)
            .completed();

    assert_eq!(
        conversation_history(&[checkpoint]),
        vec![ModelMessage::system(
            "[context checkpoint]\nGoal: preserve state"
        )]
    );
}

#[test]
fn conversation_history_starts_at_the_latest_checkpoint() {
    let checkpoint = |text: &str| {
        ark_contract::ThreadItem::new(TurnId::new(), ark_contract::item::ItemKind::Notice)
            .with_text(text)
            .with_marker(ark_contract::ItemMarker::ContextCheckpoint)
            .completed()
    };
    let user = |text: &str| {
        ark_contract::ThreadItem::new(TurnId::new(), ark_contract::item::ItemKind::UserMessage)
            .with_text(text)
            .completed()
    };
    let items = vec![
        user("ancient request"),
        checkpoint("[context checkpoint] first"),
        user("middle request"),
        checkpoint("[context checkpoint] latest"),
        user("newest request"),
    ];

    // Only the newest boundary and rows written after it reach the model; the
    // original rows stay on disk for rewind/export.
    assert_eq!(
        conversation_history(&items),
        vec![
            ModelMessage::system("[context checkpoint] latest"),
            ModelMessage::user("newest request"),
        ]
    );
}

#[test]
fn conversation_history_without_a_checkpoint_replays_everything() {
    let items = vec![
        ark_contract::ThreadItem::new(TurnId::new(), ark_contract::item::ItemKind::UserMessage)
            .with_text("first")
            .completed(),
        ark_contract::ThreadItem::new(
            TurnId::new(),
            ark_contract::item::ItemKind::AssistantMessage,
        )
        .with_text("second")
        .completed(),
    ];
    assert_eq!(
        conversation_history(&items),
        vec![
            ModelMessage::user("first"),
            ModelMessage::assistant("second")
        ]
    );
}

#[test]
fn plan_seed_restates_goal_and_todo_status() {
    use ark_contract::{PlanView, TodoEntry, TodoStatus};
    let plan = PlanView {
        goal: Some("repair the parser".into()),
        todos: vec![
            TodoEntry {
                id: "1".into(),
                title: "read files".into(),
                status: TodoStatus::Completed,
            },
            TodoEntry {
                id: "2".into(),
                title: "fix wire format".into(),
                status: TodoStatus::InProgress,
            },
            TodoEntry {
                id: "3".into(),
                title: "run tests".into(),
                status: TodoStatus::Pending,
            },
        ],
    };
    let message = super::history::plan_seed_message(&plan).expect("a plan produces a seed");
    assert!(message.content.contains("Goal: repair the parser"));
    assert!(message.content.contains("- [x] read files"));
    assert!(message.content.contains("- [~] fix wire format"));
    assert!(message.content.contains("- [ ] run tests"));
    assert_eq!(
        super::history::plan_seed_message(&PlanView::default()),
        None
    );
}

#[test]
fn project_instructions_ride_both_seed_paths_dynamic_tail() {
    let dir = std::env::temp_dir().join(format!("ark-wiring-instructions-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("fixture dir");
    std::fs::write(dir.join("AGENTS.md"), "always run cargo clippy first").expect("writable");

    // Shared helper: the same call site shape both paths use.
    let mut parent_like = super::turn_common::seed_prefix(&dir);
    super::turn_common::push_project_instructions(&dir, &mut parent_like);
    assert!(parent_like
        .iter()
        .any(|message| message.content.contains("always run cargo clippy first")));

    // The instruction message is a dynamic-tail system message, never part of
    // the static prefix: a workspace-specific text inside the prefix would
    // break the byte-stable prompt-cache invariant.
    let bare_prefix = super::turn_common::seed_prefix(&dir);
    assert_eq!(bare_prefix.len(), 2);
    assert!(bare_prefix
        .iter()
        .all(|message| !message.content.contains("cargo clippy")));

    // A workspace without instruction files adds no message at all.
    let empty =
        std::env::temp_dir().join(format!("ark-wiring-no-instructions-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&empty);
    std::fs::create_dir_all(&empty).expect("fixture dir");
    let mut no_instructions = Vec::new();
    super::turn_common::push_project_instructions(&empty, &mut no_instructions);
    assert!(no_instructions.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&empty);
}

/// A folded tool item as the store projects it: one `ToolCall` entry whose
/// payload embeds the result (see `apply_tool_finished`).
fn tool_item(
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
fn failed_tool_results_are_replayed_with_empty_output_fallback() {
    let failed = tool_item("c1", "bash", None, ark_contract::item::ItemStatus::Failed);
    let history = conversation_history(&[failed]);
    assert_eq!(history.len(), 2);
    assert_eq!(history[1].content, "");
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

use ark_common::ChildId;
use ark_contract::RuntimeEvent;
use ark_llm::ProviderConfig;
use chrono::Utc;

/// A fresh random data directory, removed when the guard drops.
///
/// `tempfile` names it uniquely, so the completion-inbox tests running in
/// parallel can never pick the same store directory or data lock.
struct TestDataDir(tempfile::TempDir);

impl TestDataDir {
    fn new() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("ark-completion-inbox-")
            .tempdir()
            .expect("temp dir is creatable");
        Self(dir)
    }

    fn path(&self) -> &std::path::Path {
        self.0.path()
    }
}

#[tokio::test]
async fn unattended_build_does_not_schedule_pending_auto_continuations() {
    let data_dir = TestDataDir::new();
    let store = FileSessionStore::open(StoreConfig::new(data_dir.path())).unwrap();
    let thread = store.create_thread("parent").await.unwrap().thread_id;
    store
        .append_event(
            thread,
            RuntimeEvent::ChildCompleted {
                seq: 0,
                thread_id: thread,
                timestamp: Utc::now(),
                notification_id: "child:pending".to_string(),
                child_id: ChildId::new(),
                label: "inspect runtime".to_string(),
                status: ark_common::ChildRunStatus::Completed,
                summary: Some("done".to_string()),
                error: None,
                usage: None,
                tool_invocations: None,
            },
        )
        .await
        .unwrap();
    let pending_seq = store.highest_seq(thread).await.unwrap();
    drop(store);

    let args = ServeArgs {
        port: 0,
        data_dir: data_dir.path().to_path_buf(),
        auth_token: None,
        workspace: data_dir.path().to_path_buf(),
    };

    let wiring = build(&args, true).await.expect("unattended runtime builds");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    assert!(wiring.state.turns.active_for(thread).is_none());
    assert_eq!(
        wiring
            .store
            .replay_interaction_events(thread)
            .await
            .unwrap()
            .len(),
        0,
        "headless startup must not create a background continuation turn"
    );
    assert_eq!(pending_seq, 1);
    ark_server::schedule_auto_continuation(wiring.state.clone(), thread).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(
        wiring.state.turns.active_for(thread).is_none(),
        "headless runtime must ignore later continuation wakeups"
    );
    assert_eq!(
        wiring
            .store
            .replay_interaction_events(thread)
            .await
            .unwrap()
            .len(),
        0,
        "headless runtime must not turn a completion into another model turn"
    );
    wiring.state.begin_shutdown();
}

#[tokio::test]
async fn unattended_build_does_not_recover_a_failed_turn() {
    let data_dir = TestDataDir::new();
    let args = ServeArgs {
        port: 0,
        data_dir: data_dir.path().to_path_buf(),
        auth_token: None,
        workspace: data_dir.path().to_path_buf(),
    };
    let wiring = build(&args, true).await.expect("unattended runtime builds");
    let thread = wiring
        .store
        .create_thread("one shot")
        .await
        .unwrap()
        .thread_id;

    ark_server::service::schedule_recovery(
        wiring.state.clone(),
        thread,
        ark_common::TurnId::new(),
        Some("run exactly once".into()),
        1,
        "model stream broke".into(),
        Vec::new(),
    )
    .await;
    tokio::time::sleep(
        ark_server::service::recovery::RECOVERY_DELAYS[0] + std::time::Duration::from_millis(200),
    )
    .await;

    assert!(wiring.state.turns.active_for(thread).is_none());
    assert!(
        wiring
            .store
            .replay_interaction_events(thread)
            .await
            .unwrap()
            .is_empty(),
        "headless runtime must not retry its explicit turn automatically"
    );
    wiring.state.begin_shutdown();
}

#[tokio::test]
async fn child_completion_events_are_loaded_as_the_next_turn_system_source() {
    let data_dir = TestDataDir::new();
    let store = FileSessionStore::open(StoreConfig::new(data_dir.path())).unwrap();
    let thread = store.create_thread("parent").await.unwrap().thread_id;
    store
        .append_event(
            thread,
            RuntimeEvent::ChildCompleted {
                seq: 0,
                thread_id: thread,
                timestamp: Utc::now(),
                notification_id: "child:one".to_string(),
                child_id: ChildId::new(),
                label: "inspect runtime".to_string(),
                status: ark_common::ChildRunStatus::Completed,
                summary: Some("The runtime is healthy.".to_string()),
                error: None,
                usage: None,
                tool_invocations: None,
            },
        )
        .await
        .unwrap();

    let inbox = completion_inbox(&store, thread).await.unwrap();
    assert_eq!(inbox.notification_ids(), &["child:one".to_string()]);
    assert_eq!(
        inbox.system_message().unwrap().role,
        ark_ports::ModelRole::System
    );
}

#[tokio::test]
async fn completed_parent_turn_acknowledges_the_injected_completion_and_skips_it_next_time() {
    let data_dir = TestDataDir::new();
    let store = FileSessionStore::open(StoreConfig::new(data_dir.path())).unwrap();
    let thread = store.create_thread("parent").await.unwrap().thread_id;
    let turn = TurnId::new();

    store
        .append_event(
            thread,
            RuntimeEvent::ChildCompleted {
                seq: 0,
                thread_id: thread,
                timestamp: Utc::now(),
                notification_id: "child:one".to_string(),
                child_id: ChildId::new(),
                label: "inspect runtime".to_string(),
                status: ark_common::ChildRunStatus::Completed,
                summary: Some("The runtime is healthy.".to_string()),
                error: None,
                usage: None,
                tool_invocations: None,
            },
        )
        .await
        .unwrap();
    let inbox = completion_inbox(&store, thread).await.unwrap();
    assert!(
        inbox.system_message().is_some(),
        "the turn receives a system source"
    );

    let end =
        finish_parent_turn(TurnOutcome::Completed, &store, &store, thread, turn, &inbox).await;

    assert!(matches!(end, TurnEnd::Completed));
    assert!(completion_inbox(&store, thread)
        .await
        .unwrap()
        .notification_ids()
        .is_empty());
}

#[tokio::test]
async fn completed_parent_turn_reports_another_bounded_inbox_page() {
    let data_dir = TestDataDir::new();
    let store = FileSessionStore::open(StoreConfig::new(data_dir.path())).unwrap();
    let thread = store.create_thread("parent").await.unwrap().thread_id;
    for index in 0..9 {
        store
            .append_event(
                thread,
                RuntimeEvent::ChildCompleted {
                    seq: 0,
                    thread_id: thread,
                    timestamp: Utc::now(),
                    notification_id: format!("child:{index}"),
                    child_id: ChildId::new(),
                    label: format!("worker {index}"),
                    status: ark_common::ChildRunStatus::Completed,
                    summary: Some("done".to_string()),
                    error: None,
                    usage: None,
                    tool_invocations: None,
                },
            )
            .await
            .unwrap();
    }

    let first = completion_inbox(&store, thread).await.unwrap();
    assert_eq!(first.notification_ids().len(), 8);
    let first_end = finish_parent_turn(
        TurnOutcome::Completed,
        &store,
        &store,
        thread,
        TurnId::new(),
        &first,
    )
    .await;
    assert!(matches!(
        first_end,
        TurnEnd::CompletedWithPendingCompletions
    ));

    let second = completion_inbox(&store, thread).await.unwrap();
    assert_eq!(second.notification_ids().len(), 1);
    let second_end = finish_parent_turn(
        TurnOutcome::Completed,
        &store,
        &store,
        thread,
        TurnId::new(),
        &second,
    )
    .await;
    assert!(matches!(second_end, TurnEnd::Completed));
    assert!(completion_inbox(&store, thread)
        .await
        .unwrap()
        .notification_ids()
        .is_empty());
}

#[tokio::test]
async fn failed_parent_turn_leaves_the_completion_for_redelivery() {
    let data_dir = TestDataDir::new();
    let store = FileSessionStore::open(StoreConfig::new(data_dir.path())).unwrap();
    let thread = store.create_thread("parent").await.unwrap().thread_id;
    store
        .append_event(
            thread,
            RuntimeEvent::ChildCompleted {
                seq: 0,
                thread_id: thread,
                timestamp: Utc::now(),
                notification_id: "child:one".to_string(),
                child_id: ChildId::new(),
                label: "inspect runtime".to_string(),
                status: ark_common::ChildRunStatus::Failed,
                summary: None,
                error: Some("child failed".to_string()),
                usage: None,
                tool_invocations: None,
            },
        )
        .await
        .unwrap();
    let inbox = completion_inbox(&store, thread).await.unwrap();

    let end = finish_parent_turn(
        TurnOutcome::Failed {
            message: "model failed".to_string(),
            model_request_failed: false,
        },
        &store,
        &store,
        thread,
        TurnId::new(),
        &inbox,
    )
    .await;

    assert!(matches!(end, TurnEnd::Failed { message, .. } if message == "model failed"));
    assert_eq!(
        completion_inbox(&store, thread)
            .await
            .unwrap()
            .notification_ids(),
        &["child:one".to_string()]
    );
}

#[test]
fn turn_limits_derive_the_threshold_from_the_provider_window() {
    let config = RuntimeConfig::default();
    let mut provider = ProviderConfig::new("p", "m");
    provider.context_window_tokens = Some(32_000);
    provider.max_tokens = Some(4_096);

    let limits = super::turn_common::limits_for_turn(&config, Some(&provider));

    // 80% of (32_000 - 4_096): tuning no longer carries a threshold field.
    assert_eq!(limits.context_limit_tokens, 22_323);
}

#[test]
fn undeclared_provider_window_falls_back_to_the_256k_default() {
    let config = RuntimeConfig::default();
    let limits = super::turn_common::limits_for_turn(&config, None);
    // 80% of the 256K default window: compaction stays on for undeclared
    // windows, and the meter shown in the session divides by the same value.
    assert_eq!(
        limits.context_limit_tokens,
        ark_llm::DEFAULT_CONTEXT_WINDOW_TOKENS * 4 / 5
    );
}

#[test]
fn zero_turn_budgets_map_to_unlimited_limits() {
    let config = RuntimeConfig {
        tuning: ark_config::TuningConfig {
            max_rounds: 0,
            max_tokens: 0,
            max_tool_calls: 0,
            max_identical_calls: 0,
            ..ark_config::TuningConfig::default()
        },
        ..RuntimeConfig::default()
    };
    let limits = super::turn_common::limits_for_turn(&config, None);
    assert_eq!(limits.max_rounds, u32::MAX);
    assert_eq!(limits.max_tokens, u64::MAX);
    assert_eq!(limits.max_tool_calls, u32::MAX);
    assert_eq!(limits.max_identical_calls, u32::MAX);
}

#[test]
fn positive_tool_budgets_are_passed_through_unchanged() {
    let config = RuntimeConfig {
        tuning: ark_config::TuningConfig {
            max_tool_calls: 5_000,
            max_identical_calls: 100,
            ..ark_config::TuningConfig::default()
        },
        ..RuntimeConfig::default()
    };
    let limits = super::turn_common::limits_for_turn(&config, None);
    assert_eq!(limits.max_tool_calls, 5_000);
    assert_eq!(limits.max_identical_calls, 100);
}

#[test]
fn positive_turn_budgets_are_passed_through_unchanged() {
    let config = RuntimeConfig {
        tuning: ark_config::TuningConfig {
            max_rounds: 500,
            max_tokens: 5_000_000,
            ..ark_config::TuningConfig::default()
        },
        ..RuntimeConfig::default()
    };
    let limits = super::turn_common::limits_for_turn(&config, None);
    assert_eq!(limits.max_rounds, 500);
    assert_eq!(limits.max_tokens, 5_000_000);
}

#[tokio::test]
async fn startup_aborts_a_parent_turn_left_open_by_a_previous_process() {
    let data_dir = TestDataDir::new();
    let store = FileSessionStore::open(StoreConfig::new(data_dir.path())).unwrap();
    let thread = store.create_thread("parent").await.unwrap().thread_id;
    let turn = TurnId::new();
    store
        .append_event(
            thread,
            RuntimeEvent::TurnStarted {
                auto_recovery: 0,
                seq: 0,
                thread_id: thread,
                turn_id: turn,
                timestamp: Utc::now(),
                auto_continuation: false,
                attachment_ids: Vec::new(),
                attachment_outcomes: Vec::new(),
            },
        )
        .await
        .unwrap();

    assert_eq!(abort_interrupted_turns(&store).await.unwrap(), 1);
    assert_eq!(abort_interrupted_turns(&store).await.unwrap(), 0);

    let events = store.replay_interaction_events(thread).await.unwrap();
    assert!(events.iter().any(|event| matches!(
        event,
        RuntimeEvent::TurnAborted { turn_id, reason, .. }
            if *turn_id == turn && reason == "runtime restarted before turn could finish"
    )));
}

#[test]
fn conversation_history_keeps_visible_messages_and_excludes_reasoning() {
    let turn = TurnId::new();
    let items = vec![
        ark_contract::ThreadItem::new(turn, ark_contract::item::ItemKind::UserMessage)
            .with_text("first question"),
        ark_contract::ThreadItem::new(turn, ark_contract::item::ItemKind::Reasoning)
            .with_text("private reasoning"),
        ark_contract::ThreadItem::new(turn, ark_contract::item::ItemKind::AssistantMessage)
            .with_text("first answer"),
    ];

    let history = conversation_history(&items);

    assert_eq!(history.len(), 2);
    assert_eq!(history[0], ModelMessage::user("first question"));
    assert_eq!(history[1], ModelMessage::assistant("first answer"));
}

#[test]
fn user_message_carries_previews_in_content_and_images_in_parts() {
    let seed = crate::attachment_seed::AttachmentSeed {
        images: vec![ark_ports::ModelImage {
            mime_type: "image/png".into(),
            data: "aGk=".into(),
        }],
        preview: "[attachment: notes.txt]\nbody".into(),
        outcomes: Vec::new(),
    };
    let message = user_message_with_attachments("look at this".into(), &seed);
    assert_eq!(
        message.content,
        "look at this\n[attachment: notes.txt]\nbody"
    );
    assert_eq!(message.images.len(), 1);
    assert_eq!(message.images[0].mime_type, "image/png");

    // A turn without attachments keeps the text-only shape.
    let plain = user_message_with_attachments("hello".into(), &Default::default());
    assert!(plain.images.is_empty());
    assert_eq!(plain.content, "hello");
}

/// A recovery turn must not re-persist a request the thread already carries.
///
/// The failed turn wrote the user message before its model call died, and the
/// replay hands it back as the trailing `User` row. Pushing the same text again
/// made one question render once per attempt (a real thread: the same question
/// four times) and duplicated it in the model seed.
#[test]
fn recovery_skips_the_user_text_the_history_already_ends_with() {
    let source = TurnSource::AutoRecovery {
        text: "为什么同一条消息反复出现".into(),
        attempt: 1,
    };
    let history = vec![ModelMessage::user("为什么同一条消息反复出现")];

    assert_eq!(
        without_duplicate_recovery_text(&source, &history, Some(source_text_for(&source))),
        None
    );
    let mut tool_tail = history.clone();
    tool_tail.push(ModelMessage {
        role: ModelRole::Tool,
        content: "tool failed".into(),
        ..ModelMessage::system("")
    });
    assert_eq!(
        without_duplicate_recovery_text(&source, &tool_tail, Some(source_text_for(&source))),
        None,
        "a trailing tool row does not complete the user request"
    );
}

/// An attachment preview rides the message content but not the item text, so
/// the trailing row is `request\n[attachment ...]`. That is still the same
/// request and must not be re-persisted as a second bubble.
#[test]
fn recovery_treats_a_preview_suffixed_trailing_row_as_the_same_request() {
    let source = TurnSource::AutoRecovery {
        text: "look at this".into(),
        attempt: 2,
    };
    let history = vec![ModelMessage::user("look at this\n[attachment: a.png]")];

    assert_eq!(
        without_duplicate_recovery_text(&source, &history, Some("look at this".into())),
        None
    );
}

/// Suppression stays narrow: completed or missing requests still persist.
#[test]
fn recovery_still_persists_text_the_history_does_not_hold() {
    let source = TurnSource::AutoRecovery {
        text: "same words".into(),
        attempt: 1,
    };

    let answered = vec![
        ModelMessage::user("same words"),
        ModelMessage::assistant("an answer"),
    ];
    assert_eq!(
        without_duplicate_recovery_text(&source, &answered, Some("same words".into())),
        Some("same words".into())
    );

    let newer_request = vec![
        ModelMessage::user("same words"),
        ModelMessage::assistant("an answer"),
        ModelMessage::user("a different request"),
    ];
    assert_eq!(
        without_duplicate_recovery_text(&source, &newer_request, Some("same words".into())),
        Some("same words".into())
    );

    let empty: Vec<ModelMessage> = Vec::new();
    assert_eq!(
        without_duplicate_recovery_text(&source, &empty, Some("same words".into())),
        Some("same words".into())
    );
}

/// Only a recovery is deduplicated: a user, IM or scheduled turn always
/// persists its message, because the user may legitimately repeat a text and
/// the transcript must show every send.
#[test]
fn explicit_turns_always_persist_their_user_text() {
    let history = vec![ModelMessage::user("again")];
    let sources = [
        TurnSource::User("again".into()),
        TurnSource::Scheduled("again".into()),
        TurnSource::Im {
            channel_id: "c".into(),
            chat_id: "chat".into(),
            text: "again".into(),
        },
    ];
    for (index, source) in sources.iter().enumerate() {
        assert_eq!(
            without_duplicate_recovery_text(source, &history, Some("again".into())),
            Some("again".into()),
            "explicit source #{index} must keep its user row"
        );
    }
}

fn source_text_for(source: &TurnSource) -> String {
    match source {
        TurnSource::AutoRecovery { text, .. }
        | TurnSource::User(text)
        | TurnSource::Scheduled(text)
        | TurnSource::Im { text, .. } => text.clone(),
        TurnSource::AutoContinuation => String::new(),
    }
}
