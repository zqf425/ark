//! The runtime's provider store is the only writer of providers.json.
//! The host reads the selected model for each capture. Never forward the arkd bearer
//! token, cookies, or provider settings to the transcription client.
use reqwest::{Client, StatusCode, Url};
use serde_json::Value;
use std::time::Duration;

const UNAVAILABLE: &str = "settings_unavailable";
const PATH: &str = "/v1/runtime/speech-provider";

pub(super) struct Service {
    base: String,
    pub(super) model: String,
    pub(super) key: String,
}

impl Service {
    /// Validate a base URL, model name and optional key (strings). Returns a service or error key.
    pub(super) fn new(base: &str, model: &str, key: &str) -> Result<Self, &'static str> {
        let base = normalize_url(base)?;
        let model = model.trim();
        if model.is_empty() || model.len() > 512 || model.chars().any(char::is_control) {
            return Err("invalid_model");
        }
        let key = key.trim();
        if key.len() > 8192 || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("invalid_key");
        }
        Ok(Self {
            base,
            model: model.to_owned(),
            key: key.to_owned(),
        })
    }

    /// Build the transcription endpoint from this validated service. Returns the full URL string.
    pub(super) fn endpoint(&self) -> String {
        if self.base.ends_with("/audio/transcriptions") {
            self.base.clone()
        } else {
            format!("{}/audio/transcriptions", self.base)
        }
    }

    fn decode(data: &str) -> Result<Self, &'static str> {
        let doc: Value = serde_json::from_str(data).map_err(|_| UNAVAILABLE)?;
        let key = match &doc["api_key"] {
            Value::Null => "",
            Value::String(value) => value.as_str(),
            _ => return Err(UNAVAILABLE),
        };
        Self::new(
            doc["base_url"].as_str().ok_or(UNAVAILABLE)?,
            doc["model"].as_str().ok_or(UNAVAILABLE)?,
            key,
        )
        .map_err(|_| UNAVAILABLE)
    }
}

fn normalize_url(base: &str) -> Result<String, &'static str> {
    let base = base.trim();
    if base.len() > 2048 || base.chars().any(char::is_whitespace) || base.contains('\\') {
        return Err("invalid_url");
    }
    let mut url = Url::parse(base).map_err(|_| "invalid_url")?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if !(url.scheme() == "https" || (url.scheme() == "http" && local))
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query().is_some()
    {
        return Err("invalid_url");
    }
    if url.path().trim_matches('/').is_empty() {
        url.set_path("/v1");
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// Read the provider for one capture using the optional runtime token.
/// Returns the resolved speech service, or None for system dictation.
pub(super) async fn resolve(token: Option<String>) -> Result<Option<Service>, &'static str> {
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|_| UNAVAILABLE)?;
    let url = format!("http://{}{PATH}", crate::runtime::RUNTIME_ADDRESS);
    let mut request = client.get(url);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.map_err(|_| UNAVAILABLE)?;
    // Older runtimes did not expose the desktop transcription route.
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !response.status().is_success() {
        return Err(UNAVAILABLE);
    }
    let body = response.text().await.map_err(|_| UNAVAILABLE)?;
    if body.trim() == "null" {
        return Ok(None);
    }
    Service::decode(&body).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_endpoint_works_with_host_prefix_and_full_path() {
        for (base, target) in [
            (
                "https://asr.example",
                "https://asr.example/v1/audio/transcriptions",
            ),
            (
                "http://127.0.0.1:8000/v1/",
                "http://127.0.0.1:8000/v1/audio/transcriptions",
            ),
            (
                "http://localhost:9001/api",
                "http://localhost:9001/api/audio/transcriptions",
            ),
            (
                "http://[::1]/audio/transcriptions",
                "http://[::1]/audio/transcriptions",
            ),
        ] {
            let value = Service::new(base, " asr ", "").unwrap();
            assert_eq!(value.endpoint(), target);
            assert_eq!(value.model, "asr");
            assert!(value.key.is_empty());
        }
    }

    #[test]
    fn rejects_unsafe_endpoints_and_invalid_inputs_before_recording() {
        for base in [
            "",
            "file:///tmp/x",
            "http://localhost.example",
            "http://192.168.0.1",
            "https://user:password@host/v1",
            "https://host?token=abc",
            "https://host/v1#anchor",
            "https://host/\nv1",
            "http://localhost@other.example",
        ] {
            assert_eq!(Service::new(base, "asr", "").err(), Some("invalid_url"));
        }
        let base = "https://example.org/v1";
        assert_eq!(Service::new(base, " ", "").err(), Some("invalid_model"));
        assert_eq!(
            Service::new(base, "asr", "bad\r\nheader").err(),
            Some("invalid_key")
        );
        assert_eq!(Service::decode("{}").err(), Some("settings_unavailable"));
        assert_eq!(
            Service::decode("broken").err(),
            Some("settings_unavailable")
        );
    }

    #[test]
    fn resolved_model_uses_the_provider_credential_only_when_supplied() {
        let service =
            Service::decode(r#"{"base_url":"https://asr.example","model":"a","api_key":"key-a"}"#)
                .unwrap();
        assert_eq!(
            service.endpoint(),
            "https://asr.example/v1/audio/transcriptions"
        );
        assert_eq!(service.model, "a");
        assert_eq!(service.key, "key-a");
        let local = Service::decode(
            r#"{"base_url":"http://localhost:8080/v1","model":"b","api_key":null}"#,
        )
        .unwrap();
        assert!(local.key.is_empty());
    }
}
