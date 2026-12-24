use crate::config::{StoreConfig, StoreLimits};
use crate::domain::diagnostics::MemoryDiagnostics;
use crate::service::store::FileSessionStore;
use crate::store::tests::TempDir;
use ark_common::{ItemId, TurnId};
use ark_contract::RuntimeEvent;
use ark_ports::SessionStore;
use std::sync::Arc;

fn open(dir: &TempDir) -> FileSessionStore {
    FileSessionStore::with_diagnostics(
        StoreConfig::new(dir.path()).with_limits(StoreLimits::for_tests()),
        Arc::new(MemoryDiagnostics::new()),
    )
    .unwrap()
}

fn indexed_seq(dir: &TempDir, thread: ark_common::ThreadId) -> u64 {
    let raw = std::fs::read_to_string(dir.path().join("index.json")).expect("index.json");
    let snapshot: serde_json::Value = serde_json::from_str(&raw).expect("index json");
    snapshot["threads"]
        .as_array()
        .expect("threads")
        .iter()
        .find(|entry| entry["thread_id"] == thread.to_string())
        .and_then(|entry| entry["indexed_seq"].as_u64())
        .unwrap_or(0)
}

#[tokio::test]
async fn delta_appends_advance_memory_before_the_throttled_index_snapshot() {
    let dir = TempDir::new("index-throttle");
    let store = open(&dir);
    let thread = store.create_thread("throttle").await.unwrap().thread_id;
    let turn = TurnId::new();
    let item = ItemId::new();
    store
        .append_event(
            thread,
            RuntimeEvent::TurnStarted {
                seq: 0,
                thread_id: thread,
                turn_id: turn,
                timestamp: chrono::Utc::now(),
                auto_continuation: false,
                auto_recovery: 0,
                attachment_ids: Vec::new(),
                attachment_outcomes: Vec::new(),
            },
        )
        .await
        .unwrap();
    let after_start = store.get_thread(thread).await.unwrap().last_seq.unwrap();
    assert_eq!(indexed_seq(&dir, thread), after_start);

    let first = store
        .append_event(
            thread,
            RuntimeEvent::AssistantTextDelta {
                seq: 0,
                thread_id: thread,
                turn_id: turn,
                item_id: item,
                timestamp: chrono::Utc::now(),
                delta: "a".into(),
            },
        )
        .await
        .unwrap();
    let second = store
        .append_event(
            thread,
            RuntimeEvent::AssistantTextDelta {
                seq: 0,
                thread_id: thread,
                turn_id: turn,
                item_id: item,
                timestamp: chrono::Utc::now(),
                delta: "b".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        store.get_thread(thread).await.unwrap().last_seq,
        Some(second.seq())
    );
    assert!(
        indexed_seq(&dir, thread) < first.seq(),
        "delta snapshots must stay behind the in-memory watermark inside 300ms"
    );

    let completed = store
        .append_event(
            thread,
            RuntimeEvent::TurnCompleted {
                seq: 0,
                thread_id: thread,
                turn_id: turn,
                timestamp: chrono::Utc::now(),
            },
        )
        .await
        .unwrap();
    assert_eq!(indexed_seq(&dir, thread), completed.seq());
}
