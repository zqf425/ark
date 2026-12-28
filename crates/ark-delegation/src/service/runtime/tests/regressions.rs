use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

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

#[tokio::test]
async fn cancelled_waiters_cannot_receive_slots_while_publishing_completion() {
    let harness = harness_async(FakeExecutor::new("done"), (true, 1, 1)).await;
    let sink = Arc::new(CompletionGateSink::new(harness.store.clone()));
    let runtime = DelegationRuntime::new(
        harness.store.clone(),
        sink.clone(),
        harness.runtime.core.policy.clone(),
        harness.executor.clone(),
    );
    let mut completions = runtime.subscribe_completions();
    let gate = &runtime.core.slot_gate;
    let held = gate.acquire(1, 1).await.unwrap();
    let child = runtime
        .delegate_background(harness.request("queued"))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while runtime.queued_count() == 0 {
            tokio::task::yield_now().await;
        }
        assert!(runtime.abort(child));
        sink.entered.notified().await;
        drop(held);
        assert_eq!(gate.active(), 0, "the cancelled run took the freed slot");
        sink.release.notify_one();
        assert_eq!(completions.recv().await.unwrap(), harness.parent);
    })
    .await
    .expect("the queued cancellation must publish its completion");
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
    let previous_turn = request.parent_turn_id;
    request.parent_turn_id = TurnId::new();
    let current_turn = request.parent_turn_id;
    runtime.prepare_child(request).await.unwrap();
    let current = runtime.core.lock_handles().get(&child).unwrap().clone();
    runtime.abort_turn_children(parent, previous_turn);
    assert!(!current.is_cancelled());
    runtime.abort_turn_children(parent, current_turn);
    assert!(current.is_cancelled());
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
async fn a_direct_resume_replaces_a_handle_still_publishing_its_completion() {
    let harness = harness_async(FakeExecutor::failing(), (true, 1, 1)).await;
    let runtime = &harness.runtime;
    let child = runtime
        .prepare_child(harness.request("first"))
        .await
        .unwrap();
    let old = runtime.core.lock_handles()[&child].clone();
    runtime.run_child(child).await.unwrap();

    // Reproduce the interval after publishing the terminal record and before
    // the old RunSlot removes its handle. No worker runs until the next await.
    runtime.core.lock_handles().insert(child, old.clone());
    let mut request = harness.request("next");
    request.resume_child_id = Some(child);
    request.parent_turn_id = TurnId::new();
    let turn = request.parent_turn_id;
    let prepared = runtime.prepare(request).await.unwrap();
    let result = runtime.start_supervised(prepared);
    let current = runtime.core.lock_handles()[&child].clone();
    assert!(!Arc::ptr_eq(&current, &old));
    runtime.abort_turn_children(harness.parent, harness.parent_turn);
    assert!(!current.is_cancelled());
    runtime.abort_turn_children(harness.parent, turn);
    assert!(current.is_cancelled());
    let outcome = runtime.await_supervised(result).await.unwrap();
    assert_eq!(outcome.status, ark_common::ChildRunStatus::Aborted);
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

#[tokio::test]
async fn a_rejected_resume_restores_the_hydrated_foreground_record() {
    struct RejectBinding;

    #[async_trait::async_trait]
    impl ChildTurnExecutor for RejectBinding {
        async fn bind_child(&self, ctx: &mut ChildTurnContext) -> Result<()> {
            assert_eq!(ctx.provider_id.as_deref(), Some("new-provider"));
            assert_eq!(ctx.model, None);
            Err(ArkError::validation("binding rejected"))
        }

        async fn run_child_turn(&self, _: ChildTurnContext) -> Result<ChildTurnReport> {
            unreachable!()
        }
    }

    let harness = harness_async(FakeExecutor::failing(), (true, 1, 1)).await;
    let mut request = harness.request("original task");
    request.provider_id = Some("original-provider".into());
    request.model = Some("original-model".into());
    let child = harness.runtime.delegate(request).await.unwrap().child_id;
    let original = harness.latest(child).await;
    let restarted = DelegationRuntime::new(
        harness.store.clone(),
        harness.store.clone(),
        harness.runtime.core.policy.clone(),
        Arc::new(RejectBinding),
    );
    assert_eq!(restarted.hydrate().await.unwrap(), 1);
    let mut resume = harness.request("new task");
    resume.resume_child_id = Some(child);
    resume.provider_id = Some("new-provider".into());
    let err = restarted.prepare(resume).await.unwrap_err();
    assert_eq!(err.message, "binding rejected");
    assert_eq!(restarted.get(child).unwrap(), original);
    assert!(!restarted.abort(child));
}

struct FlakyPublishStore {
    inner: Arc<ark_store::FileSessionStore>,
    list_failures: AtomicU32,
    list_calls: AtomicU32,
}

impl FlakyPublishStore {
    fn new(inner: Arc<ark_store::FileSessionStore>, list_failures: u32) -> Self {
        Self {
            inner,
            list_failures: AtomicU32::new(list_failures),
            list_calls: AtomicU32::new(0),
        }
    }
}

#[async_trait::async_trait]
impl SessionStore for FlakyPublishStore {
    async fn create_thread(&self, title: &str) -> ark_common::Result<ark_ports::ThreadMeta> {
        SessionStore::create_thread(&*self.inner, title).await
    }
    async fn list_threads(&self) -> ark_common::Result<Vec<ark_ports::ThreadMeta>> {
        SessionStore::list_threads(&*self.inner).await
    }
    async fn get_thread(&self, thread: ThreadId) -> ark_common::Result<ark_ports::ThreadMeta> {
        SessionStore::get_thread(&*self.inner, thread).await
    }
    async fn rename_thread(
        &self,
        thread: ThreadId,
        title: &str,
    ) -> ark_common::Result<ark_ports::ThreadMeta> {
        SessionStore::rename_thread(&*self.inner, thread, title).await
    }
    async fn set_archived(
        &self,
        thread: ThreadId,
        archived: bool,
    ) -> ark_common::Result<ark_ports::ThreadMeta> {
        SessionStore::set_archived(&*self.inner, thread, archived).await
    }
    async fn set_thread_runtime(
        &self,
        thread: ThreadId,
        runtime: ark_contract::ThreadRuntimeSettings,
    ) -> ark_common::Result<ark_ports::ThreadMeta> {
        SessionStore::set_thread_runtime(&*self.inner, thread, runtime).await
    }
    async fn delete_thread(&self, thread: ThreadId) -> ark_common::Result<()> {
        SessionStore::delete_thread(&*self.inner, thread).await
    }
    async fn append_event(
        &self,
        thread: ThreadId,
        event: RuntimeEvent,
    ) -> ark_common::Result<RuntimeEvent> {
        SessionStore::append_event(&*self.inner, thread, event).await
    }
    async fn replay_events(
        &self,
        thread: ThreadId,
        since_seq: u64,
    ) -> ark_common::Result<Vec<RuntimeEvent>> {
        SessionStore::replay_events(&*self.inner, thread, since_seq).await
    }
    async fn replay_child_completion_events(
        &self,
        thread: ThreadId,
    ) -> ark_common::Result<Vec<RuntimeEvent>> {
        SessionStore::replay_child_completion_events(&*self.inner, thread).await
    }
    async fn replay_interaction_events(
        &self,
        thread: ThreadId,
    ) -> ark_common::Result<Vec<RuntimeEvent>> {
        SessionStore::replay_interaction_events(&*self.inner, thread).await
    }
    async fn replay_attachment_events(
        &self,
        thread: ThreadId,
    ) -> ark_common::Result<Vec<RuntimeEvent>> {
        SessionStore::replay_attachment_events(&*self.inner, thread).await
    }
    async fn replay_events_of_kinds(
        &self,
        thread: ThreadId,
        kinds: &[ark_contract::EventKind],
    ) -> ark_common::Result<ark_ports::ProjectionReplay> {
        SessionStore::replay_events_of_kinds(&*self.inner, thread, kinds).await
    }
    async fn read_item_snapshot(
        &self,
        thread: ark_common::ThreadId,
        kinds: &[ark_contract::EventKind],
    ) -> ark_common::Result<ark_ports::ItemSnapshot> {
        self.inner.read_item_snapshot(thread, kinds).await
    }

    async fn replay_with_watermark(
        &self,
        thread: ark_common::ThreadId,
        since_seq: u64,
    ) -> ark_common::Result<ark_ports::ProjectionReplay> {
        self.inner.replay_with_watermark(thread, since_seq).await
    }

    async fn highest_seq(&self, thread: ThreadId) -> ark_common::Result<u64> {
        SessionStore::highest_seq(&*self.inner, thread).await
    }
    async fn read_items(
        &self,
        thread: ThreadId,
    ) -> ark_common::Result<Vec<ark_contract::ThreadItem>> {
        SessionStore::read_items(&*self.inner, thread).await
    }
    async fn subscribe(
        &self,
        thread: ThreadId,
        since_seq: u64,
    ) -> ark_common::Result<ark_ports::SubscribeTicket> {
        SessionStore::subscribe(&*self.inner, thread, since_seq).await
    }
    async fn fork_thread(
        &self,
        thread: ThreadId,
        upto_seq: u64,
    ) -> ark_common::Result<ark_ports::ThreadMeta> {
        SessionStore::fork_thread(&*self.inner, thread, upto_seq).await
    }
    async fn rewind_thread(
        &self,
        thread: ThreadId,
        rewind_from_seq: u64,
        target_turn_id: Option<TurnId>,
    ) -> ark_common::Result<ark_contract::RewindResponse> {
        SessionStore::rewind_thread(&*self.inner, thread, rewind_from_seq, target_turn_id).await
    }
    async fn rewind_record(
        &self,
        thread: ThreadId,
        rewind_from_seq: Option<u64>,
        target_turn_id: Option<TurnId>,
    ) -> ark_common::Result<Option<ark_contract::RewindResponse>> {
        SessionStore::rewind_record(&*self.inner, thread, rewind_from_seq, target_turn_id).await
    }
    async fn create_child_run(
        &self,
        parent: ThreadId,
        child: ChildId,
        label: &str,
    ) -> ark_common::Result<()> {
        SessionStore::create_child_run(&*self.inner, parent, child, label).await
    }
    async fn append_child_run(&self, record: ark_ports::ChildRunRecord) -> ark_common::Result<()> {
        SessionStore::append_child_run(&*self.inner, record).await
    }
    async fn list_child_runs(
        &self,
        parent: ThreadId,
    ) -> ark_common::Result<Vec<ark_ports::ChildRunRecord>> {
        self.list_calls.fetch_add(1, Ordering::SeqCst);
        if self.list_failures.load(Ordering::SeqCst) > 0 {
            self.list_failures.fetch_sub(1, Ordering::SeqCst);
            return Err(ark_common::ArkError::internal(
                "injected list_child_runs failure",
            ));
        }
        SessionStore::list_child_runs(&*self.inner, parent).await
    }
    async fn delete_child_run(&self, parent: ThreadId, child: ChildId) -> ark_common::Result<bool> {
        SessionStore::delete_child_run(&*self.inner, parent, child).await
    }
}

struct FlakyPublishSink {
    inner: Arc<ark_store::FileSessionStore>,
    publish_failures: AtomicU32,
    publish_calls: AtomicU32,
}

#[async_trait::async_trait]
impl EventSink for FlakyPublishSink {
    async fn publish(
        &self,
        thread: ThreadId,
        event: RuntimeEvent,
    ) -> ark_common::Result<RuntimeEvent> {
        if matches!(event, RuntimeEvent::ChildCompleted { .. }) {
            self.publish_calls.fetch_add(1, Ordering::SeqCst);
            if self.publish_failures.load(Ordering::SeqCst) > 0 {
                self.publish_failures.fetch_sub(1, Ordering::SeqCst);
                return Err(ark_common::ArkError::internal("injected publish failure"));
            }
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

fn completed_record(parent: ThreadId, child: ChildId, summary: &str) -> ark_ports::ChildRunRecord {
    let mut record =
        ark_ports::ChildRunRecord::queued(child, parent, TurnId::new(), "scan", chrono::Utc::now());
    record.status = ark_common::ChildRunStatus::Completed;
    record.ended_at = Some(chrono::Utc::now());
    record.summary = Some(summary.to_string());
    record.notify_parent = true;
    record
}

async fn completion_count(store: &ark_store::FileSessionStore, parent: ThreadId) -> usize {
    SessionStore::replay_child_completion_events(store, parent)
        .await
        .unwrap()
        .into_iter()
        .filter(|event| matches!(event, RuntimeEvent::ChildCompleted { .. }))
        .count()
}

#[tokio::test(start_paused = true)]
async fn publish_completion_retries_transient_store_and_sink_errors() {
    let dir = tempfile::tempdir().unwrap();
    let inner = Arc::new(
        ark_store::FileSessionStore::open(ark_store::StoreConfig::new(dir.path())).unwrap(),
    );
    let parent = SessionStore::create_thread(&*inner, "parent")
        .await
        .unwrap()
        .thread_id;
    let child = ChildId::new();
    let record = completed_record(parent, child, "done");
    SessionStore::append_child_run(&*inner, record.clone())
        .await
        .unwrap();

    let store = Arc::new(FlakyPublishStore::new(Arc::clone(&inner), 2));
    let sink = Arc::new(FlakyPublishSink {
        inner: Arc::clone(&inner),
        publish_failures: AtomicU32::new(1),
        publish_calls: AtomicU32::new(0),
    });
    let runtime = DelegationRuntime::new(
        store.clone(),
        sink.clone(),
        Arc::new(LivePolicy {
            enabled: true,
            max_concurrency: 1,
            max_queued: 1,
        }),
        Arc::new(FakeExecutor::new("ok")),
    );
    let publish = {
        let runtime = runtime.clone();
        let record = record.clone();
        tokio::spawn(async move {
            runtime.core.publish_completion(&record).await;
        })
    };
    tokio::task::yield_now().await;
    assert_eq!(store.list_calls.load(Ordering::SeqCst), 1);
    let started = tokio::time::Instant::now();
    for delay in [100_u64, 400, 1_600] {
        tokio::time::advance(Duration::from_millis(delay)).await;
        tokio::task::yield_now().await;
    }
    publish.await.unwrap();
    assert_eq!(started.elapsed(), Duration::from_millis(2_100));
    assert!(store.list_calls.load(Ordering::SeqCst) >= 3);
    assert_eq!(sink.publish_calls.load(Ordering::SeqCst), 2);
    assert_eq!(completion_count(&inner, parent).await, 1);
}

#[tokio::test(start_paused = true)]
async fn publish_completion_does_not_retry_an_authoritative_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let inner = Arc::new(
        ark_store::FileSessionStore::open(ark_store::StoreConfig::new(dir.path())).unwrap(),
    );
    let parent = SessionStore::create_thread(&*inner, "parent")
        .await
        .unwrap()
        .thread_id;
    let child = ChildId::new();
    let stale = completed_record(parent, child, "old");
    let mut newer = stale.clone();
    newer.summary = Some("new".into());
    SessionStore::append_child_run(&*inner, stale.clone())
        .await
        .unwrap();
    SessionStore::append_child_run(&*inner, newer)
        .await
        .unwrap();

    let store = Arc::new(FlakyPublishStore::new(Arc::clone(&inner), 0));
    let sink = Arc::new(FlakyPublishSink {
        inner: Arc::clone(&inner),
        publish_failures: AtomicU32::new(0),
        publish_calls: AtomicU32::new(0),
    });
    let runtime = DelegationRuntime::new(
        store.clone(),
        sink.clone(),
        Arc::new(LivePolicy {
            enabled: true,
            max_concurrency: 1,
            max_queued: 1,
        }),
        Arc::new(FakeExecutor::new("ok")),
    );
    runtime.core.publish_completion(&stale).await;
    tokio::time::advance(Duration::from_millis(2_100)).await;
    assert_eq!(store.list_calls.load(Ordering::SeqCst), 1);
    assert_eq!(sink.publish_calls.load(Ordering::SeqCst), 0);
    assert_eq!(completion_count(&inner, parent).await, 0);
}
