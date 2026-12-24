use super::super::turns::{prepare_user_message, Recovery};
use super::*;
use crate::attachment_seed::AttachmentSeed;
use ark_contract::{ItemKind, ThreadItem};

fn user(turn: TurnId, text: &str) -> ThreadItem {
    ThreadItem::new(turn, ItemKind::UserMessage)
        .with_text(text)
        .completed()
}

fn recovery(turn: TurnId, attempt: u32) -> Recovery {
    let thread = ThreadId::new();
    let mut events = vec![ark_agent::TurnEvents::new(thread, turn).turn_started()];
    for previous in 1..attempt {
        events.push(
            ark_agent::TurnEvents::new(thread, TurnId::new())
                .with_auto_recovery(previous)
                .turn_started(),
        );
    }
    Recovery::from_events(attempt, Some(events))
}

fn retry(
    turn: TurnId,
    text: &str,
    items: &[ThreadItem],
    attachments: AttachmentSeed,
) -> (Vec<ModelMessage>, Option<ModelMessage>) {
    prepare_user_message(
        &TurnSource::AutoRecovery {
            text: text.into(),
            attempt: 2,
        },
        items,
        Some(&recovery(turn, 2)),
        attachments,
    )
}

fn image_seed(preview: &str) -> AttachmentSeed {
    AttachmentSeed {
        images: vec![ark_ports::ModelImage {
            mime_type: "image/png".into(),
            data: "aGk=".into(),
        }],
        preview: preview.into(),
        outcomes: Vec::new(),
    }
}

#[test]
fn recovery_keeps_the_image_on_the_existing_user_row_after_partial_output() {
    let turn = TurnId::new();
    let preview = "[attachment: notes.txt]\nbody";
    let items = [
        user(TurnId::new(), "earlier"),
        user(turn, "describe\n[attachment: notes.txt]\nbody"),
        ThreadItem::new(turn, ItemKind::AssistantMessage)
            .with_text("partial answer")
            .completed(),
    ];
    let seed = image_seed(preview);
    let image = seed.images[0].clone();
    let (history, pending) = retry(turn, "describe", &items, seed);
    assert!(pending.is_none());
    assert!(history[0].images.is_empty());
    assert_eq!(history[1].images, [image]);
    assert_eq!(
        history[1].content,
        "describe\n[attachment: notes.txt]\nbody"
    );
    assert_eq!(history[2], ModelMessage::assistant("partial answer"));
}

#[test]
fn a_recovery_never_replaces_an_identical_or_prefixed_steer() {
    let turn = TurnId::new();
    for steer in ["review", "review\nDO NOT EDIT", "also add tests"] {
        let items = [
            user(TurnId::new(), "review"),
            user(turn, "review"),
            user(turn, steer),
            user(turn, "only A"),
        ];
        let (history, pending) = retry(turn, "review", &items, image_seed(""));
        assert!(pending.is_none());
        assert!(history[0].images.is_empty());
        assert_eq!(history[1].images.len(), 1);
        assert_eq!(history[2], ModelMessage::user(steer));
        assert_eq!(history[3], ModelMessage::user("only A"));
    }
}

#[test]
fn a_checkpoint_cannot_redirect_a_recovered_image_to_a_later_steer() {
    let turn = TurnId::new();
    let items = [
        user(turn, "review"),
        ThreadItem::new(turn, ItemKind::Notice)
            .with_marker(ark_contract::ItemMarker::ContextCheckpoint)
            .with_text("summary")
            .completed(),
        user(turn, "review\nDO NOT EDIT"),
    ];
    for attempt in 1..=2 {
        let (history, pending) = prepare_user_message(
            &TurnSource::AutoRecovery {
                text: "review".into(),
                attempt,
            },
            &items,
            Some(&recovery(turn, attempt)),
            image_seed(""),
        );
        assert!(pending.is_none(), "do not journal a second opening request");
        assert_eq!(history[0], ModelMessage::system("summary"));
        assert_eq!(history[1].images.len(), 1);
        assert_eq!(history[2], ModelMessage::user("review\nDO NOT EDIT"));
    }
}

