//! Host HTTP transport construction. A client initialization failure disables
//! only the affected network capability. Local stores are always available.
use ark_http::HttpPolicy;

/// Build the model or catalog Option<reqwest::Client> using the host HTTP policy.
pub(crate) fn model() -> Option<reqwest::Client> {
    build(&HttpPolicy::default(), "ark-llm/model")
}

/// Build the long-polling IM Option<reqwest::Client> using the host HTTP policy.
pub(crate) fn im() -> Option<reqwest::Client> {
    build(&HttpPolicy::default(), "ark-im/channel")
}

fn build(policy: &HttpPolicy, name: &'static str) -> Option<reqwest::Client> {
    // Streaming and long polling use phase-specific deadlines. Do not log a
    // raw error here, as a malformed proxy URL may carry credentials.
    ark_http::transport_client(policy, name, None)
        .map_err(
            |error| tracing::warn!(name, code = ?error.code, "managed HTTP transport unavailable"),
        )
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_common::ArkErrorCode;
    use ark_llm::{HttpModelClient, ModelCatalogClient, ProviderConfig};
    use ark_ports::{ModelClient, ModelRequest};

    #[tokio::test]
    async fn rejected_transport_does_not_fall_back_or_disable_independent_channels() {
        let policy = HttpPolicy {
            proxy: Some("http://user:proxy-secret@[invalid".into()),
            ..Default::default()
        };
        let transport = build(&policy, "ark-llm/model");
        assert!(transport.is_none());
        let config = ProviderConfig::new("named", "remote").with_api_key("model-secret");
        let model = HttpModelClient::with_transport(config.clone(), transport.clone());
        assert_eq!(model.provider_id(), "named");
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let error = model.stream(ModelRequest::default(), tx).await.unwrap_err();
        assert_eq!(error.code, ArkErrorCode::RuntimeUnavailable);
        assert!(!error.message.contains("secret"));
        assert!(rx.recv().await.is_none());
        let catalog = ModelCatalogClient::with_transport(transport);
        assert_eq!(
            catalog.list(&config).await.unwrap_err().code,
            ArkErrorCode::RuntimeUnavailable
        );
        assert!(im().is_some());

        let im = build(&policy, "ark-im/channel");
        assert!(im.is_none());
        let dir = tempfile::tempdir().unwrap();
        let store = ark_store::ImFileStore::open(dir.path()).unwrap();
        let service = ark_server::ImService::with_transport(std::sync::Arc::new(store), im);
        assert!(service.store().list_channels().unwrap().is_empty());
        assert_eq!(
            service.client().unwrap_err().code,
            ArkErrorCode::RuntimeUnavailable
        );
        assert_eq!(
            service.weixin_login_start().await.unwrap_err().code,
            ArkErrorCode::RuntimeUnavailable
        );
        assert!(super::model().is_some());
    }
}
