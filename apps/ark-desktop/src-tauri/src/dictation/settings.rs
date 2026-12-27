//! The runtime's provider store is the only writer of providers.json.
//! The WebView only sees a redacted view. Never forward the arkd bearer
//! token, cookies, or provider settings to the transcription client.
use reqwest::{Client, Method, Response, StatusCode, Url};
use serde_json::{json, Value};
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

    fn updated(&self, base: &str, model: &str, key: Option<&str>) -> Result<Self, &'static str> {
        let next = Self::new(base, model, key.unwrap_or(&self.key))?;
        if key.is_none() && !self.key.is_empty() && self.base != next.base {
            return Err("key_required");
        }
        Ok(next)
    }

    /// Build the transcription endpoint from this validated service. Returns the full URL string.
    pub(super) fn endpoint(&self) -> String {
        if self.base.ends_with("/audio/transcriptions") {
            self.base.clone()
        } else {
            format!("{}/audio/transcriptions", self.base)
        }
    }

    fn view(&self) -> Value {
        json!({"baseUrl": self.base, "model": self.model, "hasApiKey": !self.key.is_empty()})
    }

    fn encoded(&self) -> String {
        json!({
            "base_url": self.base, "model": self.model,
            "api_key": (!self.key.is_empty()).then_some(&self.key)
        })
        .to_string()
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

struct Runtime {
    client: Client,
    url: String,
    token: Option<String>,
}

impl Runtime {
    fn local(token: Option<String>) -> Result<Self, &'static str> {
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|_| UNAVAILABLE)?;
        let url = format!("http://{}{PATH}", crate::runtime::RUNTIME_ADDRESS);
        Ok(Self { client, url, token })
    }

    async fn request(
        &self,
        method: Method,
        data: Option<String>,
    ) -> Result<Response, &'static str> {
        let mut request = self.client.request(method, &self.url);
        if let Some(token) = &self.token {
            request = request.bearer_auth(token);
        }
        if let Some(body) = data {
            request = request
                .header("content-type", "application/json")
                .body(body);
        }
        request.send().await.map_err(|_| UNAVAILABLE)
    }

    async fn read(&self, allow_old: bool) -> Result<Option<Service>, &'static str> {
        let response = self.request(Method::GET, None).await?;
        // A previously running arkd of the same application version can predate this route.
        if allow_old && response.status() == StatusCode::NOT_FOUND {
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

    async fn save(
        &self,
        base: &str,
        model: &str,
        key: Option<&str>,
    ) -> Result<Value, &'static str> {
        let next = match key {
            Some(key) => Service::new(base, model, key)?,
            None => match self.read(false).await? {
                Some(old) => old.updated(base, model, None)?,
                None => Service::new(base, model, "")?,
            },
        };
        let response = self.request(Method::POST, Some(next.encoded())).await?;
        if !response.status().is_success() {
            return Err(UNAVAILABLE);
        }
        Ok(next.view())
    }
}

/// Resolve one capture using the current runtime token. Returns the service or the system default.
pub(super) async fn resolve(token: Option<String>) -> Result<Option<Service>, &'static str> {
    Runtime::local(token)?.read(true).await
}

/// Read the voice setting with an optional runtime token. Returns a masked object or null.
#[tauri::command]
pub(crate) async fn dictation_settings(
    runtime_token: Option<String>,
) -> Result<Option<Value>, &'static str> {
    Ok(Runtime::local(runtime_token)?
        .read(false)
        .await?
        .map(|service| service.view()))
}

/// Save the URL, model, optional key and access the runtime with its optional token (strings).
/// Returns the redacted voice setting. Null retains the current key, an empty string removes it.
#[tauri::command]
pub(crate) async fn dictation_save_settings(
    runtime_token: Option<String>,
    base_url: String,
    model: String,
    api_key: Option<String>,
) -> Result<Value, &'static str> {
    Runtime::local(runtime_token)?
        .save(&base_url, &model, api_key.as_deref())
        .await
}

/// Remove the voice setting with the optional runtime token. Returns unit or an error key.
#[tauri::command]
pub(crate) async fn dictation_clear_settings(
    runtime_token: Option<String>,
) -> Result<(), &'static str> {
    let response = Runtime::local(runtime_token)?
        .request(Method::DELETE, None)
        .await?;
    response
        .status()
        .is_success()
        .then_some(())
        .ok_or(UNAVAILABLE)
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
            assert_eq!(value.view()["hasApiKey"], false);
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
    fn roundtrip_masks_keys_and_never_reuses_them_on_another_target() {
        let base = "https://example.org/v1";
        let saved = Service::new(base, "a", "fixture-secret").unwrap();
        let previous = Service::decode(&saved.encoded()).unwrap();
        let again = previous
            .updated("https://example.org/v1/", "b", None)
            .unwrap();
        assert_eq!(again.key, "fixture-secret");
        assert_eq!(
            again.view(),
            serde_json::json!({"model":"b","baseUrl":base,"hasApiKey":true})
        );
        assert_eq!(
            again.updated("https://other.example", "a", None).err(),
            Some("key_required")
        );
        assert_eq!(
            again.updated("https://example.org/other", "a", None).err(),
            Some("key_required")
        );
        assert!(again
            .updated("https://other.example", "a", Some(""))
            .unwrap()
            .key
            .is_empty());
        assert_eq!(again.updated(base, "b", Some("new")).unwrap().key, "new");
    }
}