#[test]
fn a_trailing_user_message_or_tool_failure_does_not_duplicate_the_request() {
    let turn = TurnId::new();
    let mut items = vec![user(turn, "question")];
    assert!(retry(turn, "question", &items, Default::default())
        .1
        .is_none());
    items.push(super::tool_history::tool_item(
        "call",
        "ls",
        Some("failed"),
        ark_contract::item::ItemStatus::Failed,
    ));
    assert!(retry(turn, "question", &items, Default::default())
        .1
        .is_none());
}

#[test]
fn recovery_still_persists_a_missing_or_answered_request() {
    let turn = TurnId::new();
    for items in [vec![], vec![user(TurnId::new(), "same words")]] {
        let (_, pending) = retry(turn, "same words", &items, Default::default());
        assert_eq!(pending.unwrap().content, "same words");
    }
    let events = ark_agent::TurnEvents::new(ThreadId::new(), turn);
    let completed = Recovery::from_events(
        2,
        Some(vec![events.turn_started(), events.turn_completed()]),
    );
    let items = [
        user(turn, "same words"),
        ThreadItem::new(turn, ItemKind::AssistantMessage)
            .with_text("an answer")
            .completed(),
    ];
    let source = TurnSource::AutoRecovery {
        text: "same words".into(),
        attempt: 2,
    };
    let (_, pending) = prepare_user_message(&source, &items, Some(&completed), Default::default());
    assert_eq!(pending.unwrap().content, "same words");
}

#[test]
fn explicit_turns_always_persist_their_user_text() {
    let items = [user(TurnId::new(), "again")];
    for source in [
        TurnSource::User("again".into()),
        TurnSource::Scheduled("again".into()),
        TurnSource::Im {
            channel_id: "c".into(),
            chat_id: "chat".into(),
            text: "again".into(),
        },
    ] {
        let (_, pending) = prepare_user_message(&source, &items, None, Default::default());
        assert_eq!(pending.unwrap().content, "again");
    }
}

/// A failed turn still leaves a `completed` assistant row: the reactor flushes
/// every open stream item on the failure path. Counting that row as an answer
/// suppressed nothing, so every recovery re-persisted the same request (one
/// thread showed one question four times). Only a turn that reached
/// `turn_completed` answers the request.
#[test]
fn a_failed_turns_assistant_fragment_does_not_count_as_an_answer() {
    let failed_turn = TurnId::new();
    let items = vec![
        ark_contract::ThreadItem::new(failed_turn, ark_contract::ItemKind::UserMessage)
            .with_text("same question")
            .completed(),
        ark_contract::ThreadItem::new(failed_turn, ark_contract::ItemKind::AssistantMessage)
            .with_text("text flushed mid-stream")
            .completed(),
    ];
    // The turn died on a model-request failure, so only other turns completed.
    let completed: HashSet<TurnId> = HashSet::new();
    assert!(!answered_after_last_user(&items, Some(&completed)));
}

/// The positive case keeps working: a completed turn's answer ends the request.
#[test]
fn a_completed_turns_answer_counts() {
    let answered_turn = TurnId::new();
    let items = vec![
        ark_contract::ThreadItem::new(answered_turn, ark_contract::ItemKind::UserMessage)
            .with_text("same question")
            .completed(),
        ark_contract::ThreadItem::new(answered_turn, ark_contract::ItemKind::AssistantMessage)
            .with_text("the answer")
            .completed(),
    ];
    let completed: HashSet<TurnId> = [answered_turn].into_iter().collect();
    assert!(answered_after_last_user(&items, Some(&completed)));
}

/// An unreadable interaction log falls forward: the status-only rule may
/// re-persist a bubble, but it never drops the user's request.
#[test]
fn an_unreadable_log_falls_back_to_the_status_rule() {
    let turn = TurnId::new();
    let items = vec![
        ark_contract::ThreadItem::new(turn, ark_contract::ItemKind::UserMessage)
            .with_text("question")
            .completed(),
        ark_contract::ThreadItem::new(turn, ark_contract::ItemKind::AssistantMessage)
            .with_text("an answer")
            .completed(),
    ];
    assert!(answered_after_last_user(&items, None));
}
