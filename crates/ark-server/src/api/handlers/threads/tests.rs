use std::sync::Arc;

use super::*;
use ark_common::{ChildId, TurnId};
use ark_config::{ConfigStore, RuntimeConfig};
use ark_obs::UsageRecorder;
use ark_ports::{
    BaseServices, ModelEndpoint, ProviderService, SessionStore, ThreadMeta, ToolRegistryPort,
};
use ark_store::{FileSessionStore, StoreConfig};
use axum::extract::{Path, State};

struct EmptyTools;

impl ToolRegistryPort for EmptyTools {
    fn names(&self) -> Vec<String> {
        Vec::new()
    }

    fn schemas(&self) -> Vec<serde_json::Value> {
        Vec::new()
    }

    fn version(&self) -> u64 {
        0
    }
}

struct NoopRunner;

#[async_trait::async_trait]
impl crate::TurnRunner for NoopRunner {
    async fn run_turn(&self, _job: crate::TurnJob) -> ark_common::Result<crate::TurnEnd> {
        Ok(crate::TurnEnd::Completed)
    }
}

#[derive(Default)]
struct Providers(std::sync::Mutex<Option<ark_contract::SpeechModelSelection>>);

#[async_trait::async_trait]
impl ProviderService for Providers {
    fn list(&self) -> ark_contract::ProviderListResponse {
        ark_contract::ProviderListResponse::default()
    }

    fn get(&self, _id: &str) -> ark_common::Result<ark_contract::ProviderEntry> {
        unreachable!("not used by this test")
    }

    fn speech_provider(&self) -> ark_common::Result<Option<ark_contract::SpeechProvider>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .as_ref()
            .map(|speech| ark_contract::SpeechProvider {
                base_url: "https://voice.example/v1".into(),
                model: speech.model.clone(),
                api_key: Some("sample-key".into()),
            }))
    }

    fn set_default_speech_model(
        &self,
        selection: Option<ark_contract::SpeechModelSelection>,
    ) -> ark_common::Result<ark_contract::ProviderListResponse> {
        *self.0.lock().unwrap() = selection.clone();
        Ok(ark_contract::ProviderListResponse {
            default_speech_model: selection,
            ..Default::default()
        })
    }

    fn upsert(
        &self,
        _entry: ark_contract::ProviderEntry,
        _make_default: bool,
    ) -> ark_common::Result<ark_contract::ProviderListResponse> {
        unreachable!("not used by this test")
    }

    fn delete(&self, _id: &str) -> ark_common::Result<ark_contract::ProviderListResponse> {
        unreachable!("not used by this test")
    }

    fn set_default(
        &self,
        _id: &str,
        _model: Option<&str>,
    ) -> ark_common::Result<ark_contract::ProviderListResponse> {
        unreachable!("not used by this test")
    }

    async fn test(
        &self,
        _request: ark_contract::ProviderTestRequest,
    ) -> ark_contract::ProviderTestResponse {
        unreachable!("not used by this test")
    }

    async fn models(
        &self,
        _request: ark_contract::ProviderModelCatalogRequest,
    ) -> ark_common::Result<ark_contract::ProviderModelCatalogResponse> {
        unreachable!("not used by this test")
    }

    fn resolve_endpoint(&self, id: Option<&str>) -> Option<ModelEndpoint> {
        (id == Some("known")).then(|| ModelEndpoint {
            provider_id: "known".to_string(),
            model: "model".to_string(),
            base_url: "https://example.invalid".to_string(),
            api_key: "secret".to_string(),
            endpoint_format: "openai".to_string(),
            custom_endpoint: None,
            max_tokens: None,
            temperature: None,
            reasoning_effort: None,
        })
    }

    fn context_window_for(
        &self,
        id: Option<&str>,
        model: Option<&str>,
    ) -> Option<ark_contract::ProviderContextWindow> {
        (id == Some("known") && model == Some("small")).then(|| {
            ark_contract::ProviderContextWindow {
                model: "small".into(),
                context_window_tokens: Some(4096),
                compaction_threshold_tokens: Some(ark_common::compaction_threshold(4096, 3072)),
            }
        })
    }
}

fn state(data_dir: &std::path::Path) -> AppState {
    let sessions =
        Arc::new(FileSessionStore::open(StoreConfig::new(data_dir)).expect("session store"));
    let store: Arc<dyn SessionStore> = sessions;
    AppState::new(
        store,
        Arc::new(EmptyTools),
        Arc::new(ConfigStore::new(RuntimeConfig::default())),
        Arc::new(UsageRecorder::new()),
        Arc::new(NoopRunner),
        data_dir.to_path_buf(),
        "test",
    )
    .with_base_services(BaseServices::new().with_providers(Arc::new(Providers::default())))
}

/// A fresh random data directory, removed when the guard drops.
///
/// `tempfile` names it uniquely, so two tests running in parallel can never
/// share one store directory or its lock file.
fn test_dir(tag: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(&format!("ark-thread-{tag}-"))
        .tempdir()
        .expect("temp dir is creatable")
}

mod children_active_tests;
mod list_and_projection_tests;
mod runtime_override_tests;
mod snapshot_tests;
mod speech_provider_tests;
mod workspace_tests;

#[tokio::test]
async fn manual_compaction_uses_the_selected_models_threshold_and_preserves_history_on_rejection() {
    let dir = test_dir("manual-budget");
    let state = state(dir.path());
    let thread_id = state
        .store
        .create_thread("compact")
        .await
        .unwrap()
        .thread_id;
    let turn_id = TurnId::new();
    let item = ark_contract::ThreadItem::new(turn_id, ark_contract::ItemKind::UserMessage)
        .with_text("original goal")
        .completed();
    state
        .store
        .append_event(
            thread_id,
            ark_contract::RuntimeEvent::ItemCreated {
                seq: 0,
                thread_id,
                turn_id,
                timestamp: chrono::Utc::now(),
                item,
            },
        )
        .await
        .unwrap();
    state
        .store
        .set_thread_runtime(
            thread_id,
            ark_contract::ThreadRuntimeSettings {
                provider_id: Some("known".into()),
                model: Some("small".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let error = crate::service::ensure_checkpoint(&state, thread_id)
        .await
        .unwrap_err();
    assert_eq!(error.code, ark_common::ArkErrorCode::ValidationError);
    let items = state.store.read_items(thread_id).await.unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(ark_agent::model_history(&items)[0].content, "original goal");

    state
        .store
        .set_thread_runtime(thread_id, Default::default())
        .await
        .unwrap();
    crate::service::ensure_checkpoint(&state, thread_id)
        .await
        .expect("reservation released");
}
