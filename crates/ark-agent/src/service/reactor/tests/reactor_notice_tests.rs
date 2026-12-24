//! Mid-turn child-completion notice regressions: the notice joins the next
//! model round of the running turn as system context and is only acknowledged
//! when that round actually consumed it.

use super::*;

fn notice_reactor() -> (Reactor, Arc<MemoryWriter>, Arc<NoticeQueue>) {
    let writer = Arc::new(MemoryWriter::new());
    let queue = Arc::new(NoticeQueue::new());
    let mut reactor = reactor(Arc::clone(&writer));
    reactor.notice = Some(Arc::clone(&queue));
    (reactor, writer, queue)
}

#[tokio::test]
async fn a_queued_child_result_joins_the_next_model_round_as_system_context() {
    let (mut reactor, writer, queue) = notice_reactor();
    queue.push(NoticeEntry {
        text: "[child agent result] finished".into(),
        notification_ids: vec!["child:n1".into()],
    });

    reactor.stage_notices();
    assert!(queue.is_empty());
    let request = reactor.request();
    assert!(
        request
            .messages
            .iter()
            .any(|m| { m.role == ModelRole::System && m.content.contains("[child agent result]") }),
        "the child result must ride the next request as system context"
    );

    reactor.commit_notices().await.unwrap();
    assert_eq!(reactor.delivered_notifications(), ["child:n1"]);
    let next = reactor.request();
    assert_eq!(
        next.messages
            .iter()
            .filter(|message| message.role == ModelRole::System
                && message.content == "[child agent result] finished")
            .count(),
        1
    );
    let events = writer.recorded();
    assert!(events.iter().any(|event| matches!(
        event,
        RuntimeEvent::ItemCreated { item, .. } if item.kind == ark_contract::item::ItemKind::Notice
    )));
}

#[test]
fn a_round_that_did_not_reach_the_model_returns_the_notice() {
    let (mut reactor, _, queue) = notice_reactor();
    queue.push(NoticeEntry {
        text: "[child agent result] finished".into(),
        notification_ids: vec!["child:n1".into()],
    });
    reactor.stage_notices();
    reactor.restore_notices();

    assert_eq!(queue.len(), 1);
    assert!(reactor.delivered_notifications().is_empty());
}

#[test]
fn midturn_notice_projects_the_newest_unacknowledged_result() {
    let thread = ThreadId::new();
    let completed = |id: &str, summary: &str| RuntimeEvent::ChildCompleted {
        seq: 0,
        thread_id: thread,
        timestamp: chrono::Utc::now(),
        notification_id: id.into(),
        child_id: ark_common::ChildId::new(),
        label: "worker".into(),
        status: ark_common::ChildRunStatus::Completed,
        summary: Some(summary.into()),
        error: None,
        usage: None,
        tool_invocations: None,
    };
    let events = vec![
        completed("n1", "old"),
        RuntimeEvent::ChildCompletionAcknowledged {
            seq: 0,
            thread_id: thread,
            turn_id: TurnId::new(),
            timestamp: chrono::Utc::now(),
            notification_id: "n1".into(),
        },
        completed("n2", "latest"),
    ];
    let notice = crate::midturn_notice(&events).expect("one notice is pending");
    assert_eq!(notice.notification_ids, ["n2"]);
    assert!(notice.text.contains("latest"));
    assert!(!notice.text.contains("old"));
}

#[test]
fn midturn_notice_skips_an_id_the_turn_already_owns() {
    let thread = ThreadId::new();
    let completed = |id: &str, summary: &str| RuntimeEvent::ChildCompleted {
        seq: 0,
        thread_id: thread,
        timestamp: chrono::Utc::now(),
        notification_id: id.into(),
        child_id: ark_common::ChildId::new(),
        label: "worker".into(),
        status: ark_common::ChildRunStatus::Completed,
        summary: Some(summary.into()),
        error: None,
        usage: None,
        tool_invocations: None,
    };
    let events = vec![completed("n1", "older"), completed("n2", "latest")];
    let seen = std::collections::HashSet::from(["n2".to_string()]);
    let notice =
        crate::midturn_notice_skipping(&events, &seen).expect("older sibling is still pending");
    assert_eq!(notice.notification_ids, ["n1"]);
    assert!(notice.text.contains("older"));
}
