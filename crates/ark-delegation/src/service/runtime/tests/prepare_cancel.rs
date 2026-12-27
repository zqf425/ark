use super::*;

/// Hold the queued activity after the durable record and its handle are visible.
#[derive(Default)]
struct PausedActivity {
    entered: Notify,
    release: Notify,
}

#[async_trait::async_trait]
impl EventSink for PausedActivity {
    async fn publish(&self, _: ThreadId, event: RuntimeEvent) -> Result<RuntimeEvent> {
        if matches!(
            &event,
            RuntimeEvent::ChildActivity {
                status: ark_common::ChildRunStatus::Queued,
                ..
            }
        ) {
            self.entered.notify_one();
            self.release.notified().await;
        }
        Ok(event)
    }

    async fn subscribe(&self, _: ThreadId, _: u64) -> Result<ark_ports::Subscription> {
        unreachable!()
    }
}

async fn interrupted_prepare(background: bool, interrupt: bool) {
    let mut h = harness_async(FakeExecutor::new("must not run"), (true, 2, 4)).await;
    let pause = Arc::new(PausedActivity::default());
    let runtime = Arc::get_mut(&mut h.runtime).unwrap();
    Arc::get_mut(&mut runtime.core).unwrap().sink = pause.clone();
    let runtime = Arc::clone(&h.runtime);
    let request = h.request("prepare then interrupt");
    let caller = tokio::spawn(async move {
        if background {
            runtime.delegate_background(request).await.map(|_| ())
        } else {
            runtime.delegate(request).await.map(|_| ())
        }
    });
    tokio::time::timeout(Duration::from_secs(3), pause.entered.notified())
        .await
        .expect("queued event paused");
    let id = h.records().await[0].child_id;
    if interrupt {
        SubagentRegistry::abort_turn_children(&*h.runtime, h.parent, h.parent_turn);
    }
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    pause.release.notify_one();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let record = SubagentRegistry::get(&*h.runtime, id).unwrap();
            if !record.is_active() && !h.runtime.core.lock_handles().contains_key(&id) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("interrupted prepare must release its handle and converge");
    let records = h.records().await;
    assert_eq!(records.len(), 2);
    assert_eq!(records[1].status, ark_common::ChildRunStatus::Aborted);
}

#[tokio::test]
async fn child_prepare_interrupted_during_publish_is_aborted() {
    interrupted_prepare(true, true).await;
}

#[tokio::test]
async fn child_prepare_discarded_without_interrupt_never_starts() {
    interrupted_prepare(false, false).await;
}
