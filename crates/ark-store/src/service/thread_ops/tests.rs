use crate::service::store::tests::test_store;
use crate::store::tests::{event_at, text_delta, TempDir};
use ark_common::{ChildId, ItemId, ThreadId, TurnId};
use ark_ports::{ChildRunRecord, SessionStore};
use std::sync::Arc;

fn child_record(
    parent: ThreadId,
    child: ChildId,
    status: ark_common::ChildRunStatus,
) -> ChildRunRecord {
    let mut record =
        ChildRunRecord::queued(child, parent, TurnId::new(), "scan", chrono::Utc::now());
    record.status = status;
    if !matches!(
        status,
        ark_common::ChildRunStatus::Queued | ark_common::ChildRunStatus::Running
    ) {
        record.ended_at = Some(chrono::Utc::now());
    }
    record
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_child_run_appends_are_not_lost() {
    let dir = TempDir::new("thread-ops-child-concurrent");
    let store = Arc::new(test_store(&dir));
    let meta = store.create_thread("parent").await.unwrap();

    let mut tasks = Vec::new();
    for _ in 0..8 {
        let store = Arc::clone(&store);
        let parent = meta.thread_id;
        tasks.push(tokio::spawn(async move {
            let record = child_record(parent, ChildId::new(), ark_common::ChildRunStatus::Queued);
            store.append_child_run(record).await.unwrap();
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }

    let records = store.list_child_runs(meta.thread_id).await.unwrap();
    assert_eq!(records.len(), 8, "every concurrent append must survive");
}

#[tokio::test]
async fn child_id_cannot_be_appended_under_two_parents() {
    let dir = TempDir::new("thread-ops-child-global-owner");
    let store = test_store(&dir);
    let first = store.create_thread("first").await.unwrap().thread_id;
    let second = store.create_thread("second").await.unwrap().thread_id;
    let child = ChildId::new();

    store
        .append_child_run(child_record(
            first,
            child,
            ark_common::ChildRunStatus::Queued,
        ))
        .await
        .unwrap();
    store
        .append_child_run(child_record(
            first,
            child,
            ark_common::ChildRunStatus::Running,
        ))
        .await
        .unwrap();

    let error = store
        .append_child_run(child_record(
            second,
            child,
            ark_common::ChildRunStatus::Queued,
        ))
        .await
        .unwrap_err();
    assert_eq!(error.code, ark_common::ArkErrorCode::Conflict);
    assert_eq!(store.list_child_runs(first).await.unwrap().len(), 2);
    assert!(store.list_child_runs(second).await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_cross_parent_child_appends_have_one_winner() {
    let dir = TempDir::new("thread-ops-child-global-owner-race");
    let store = Arc::new(test_store(&dir));
    let first = store.create_thread("first").await.unwrap().thread_id;
    let second = store.create_thread("second").await.unwrap().thread_id;
    let child = ChildId::new();
    let barrier = Arc::new(tokio::sync::Barrier::new(2));

    let mut tasks = Vec::new();
    for parent in [first, second] {
        let store = Arc::clone(&store);
        let barrier = Arc::clone(&barrier);
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            store
                .append_child_run(child_record(
                    parent,
                    child,
                    ark_common::ChildRunStatus::Queued,
                ))
                .await
        }));
    }
    let mut results = Vec::new();
    for task in tasks {
        results.push(task.await.unwrap());
    }

    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    let loser = results
        .iter()
        .find_map(|result| result.as_ref().err())
        .expect("one parent must lose ownership");
    assert_eq!(loser.code, ark_common::ArkErrorCode::Conflict);
    let stored = store.list_child_runs(first).await.unwrap().len()
        + store.list_child_runs(second).await.unwrap().len();
    assert_eq!(stored, 1, "the losing parent must not append a log row");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deleting_one_child_does_not_drop_a_concurrent_append() {
    let dir = TempDir::new("thread-ops-child-delete-race");
    let store = Arc::new(test_store(&dir));
    let meta = store.create_thread("parent").await.unwrap();
    let parent = meta.thread_id;
    let victim = ChildId::new();
    let survivor = ChildId::new();
    store
        .append_child_run(child_record(
            parent,
            victim,
            ark_common::ChildRunStatus::Completed,
        ))
        .await
        .unwrap();
    store
        .append_child_run(child_record(
            parent,
            survivor,
            ark_common::ChildRunStatus::Queued,
        ))
        .await
        .unwrap();

    // Delete rewrites runs.jsonl (read/modify/write). A concurrent status
    // append must not be overwritten by that rewrite.
    let deleting = {
        let store = Arc::clone(&store);
        tokio::spawn(async move { store.delete_child_run(parent, victim).await.unwrap() })
    };
    let mut appends = Vec::new();
    for status in [
        ark_common::ChildRunStatus::Running,
        ark_common::ChildRunStatus::Completed,
    ] {
        let store = Arc::clone(&store);
        appends.push(tokio::spawn(async move {
            store
                .append_child_run(child_record(parent, survivor, status))
                .await
                .unwrap();
        }));
    }

    assert!(deleting.await.unwrap(), "the victim record must be found");
    for task in appends {
        task.await.unwrap();
    }

    let records = store.list_child_runs(parent).await.unwrap();
    assert!(
        records.iter().all(|record| record.child_id != victim),
        "the deleted child must not come back"
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| record.child_id == survivor)
            .count(),
        3,
        "queued plus two concurrent status appends must all survive the rewrite"
    );
}

#[tokio::test]
async fn deleting_an_already_deleted_child_returns_false() {
    let dir = TempDir::new("thread-ops-child-delete-repeat");
    let store = test_store(&dir);
    let parent = store.create_thread("parent").await.unwrap().thread_id;
    let child = ChildId::new();
    store
        .append_child_run(child_record(
            parent,
            child,
            ark_common::ChildRunStatus::Completed,
        ))
        .await
        .unwrap();

    assert!(store.delete_child_run(parent, child).await.unwrap());
    assert!(!store.delete_child_run(parent, child).await.unwrap());
}

#[tokio::test]
async fn items_are_projected_from_events() {
    let dir = TempDir::new("thread-ops-items");
    let store = test_store(&dir);
    let meta = store.create_thread("t").await.unwrap();
    let turn = TurnId::new();
    let item = ItemId::new();
    for (index, delta) in ["he", "llo"].iter().enumerate() {
        store
            .append_event(
                meta.thread_id,
                text_delta(meta.thread_id, turn, item, index as u64 + 1, delta),
            )
            .await
            .unwrap();
    }
    let items = store.read_items(meta.thread_id).await.unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].text.as_deref(), Some("hello"));
}

#[tokio::test]
async fn forking_copies_the_prefix_and_retargets_thread_id() {
    let dir = TempDir::new("thread-ops-fork");
    let store = test_store(&dir);
    let meta = store.create_thread("parent").await.unwrap();
    for _ in 0..5 {
        store
            .append_event(meta.thread_id, event_at(meta.thread_id, 1))
            .await
            .unwrap();
    }
    let forked = store.fork_thread(meta.thread_id, 3).await.unwrap();
    assert_ne!(forked.thread_id, meta.thread_id);
    let events = store.replay_events(forked.thread_id, 0).await.unwrap();
    assert_eq!(events.len(), 3);
    assert!(events
        .iter()
        .all(|event| event.thread_id() == forked.thread_id));
    assert_eq!(
        store.highest_seq(forked.thread_id).await.unwrap(),
        3,
        "fork keeps the original seq numbering"
    );
}

#[tokio::test]
async fn fork_rejects_a_watermark_beyond_the_source_log() {
    let dir = TempDir::new("thread-ops-fork-watermark");
    let store = test_store(&dir);
    let meta = store.create_thread("parent").await.unwrap();
    for _ in 0..3 {
        store
            .append_event(meta.thread_id, event_at(meta.thread_id, 1))
            .await
            .unwrap();
    }

    let error = store.fork_thread(meta.thread_id, 5).await.unwrap_err();
    assert_eq!(error.code, ark_common::ArkErrorCode::ValidationError);
    assert_eq!(store.list_threads().await.unwrap().len(), 1);
}

#[tokio::test]
async fn deleting_a_parent_with_an_active_child_is_a_conflict() {
    let dir = TempDir::new("thread-ops-conflict");
    let store = test_store(&dir);
    let meta = store.create_thread("parent").await.unwrap();
    let mut record = ark_ports::ChildRunRecord::queued(
        ark_common::ChildId::new(),
        meta.thread_id,
        TurnId::new(),
        "scan",
        chrono::Utc::now(),
    );
    record.status = ark_common::ChildRunStatus::Running;
    store.append_child_run(record).await.unwrap();
    let err = store.delete_thread(meta.thread_id).await.unwrap_err();
    assert_eq!(err.code, ark_common::ArkErrorCode::Conflict);
    assert!(err.detail.unwrap().contains("running"));
}

#[tokio::test]
async fn completed_children_do_not_block_deletion() {
    let dir = TempDir::new("thread-ops-delete-ok");
    let store = test_store(&dir);
    let meta = store.create_thread("parent").await.unwrap();
    let mut record = ark_ports::ChildRunRecord::queued(
        ark_common::ChildId::new(),
        meta.thread_id,
        TurnId::new(),
        "scan",
        chrono::Utc::now(),
    );
    record.status = ark_common::ChildRunStatus::Completed;
    record.ended_at = Some(chrono::Utc::now());
    store.append_child_run(record).await.unwrap();
    store.delete_thread(meta.thread_id).await.unwrap();
    assert!(!store.thread_paths(meta.thread_id).dir().exists());
}

#[tokio::test]
async fn rename_carries_the_index_watermark_after_appends() {
    let dir = TempDir::new("thread-ops-index-watermark");
    let store = test_store(&dir);
    let meta = store.create_thread("t").await.unwrap();
    for _ in 0..3 {
        store
            .append_event(meta.thread_id, event_at(meta.thread_id, 1))
            .await
            .unwrap();
    }

    store
        .rename_thread(meta.thread_id, "renamed")
        .await
        .unwrap();

    let entry = store
        .lock_index()
        .unwrap()
        .get(&meta.thread_id)
        .cloned()
        .unwrap();
    assert_eq!(
        entry.indexed_seq, 3,
        "rename must persist the index watermark, not reset it"
    );
}

#[tokio::test]
async fn rename_falls_back_to_the_log_when_the_index_row_is_missing() {
    let dir = TempDir::new("thread-ops-index-missing");
    let store = test_store(&dir);
    let meta = store.create_thread("t").await.unwrap();
    store
        .append_event(meta.thread_id, event_at(meta.thread_id, 1))
        .await
        .unwrap();
    assert!(store.index_remove(meta.thread_id).unwrap().is_some());

    store
        .rename_thread(meta.thread_id, "renamed")
        .await
        .unwrap();

    let entry = store
        .lock_index()
        .unwrap()
        .get(&meta.thread_id)
        .cloned()
        .unwrap();
    assert_eq!(
        entry.indexed_seq, 1,
        "without an index row the watermark must come from the log"
    );
}

#[tokio::test]
async fn rename_keeps_the_watermark_after_a_store_reopen() {
    let dir = TempDir::new("thread-ops-index-reopen");
    let meta = {
        let store = test_store(&dir);
        let meta = store.create_thread("t").await.unwrap();
        for _ in 0..2 {
            store
                .append_event(meta.thread_id, event_at(meta.thread_id, 1))
                .await
                .unwrap();
        }
        meta
    };
    let reopened = test_store(&dir);
    // Deleting the log makes the discriminator sharp: a fallback to the log
    // would see 0, so a correct watermark here can only come from the
    // persisted index snapshot.
    std::fs::remove_file(reopened.thread_paths(meta.thread_id).events_jsonl()).unwrap();

    reopened
        .rename_thread(meta.thread_id, "renamed")
        .await
        .unwrap();

    let entry = reopened
        .lock_index()
        .unwrap()
        .get(&meta.thread_id)
        .cloned()
        .unwrap();
    assert_eq!(entry.indexed_seq, 2, "the watermark must survive a reopen");
}

#[tokio::test]
async fn list_threads_keeps_created_at_consistent_with_details_after_edits() {
    let dir = TempDir::new("thread-ops-created-at");
    let store = test_store(&dir);
    let created = store.create_thread("original").await.unwrap();

    // Make `updated_at` observably newer: without this the old
    // `created_at: entry.updated_at` bug would be invisible in the assert.
    std::thread::sleep(std::time::Duration::from_millis(10));
    store
        .rename_thread(created.thread_id, "renamed")
        .await
        .unwrap();
    store.set_archived(created.thread_id, true).await.unwrap();

    let listed = store.list_threads().await.unwrap();
    let meta = listed
        .iter()
        .find(|meta| meta.thread_id == created.thread_id)
        .expect("the thread is listed");
    let detail = store.get_thread(created.thread_id).await.unwrap();

    assert!(
        meta.updated_at > meta.created_at,
        "the edit must have moved updated_at for this assertion to be sharp"
    );
    assert_eq!(meta.created_at, created.created_at);
    assert_eq!(meta.created_at, detail.created_at);
    assert_eq!(meta.updated_at, detail.updated_at);

    // The value must also survive a reopen from the persisted index snapshot.
    let id = created.thread_id;
    let expected = created.created_at;
    drop(store);
    let reopened = test_store(&dir);
    let relisted = reopened.list_threads().await.unwrap();
    let restored = relisted
        .iter()
        .find(|meta| meta.thread_id == id)
        .expect("the thread is listed after reopen");
    assert_eq!(restored.created_at, expected);
    assert_eq!(
        restored.created_at,
        reopened.get_thread(id).await.unwrap().created_at
    );
}

#[test]
fn legacy_index_json_without_created_at_falls_back_to_updated_at() {
    use crate::store::index::{IndexEntry, IndexSnapshot};

    let row = IndexEntry::new(
        ThreadId::new(),
        "legacy",
        "threads/legacy",
        chrono::Utc::now(),
    );
    let mut snapshot = serde_json::to_value(IndexSnapshot::from_entries(vec![row])).unwrap();
    // Simulate an `index.json` written before `created_at` existed.
    snapshot["threads"][0]
        .as_object_mut()
        .unwrap()
        .remove("created_at");
    let legacy_text = serde_json::to_string(&snapshot).unwrap();
    assert!(!legacy_text.contains("created_at"));

    let decoded: IndexSnapshot = serde_json::from_str(&legacy_text).unwrap();
    assert_eq!(decoded.threads.len(), 1);
    let row = &decoded.threads[0];
    assert_eq!(row.created_at, None);

    let meta = super::entry_to_meta(row);
    assert_eq!(meta.created_at, row.updated_at);
    assert_eq!(meta.updated_at, row.updated_at);
}

#[tokio::test]
async fn child_snapshots_batch_writes_but_in_process_index_stays_current() {
    use ark_common::ChildRunStatus::*;
    let dir = TempDir::new("child-index-batch");
    let store = test_store(&dir);
    let parent = store.create_thread("batch").await.unwrap().thread_id;
    let children = store.child_store(parent);
    let mut snapshots = 0;
    let mut previous = None;
    for i in 1..=20 {
        let child = ChildId::new();
        for status in [Queued, Running, Completed] {
            store
                .append_child_run(child_record(parent, child, status))
                .await
                .unwrap();
            let disk = std::fs::read(children.parent_paths().children_index()).unwrap();
            if previous.as_ref() != Some(&disk) {
                snapshots += 1;
            }
            previous = Some(disk);
            let current = children.index().unwrap();
            assert_eq!(current.children.len(), i);
            assert_eq!(current.children.last().unwrap().status, status);
        }
    }
    assert!(snapshots < 30, "{snapshots} full rewrites for 60 appends");
    assert_eq!(children.sync_index().unwrap(), children.entries());
}
