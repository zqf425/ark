//! The runtime's provider store is the only writer of providers.json.
//! The host reads the selected model for each capture. Never forward the arkd bearer
//! token, cookies, or provider settings to the transcription client.
use reqwest::header::{HeaderName, HeaderValue};
use reqwest::{Client, RequestBuilder, StatusCode, Url};
use serde_json::Value;
use std::time::Duration;

const UNAVAILABLE: &str = "settings_unavailable";
const PATH: &str = "/v1/runtime/speech-provider";

#[derive(Clone, Copy)]
pub(super) enum Protocol {
    Transcriptions,
    ChatAudioUrl,
    ChatInputAudio,
}

impl Protocol {
    fn from_settings(value: Option<&Value>) -> Result<Self, &'static str> {
        match value {
            None => Ok(Self::Transcriptions),
            Some(Value::String(value)) => match value.as_str() {
                "audio_transcriptions" => Ok(Self::Transcriptions),
                "chat_audio_url" => Ok(Self::ChatAudioUrl),
                "chat_input_audio" => Ok(Self::ChatInputAudio),
                _ => Err(UNAVAILABLE),
            },
            _ => Err(UNAVAILABLE),
        }
    }

    fn endpoint(self, base: &str) -> Result<String, &'static str> {
        let base = normalize_url(base)?;
        let suffix = match self {
            Self::Transcriptions => "/audio/transcriptions",
            Self::ChatAudioUrl | Self::ChatInputAudio => "/chat/completions",
        };
        if base.ends_with(suffix) {
            return Ok(base);
        }
        if [
            "/audio/transcriptions",
            "/chat/completions",
            "/responses",
            "/messages",
            "/models",
        ]
        .iter()
        .any(|path| base.ends_with(path))
        {
            return Err("invalid_url");
        }
        Ok(format!("{base}{suffix}"))
    }
}

pub(super) struct Service {
    endpoint: String,
    pub(super) model: String,
    pub(super) protocol: Protocol,
    auth: Option<(HeaderName, HeaderValue)>,
}

impl Service {
    /// Decode a protected settings document into one validated service before recording.
    pub(super) fn decode(data: &str) -> Result<Self, &'static str> {
        let doc: Value = serde_json::from_str(data).map_err(|_| UNAVAILABLE)?;
        let protocol = Protocol::from_settings(doc.get("protocol"))?;
        let endpoint = protocol
            .endpoint(doc["base_url"].as_str().ok_or(UNAVAILABLE)?)
            .map_err(|_| UNAVAILABLE)?;
        let model = doc["model"].as_str().ok_or(UNAVAILABLE)?.trim();
        if model.is_empty() || model.len() > 512 || model.chars().any(char::is_control) {
            return Err(UNAVAILABLE);
        }
        Ok(Self {
            endpoint,
            model: model.to_owned(),
            protocol,
            auth: authentication(&doc)?,
        })
    }

    /// Build the provider POST from the validated snapshot without inheriting runtime headers.
    pub(super) fn request(&self, client: &Client) -> RequestBuilder {
        let request = client.post(&self.endpoint);
        match &self.auth {
            Some((name, value)) => request.header(name, value),
            None => request,
        }
    }
}

