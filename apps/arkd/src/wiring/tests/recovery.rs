use super::super::turns::prepare_user_message;
use super::*;
use crate::attachment_seed::AttachmentSeed;
use ark_agent::Recovery;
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
