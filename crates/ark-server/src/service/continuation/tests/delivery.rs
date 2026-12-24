use super::*;

struct NoticeModel {
    state: AppState,
    thread: ThreadId,
    has_notice: Mutex<Vec<bool>>,
}
impl ark_ports::SandboxPolicy for NoticeModel {
    fn decide(&self, _: &str, _: &ark_ports::ToolArgs) -> ark_ports::SandboxDecision {
        ark_ports::SandboxDecision::ReadOnly
    }
}
#[async_trait::async_trait]
impl ark_ports::ModelClient for NoticeModel {
    fn provider_id(&self) -> &str {
        "local"
    }
    fn model(&self) -> &str {
        "local"
    }
    async fn stream(
        &self,
        req: ModelRequest,
        _: tokio::sync::mpsc::Sender<ark_ports::ModelChunk>,
    ) -> Result<ark_ports::ModelResponse> {
        let n = {
            let mut h = self.has_notice.lock().unwrap();
            h.push(
                req.messages
                    .iter()
                    .any(|m| m.content.contains("[child agent result]")),
            );
            h.len()
        };
        if n == 1 {
            self.state
                .store
                .append_event(
                    self.thread,
                    RuntimeEvent::ChildCompleted {
                        seq: 0,
                        thread_id: self.thread,
                        timestamp: Utc::now(),
                        notification_id: "fresh".into(),
                        child_id: ChildId::new(),
                        label: "worker".into(),
                        status: ark_common::ChildRunStatus::Completed,
                        summary: Some("unique result".into()),
                        error: None,
                        usage: None,
                        tool_invocations: None,
                    },
                )
                .await
                .unwrap();
            assert_eq!(
                deliver_child_notice_now(self.state.clone(), self.thread).await,
                self.state.config.snapshot().subagents.auto_continue
            );
        }
        let tool_calls = if n == 2 {
            vec![("call-1".into(), "ls".into(), serde_json::json!({}))]
        } else {
            vec![]
        };
        Ok(ark_ports::ModelResponse {
            text: format!("done {n}"),
            tool_calls,
            ..Default::default()
        })
    }
}
async fn model_rounds_with_notice(enabled: bool) -> Vec<bool> {
    let h = Harness::new(enabled);
    let thread = h.store.create_thread("probe").await.unwrap().thread_id;
    let turn = ark_common::TurnId::new();
    let cancel = ark_agent::CancelToken::new();
    let reg = h
        .state
        .turns
        .try_register(thread, turn, cancel.clone())
        .unwrap();
    let model = Arc::new(NoticeModel {
        state: h.state.clone(),
        thread,
        has_notice: Mutex::new(vec![]),
    });
    let events = ark_agent::TurnEvents::new(thread, turn);
    let mut r = ark_agent::Reactor::new(ark_agent::ReactorConfig {
        model: model.clone(),
        tools: Arc::new(ark_agent::exec::MapToolRunner::new()),
        writer: Arc::new(ark_agent::MemoryWriter::for_turn(events.clone())),
        gates: Arc::new(ark_agent::AllowAllGates),
        sandbox: model.clone(),
        events,
        cancel,
        seed: Default::default(),
        machine: ark_agent::TurnMachine::new(Default::default()),
        chunk_buffer: 8,
        concurrency: None,
        steer_attachment_resolver: None,
    })
    .with_notices(reg.notice);
    r.push_user("finish now");
    r.run().await.unwrap();
    let result = model.has_notice.lock().unwrap().clone();
    assert_eq!(r.delivered_notifications().len(), usize::from(enabled));
    result
}
#[tokio::test]
async fn disabled_followups_do_not_extend_the_final_round() {
    assert_eq!(model_rounds_with_notice(false).await, vec![false]);
}
#[tokio::test]
async fn a_delivered_notice_survives_the_tool_round() {
    assert_eq!(
        model_rounds_with_notice(true).await,
        vec![false, true, true]
    );
}
