use std::sync::atomic::AtomicBool;

use ark_ports::Subscription;

use super::*;

async fn abort_in_queue(runtime: &DelegationRuntime, request: SubagentRequest) -> ChildId {
    let mut completions = runtime.subscribe_completions();
    let queued = runtime.queued_count();
    let child = runtime.delegate_background(request).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while runtime.queued_count() == queued {
            tokio::task::yield_now().await;
        }
        assert!(runtime.abort(child));
        completions.recv().await.unwrap();
        assert_eq!(
            runtime.get(child).unwrap().status,
            ark_common::ChildRunStatus::Aborted
        );
    })
    .await
    .expect("the child must be abortable while waiting for the slot");
    child
}

#[tokio::test]
async fn resume_after_queued_aborts_and_restart_restores_the_original_task_once() {
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let harness = harness_async(
        FakeExecutor::held("ok", started.clone(), release.clone()),
        (true, 1, 2),
    )
    .await;
    let runtime = Arc::clone(&harness.runtime);
    let blocker = harness.request("hold the slot");
    let running = tokio::spawn(async move { runtime.delegate(blocker).await });
    tokio::time::timeout(Duration::from_secs(3), started.notified())
        .await
        .unwrap();

    let original = "inspect module X without editing files";
    let child = abort_in_queue(&harness.runtime, harness.request(original)).await;
    let mut request = harness.request("cancelled correction");
    request.resume_child_id = Some(child);
    assert_eq!(
        abort_in_queue(&harness.runtime, request.clone()).await,
        child
    );
    release.notify_one();
    running.await.unwrap().unwrap();
    assert_eq!(harness.executor.seen().len(), 1);

    let policy = harness.runtime.core.policy.clone();
    drop(harness.runtime);
    drop(harness.store);
    let store = Arc::new(
        ark_store::FileSessionStore::open(ark_store::StoreConfig::new(harness._dir.path()))
            .unwrap(),
    );
    let executor = Arc::new(FakeExecutor::failing());
    let restarted = DelegationRuntime::new(store.clone(), store.clone(), policy, executor.clone());
    restarted.hydrate().await.unwrap();
    let mut completions = restarted.subscribe_completions();
    request.prompt = "now only the parser".into();
    let resumed = restarted
        .delegate_background(request.clone())
        .await
        .unwrap();
    assert_eq!(resumed, child);
    tokio::time::timeout(Duration::from_secs(3), completions.recv())
        .await
        .unwrap()
        .unwrap();
    let prompt = &executor.seen()[0].prompt;
    assert_eq!(prompt.matches(original).count(), 1, "{prompt}");
    assert!(prompt.ends_with(&request.prompt), "{prompt}");
    assert!(!prompt.contains("cancelled correction"));
    let latest = store
        .list_child_runs(harness.parent)
        .await
        .unwrap()
        .into_iter()
        .rfind(|record| record.child_id == child)
        .unwrap();
    assert_eq!(latest.resume_count, Some(2));
    assert_eq!(latest.prompt.as_ref(), Some(&request.prompt));

    // A running row is enough to rule out a second injection even though this
    // executor fails without writing user items to the session.
    request.prompt = "try again".into();
    restarted.delegate(request).await.unwrap();
    assert_eq!(executor.seen()[1].prompt, "try again");
}

#[tokio::test]
async fn resume_repeating_the_original_task_uses_the_message_once() {
    let harness = harness_async(FakeExecutor::new("ok"), (true, 1, 1)).await;
    let mut request = harness.request("inspect module X");
    // The runtime died after persisting queued but before starting the worker.
    let child = harness
        .runtime
        .prepare(request.clone())
        .await
        .unwrap()
        .record
        .child_id;
    harness.runtime.hydrate().await.unwrap();
    request.resume_child_id = Some(child);
    harness.runtime.delegate(request).await.unwrap();
    assert_eq!(harness.executor.seen()[0].prompt, "inspect module X");
}

#[tokio::test]
async fn resume_with_a_user_item_does_not_inject_the_queued_task() {
    let harness = harness_async(FakeExecutor::new("ok"), (true, 1, 1)).await;
    let child = harness
        .runtime
        .prepare_child(harness.request("original task"))
        .await
        .unwrap();
    harness.runtime.abort_all().await;
    // Historical runs may lack a running row. Session history still wins.
    let thread_id = ThreadId::from_uuid(child.as_uuid());
    let turn_id = TurnId::new();
    let item = ark_contract::ThreadItem::new(turn_id, ark_contract::item::ItemKind::UserMessage)
        .with_text("original task")
        .completed();
    harness
        .store
        .append_event(
            thread_id,
            RuntimeEvent::ItemCompleted {
                seq: 0,
                thread_id,
                turn_id,
                timestamp: Utc::now(),
                item,
            },
        )
        .await
        .unwrap();
    let mut request = harness.request("new message");
    request.resume_child_id = Some(child);
    harness.runtime.delegate(request).await.unwrap();
    assert_eq!(harness.executor.seen()[0].prompt, "new message");
}