// Only a single credential crosses the boundary. Let reqwest set transport
// headers (including the multipart boundary) instead of forwarding the map.
fn authentication(doc: &Value) -> Result<Option<(HeaderName, HeaderValue)>, &'static str> {
    let header = match &doc["headers"] {
        Value::Null => None,
        Value::Object(map) if map.len() <= 1 => map.iter().next(),
        _ => return Err(UNAVAILABLE),
    };
    let (name, key) = match header {
        Some((name, value))
            if name.eq_ignore_ascii_case("api-key") || name.eq_ignore_ascii_case("x-api-key") =>
        {
            (
                HeaderName::from_bytes(name.as_bytes()).map_err(|_| UNAVAILABLE)?,
                value.as_str().ok_or(UNAVAILABLE)?,
            )
        }
        Some(_) => return Err(UNAVAILABLE),
        None => match &doc["api_key"] {
            Value::Null => return Ok(None),
            Value::String(key) if key.trim().is_empty() => return Ok(None),
            Value::String(key) => (reqwest::header::AUTHORIZATION, key.as_str()),
            _ => return Err(UNAVAILABLE),
        },
    };
    let key = key.trim();
    if key.is_empty() || key.len() > 8192 || !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(UNAVAILABLE);
    }
    let mut value = if name == reqwest::header::AUTHORIZATION {
        HeaderValue::from_str(&format!("Bearer {key}"))
    } else {
        HeaderValue::from_str(key)
    }
    .map_err(|_| UNAVAILABLE)?;
    value.set_sensitive(true);
    Ok(Some((name, value)))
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

    fn fixture(base: &str, model: &str, key: &str) -> Result<Service, &'static str> {
        Service::decode(
            &serde_json::json!({"base_url":base,"model":model,"api_key":key}).to_string(),
        )
    }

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
            let value = fixture(base, " asr ", "").unwrap();
            assert_eq!(value.endpoint, target);
            assert_eq!(value.model, "asr");
            assert!(value.auth.is_none());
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
            assert_eq!(fixture(base, "asr", "").err(), Some(UNAVAILABLE));
        }
        let base = "https://example.org/v1";
        assert_eq!(fixture(base, " ", "").err(), Some(UNAVAILABLE));
        assert_eq!(
            fixture(base, "asr", "bad\r\nheader").err(),
            Some(UNAVAILABLE)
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
            service.endpoint,
            "https://asr.example/v1/audio/transcriptions"
        );
        assert_eq!(service.model, "a");
        assert_eq!(service.auth.unwrap().1, "Bearer key-a");
        let local = Service::decode(
            r#"{"base_url":"http://localhost:8080/v1","model":"b","api_key":null}"#,
        )
        .unwrap();
        assert!(local.auth.is_none());
    }

    #[test]
    fn chat_endpoints_accept_an_origin_an_api_prefix_or_the_matching_path() {
        for protocol in ["chat_audio_url", "chat_input_audio"] {
            for (base, expected) in [
                (
                    "https://model.example",
                    "https://model.example/v1/chat/completions",
                ),
                (
                    "http://localhost:8000/proxy/v1/",
                    "http://localhost:8000/proxy/v1/chat/completions",
                ),
                (
                    "https://model.example/v1/chat/completions/",
                    "https://model.example/v1/chat/completions",
                ),
            ] {
                let doc = serde_json::json!({"base_url":base, "model":"asr", "protocol":protocol});
                let service = Service::decode(&doc.to_string()).unwrap();
                assert_eq!(service.endpoint, expected);
            }
        }
    }

    #[test]
    fn foreign_endpoints_or_unknown_protocols_never_receive_audio() {
        for (endpoint, protocol) in [
            ("audio/transcriptions", "chat_audio_url"),
            ("audio/transcriptions", "chat_input_audio"),
            ("chat/completions", "audio_transcriptions"),
            ("responses", "chat_audio_url"),
            ("messages", "chat_input_audio"),
            ("models", "audio_transcriptions"),
            ("", "unknown"),
            ("", "auto"),
        ] {
            let doc = serde_json::json!({
                "base_url":format!("https://voice.example/v1/{endpoint}"),
                "model":"asr", "protocol":protocol,
            });
            assert_eq!(Service::decode(&doc.to_string()).err(), Some(UNAVAILABLE));
        }
    }

    #[test]
    fn invalid_or_ambiguous_credentials_fail_before_recording() {
        use serde_json::json;
        for headers in [
            json!({"api-key":"one","X-API-Key":"two"}),
            json!({"Api-Key":"one","api-KEY":"two"}),
            json!({"api-key":" "}),
            json!({"x-api-key":"token\r\nBad: injected"}),
            json!({"x-api-key":null}),
            json!({"host":"other.example"}),
            json!({"cookie":"secret"}),
            json!({"Content-Type":"application/json"}),
            json!({"Authorization":"Bearer private"}),
            json!([]),
        ] {
            let doc = json!({
                "base_url":"https://voice.example","model":"asr",
                "protocol":"chat_audio_url","api_key":"unused","headers":headers,
            });
            assert_eq!(Service::decode(&doc.to_string()).err(), Some(UNAVAILABLE));
        }
    }
}
