use super::*;
use ark_agent::{ApprovalReply, ApprovalRequest, ToolCallRequest};

#[tokio::test]
async fn child_approval_is_owned_by_live_parent_and_denied_when_it_ends() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        ark_store::FileSessionStore::open(ark_store::StoreConfig::new(dir.path())).unwrap(),
    );
    let parent = store.create_thread("parent").await.unwrap();
    let executor = executor_with_model(
        store.clone(),
        dir.path(),
        Arc::new(UnknownToolThenAnswerModel(AtomicUsize::new(0))),
    );
    let mut ctx = child_context(parent.thread_id, ChildId::new(), "edit");
    let broker = Arc::new(ark_server::InteractiveGates::new());
    let lease = executor.parents.enter(
        parent.thread_id,
        ctx.parent_turn_id,
        None,
        ark_common::Autonomy::Strict,
        Some(broker.clone()),
    );
    executor.bind_child(&mut ctx).await.unwrap();
    assert_eq!(ctx.autonomy.as_deref(), Some("strict"));
    let gates = executor.gates(&ctx, &ark_contract::ApprovalSettings::default());
    let request = |id: &str| {
        ApprovalRequest::new(
            id,
            ToolCallRequest::new("key", "edit", serde_json::json!({})),
            "edit file",
        )
    };
    let gate = gates.prepare_approval(request("first")).unwrap();
    let first = tokio::spawn(gate);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let events = store.replay_events(parent.thread_id, 0).await.unwrap();
            if events.iter().any(|e| {
                matches!(e, RuntimeEvent::ApprovalRequested {
                    approval_id, summary, turn_id, ..
                } if approval_id == "first" && summary.contains(&ctx.child_id.to_string())
                    && *turn_id == ctx.parent_turn_id)
            }) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(broker.resolve_approval("first", true));
    assert_eq!(first.await.unwrap().unwrap(), ApprovalReply::Approved);
    let second = gates.prepare_approval(request("second")).unwrap();
    drop(lease);
    assert!(
        !tokio::time::timeout(std::time::Duration::from_secs(2), second)
            .await
            .unwrap()
            .unwrap()
            .approved()
    );
    assert!(broker.pending_approval_ids().is_empty());
    let events = store.replay_events(parent.thread_id, 0).await.unwrap();
    assert!(events.iter().any(|e| {
        matches!(e, RuntimeEvent::ApprovalResolved {
            approval_id, approved: false, ..
        } if approval_id == "second")
    }));
    let settings = ark_contract::ApprovalSettings {
        on_unattended: ark_contract::UnattendedApproval::Allow,
        ..Default::default()
    };
    let detached = executor.gates(&ctx, &settings);
    assert!(!detached
        .prepare_approval(request("third"))
        .unwrap()
        .await
        .unwrap()
        .approved());
    ctx.interactive = false;
    let unattended = executor.gates(&ctx, &settings);
    assert!(unattended
        .prepare_approval(request("fourth"))
        .unwrap()
        .await
        .unwrap()
        .approved());
}

#[tokio::test]
async fn child_keeps_effective_parent_model_if_thread_changes_during_the_turn() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        ark_store::FileSessionStore::open(ark_store::StoreConfig::new(dir.path())).unwrap(),
    );
    let mut parent = store.create_thread("parent").await.unwrap();
    let executor = executor_with_model(
        store.clone(),
        dir.path(),
        Arc::new(UnknownToolThenAnswerModel(AtomicUsize::new(0))),
    );
    let mut entry = ark_contract::ProviderEntry::new("parent-p", "original-model");
    entry.base_url = "https://gateway.invalid".into();
    entry.api_key = Some("test-key".into());
    entry.endpoint_format = "openai_chat".into();
    executor.providers.upsert(entry, true).unwrap();
    let mut ctx = child_context(parent.thread_id, ChildId::new(), "review");
    let provider = executor.provider_for(Some("parent-p"), None).unwrap();
    let _lease = executor.parents.enter(
        parent.thread_id,
        ctx.parent_turn_id,
        provider
            .as_ref()
            .map(|p| (p.provider_id.as_str(), p.model.as_str())),
        ark_common::Autonomy::WorkspaceWrite,
        None,
    );
    parent.runtime.model = Some("replacement-model".into());
    parent.runtime.provider_id = Some("replacement".into());
    parent.runtime.autonomy = Some("strict".into());
    store
        .set_thread_runtime(parent.thread_id, parent.runtime)
        .await
        .unwrap();
    executor.bind_child(&mut ctx).await.unwrap();
    assert_eq!(ctx.model.as_deref(), Some("original-model"));
    assert_eq!(ctx.provider_id.as_deref(), Some("parent-p"));
    assert_eq!(ctx.autonomy.as_deref(), Some("workspace_write"));
    let actual = executor
        .inherited_settings(&ctx, &executor.config.snapshot())
        .await
        .unwrap();
    assert_eq!(actual.autonomy, ark_common::Autonomy::Strict);
    ctx.autonomy = Some("unattended".into());
    assert!(executor.bind_child(&mut ctx).await.is_err());
}

#[tokio::test]
async fn child_settings_are_bound_before_the_slot_opens() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        ark_store::FileSessionStore::open(ark_store::StoreConfig::new(dir.path())).unwrap(),
    );
    let mut parent = store.create_thread("parent").await.unwrap();
    parent.runtime.autonomy = Some("strict".into());
    store
        .set_thread_runtime(parent.thread_id, parent.runtime.clone())
        .await
        .unwrap();
    let executor = Arc::new(executor_with_model(
        store.clone(),
        dir.path(),
        Arc::new(UnknownToolThenAnswerModel(AtomicUsize::new(0))),
    ));
    let mut entry = ark_contract::ProviderEntry::new("provider-a", "model-a");
    entry.base_url = "https://gateway.invalid".into();
    entry.api_key = Some("test-key".into());
    entry.endpoint_format = "openai_chat".into();
    executor.providers.upsert(entry, true).unwrap();
    let mut config = RuntimeConfig::default();
    config.subagents.enabled = true;
    let runtime = ark_delegation::DelegationRuntime::new(
        store.clone(),
        store.clone(),
        Arc::new(ConfigSubagentPolicy::new(Arc::new(
            ark_config::ConfigStore::new(config),
        ))),
        executor.clone(),
    );
    let prepared = runtime
        .prepare(ark_ports::SubagentRequest {
            parent_thread_id: parent.thread_id,
            parent_turn_id: TurnId::new(),
            prompt: "check".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    parent.runtime.autonomy = Some("unattended".into());
    parent.runtime.provider_id = Some("provider-b".into());
    parent.runtime.model = Some("model-b".into());
    store
        .set_thread_runtime(parent.thread_id, parent.runtime)
        .await
        .unwrap();
    let settings = executor
        .inherited_settings(&prepared.ctx, &executor.config.snapshot())
        .await
        .unwrap();
    assert_eq!(settings.autonomy, ark_tool::Autonomy::Strict);
    assert_eq!(settings.provider_id.as_deref(), Some("provider-a"));
    assert_eq!(settings.model_override.as_deref(), Some("model-a"));
    assert_eq!(prepared.record.autonomy.as_deref(), Some("strict"));
    assert_eq!(prepared.record.provider_id, settings.provider_id);
    assert_eq!(prepared.record.model, settings.model_override);
}