struct CompletionGateSink {
    inner: Arc<ark_store::FileSessionStore>,
    block: AtomicBool,
    entered: Notify,
    release: Notify,
}

impl CompletionGateSink {
    fn new(inner: Arc<ark_store::FileSessionStore>) -> Self {
        Self {
            inner,
            block: AtomicBool::new(true),
            entered: Notify::new(),
            release: Notify::new(),
        }
    }
}

#[async_trait::async_trait]
impl EventSink for CompletionGateSink {
    async fn publish(
        &self,
        thread: ThreadId,
        event: RuntimeEvent,
    ) -> ark_common::Result<RuntimeEvent> {
        if matches!(event, RuntimeEvent::ChildCompleted { .. })
            && self.block.swap(false, Ordering::SeqCst)
        {
            self.entered.notify_one();
            self.release.notified().await;
        }
        EventSink::publish(&*self.inner, thread, event).await
    }

    async fn subscribe(
        &self,
        thread: ThreadId,
        since_seq: u64,
    ) -> ark_common::Result<Subscription> {
        EventSink::subscribe(&*self.inner, thread, since_seq).await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_old_run_cleanup_does_not_remove_a_resumed_runs_handle() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        ark_store::FileSessionStore::open(ark_store::StoreConfig::new(dir.path())).unwrap(),
    );
    let parent = SessionStore::create_thread(&*store, "parent")
        .await
        .unwrap()
        .thread_id;
    let child = ChildId::new();
    let mut failed = ark_ports::ChildRunRecord::queued(
        child,
        parent,
        TurnId::new(),
        "resumable",
        chrono::Utc::now(),
    );
    failed.status = ark_common::ChildRunStatus::Failed;
    failed.ended_at = Some(chrono::Utc::now());
    failed.error = Some("first attempt failed".to_string());
    failed.notify_parent = false;
    SessionStore::append_child_run(&*store, failed)
        .await
        .unwrap();

    let sink = Arc::new(CompletionGateSink::new(Arc::clone(&store)));
    let runtime = Arc::new(DelegationRuntime::new(
        store.clone() as Arc<dyn SessionStore>,
        sink.clone() as Arc<dyn EventSink>,
        Arc::new(LivePolicy {
            enabled: true,
            max_concurrency: 1,
            max_queued: 1,
        }),
        Arc::new(FakeExecutor::failing()),
    ));
    runtime.hydrate().await.unwrap();
    let mut request = SubagentRequest {
        parent_thread_id: parent,
        parent_turn_id: TurnId::new(),
        label: "resumable".to_string(),
        prompt: "try again".to_string(),
        resume_child_id: Some(child),
        ..SubagentRequest::default()
    };
    runtime.prepare_child(request.clone()).await.unwrap();
    let worker_runtime = Arc::clone(&runtime);
    let running = tokio::spawn(async move { worker_runtime.run_child(child).await });
    tokio::time::timeout(Duration::from_secs(2), sink.entered.notified())
        .await
        .expect("the first resume must reach completion publication");

    request.prompt = "newer resume".to_string();
    runtime.prepare_child(request).await.unwrap();
    sink.release.notify_one();
    let outcome = tokio::time::timeout(Duration::from_secs(2), running)
        .await
        .expect("the first resume must finish")
        .unwrap()
        .unwrap();
    assert_eq!(outcome.status, ark_common::ChildRunStatus::Failed);
    assert!(
        SubagentRegistry::abort(&*runtime, child),
        "the newer resume's control handle must survive the old RunSlot cleanup"
    );
    runtime.abort_all().await;
}

#[tokio::test]
async fn resume_persists_the_effective_configuration_overrides() {
    let harness = harness_async(FakeExecutor::failing(), (true, 2, 4)).await;
    let failed = harness
        .runtime
        .delegate(harness.request("first try"))
        .await
        .unwrap();
    assert_eq!(failed.status, ark_common::ChildRunStatus::Failed);

    let mut request = harness.request("corrected instruction");
    request.resume_child_id = Some(failed.child_id);
    request.model = Some("resumed-model".to_string());
    request.provider_id = Some("resumed-provider".to_string());
    request.autonomy = Some("unattended".to_string());
    let resumed = harness.runtime.delegate(request).await.unwrap();

    assert_eq!(resumed.model.as_deref(), Some("resumed-model"));
    assert_eq!(resumed.provider_id.as_deref(), Some("resumed-provider"));
    let latest = harness.latest(failed.child_id).await;
    assert_eq!(latest.model.as_deref(), Some("resumed-model"));
    assert_eq!(latest.provider_id.as_deref(), Some("resumed-provider"));
    assert_eq!(latest.autonomy.as_deref(), Some("unattended"));
    assert_eq!(latest.resume_count, Some(1));
}
