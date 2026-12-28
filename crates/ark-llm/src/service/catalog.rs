//! Provider model-catalog protocol parsing.

use ark_common::{ArkError, Result};
use ark_contract::{ProviderModelCatalogResponse, ProviderModelSummary};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use crate::provider::route::Family;
use crate::ProviderConfig;

/// Maximum models returned to the settings UI from one remote response.
///
/// Large aggregators can expose thousands of entries. A settings picker needs a
/// bounded, deterministic subset instead of retaining an unbounded response in
/// both the server and browser.
pub const MAX_CATALOG_MODELS: usize = 500;

/// Maximum response bytes accepted from a remote model catalog.
pub const MAX_CATALOG_BODY_BYTES: usize = 1024 * 1024;

/// Wall-clock budget for an operator-triggered model discovery request.
pub const CATALOG_TIMEOUT: Duration = Duration::from_secs(10);

/// Hard cap on requests spent on one discovery action.
///
/// Paging is only entered when the upstream itself declares `has_more`, so a
/// misbehaving gateway cannot turn one settings-page click into an unbounded
/// crawl.
const MAX_CATALOG_PAGES: usize = 5;

/// Page size sent with cursor continuations; providers that paginate cap it at
/// 100, and asking for the cap minimizes the number of round trips.
const CATALOG_PAGE_LIMIT: usize = 100;

/// Reusable, bounded HTTP client for provider model discovery.
/// Default is offline. Network access requires a host-injected transport.
///
/// It only runs on an explicit settings-page action; it neither polls providers
/// nor caches secrets. `reqwest::Client` owns its connection pool, so repeated
/// discovery calls reuse connections instead of allocating a new pool.
#[derive(Clone)]
pub struct ModelCatalogClient {
    client: Option<reqwest::Client>,
    timeout: Duration,
}

impl Default for ModelCatalogClient {
    fn default() -> Self {
        Self::with_transport(None)
    }
}

impl ModelCatalogClient {
    /// Create a client around the process-level HTTP client.
    ///
    /// Parameter: `client` carries the caller's proxy, TLS and pool policy.
    /// Returns: a catalog client with the standard discovery timeout.
    pub fn new(client: reqwest::Client) -> Self {
        Self::with_transport(Some(client))
    }

    /// Create a ModelCatalogClient from the host's Option<reqwest::Client>.
    /// An absent transport keeps local settings usable without sending traffic.
    pub fn with_transport(client: Option<reqwest::Client>) -> Self {
        Self {
            client,
            timeout: CATALOG_TIMEOUT,
        }
    }

    fn transport(&self) -> Result<&reqwest::Client> {
        self.client.as_ref().ok_or_else(|| {
            ArkError::new(
                ark_common::ArkErrorCode::RuntimeUnavailable,
                "provider catalog transport is unavailable",
            )
        })
    }

    /// Build a probe HttpModelClient for a ProviderConfig with the catalog's
    /// injected transport. Returns an error if the host could not provide it.
    pub fn probe_client(&self, config: ProviderConfig) -> Result<crate::HttpModelClient> {
        Ok(crate::HttpModelClient::new(
            config,
            self.transport()?.clone(),
        ))
    }

    /// Override the bounded discovery timeout, primarily for deterministic tests.
    ///
    /// Parameter: `timeout` is the total request budget.
    /// Returns: the updated catalog client.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Query and normalize a provider model catalog.
    ///
    /// Parameter: `config` supplies the selected API family, credential and
    /// custom headers. Returns a bounded, sorted catalog or a scrubbed error.
    pub async fn list(&self, config: &ProviderConfig) -> Result<ProviderModelCatalogResponse> {
        let mut collected: BTreeMap<String, ProviderModelSummary> = BTreeMap::new();
        let mut spent_bytes = 0_usize;
        let mut cursor: Option<String> = None;
        let mut used_cursors: BTreeSet<String> = BTreeSet::new();
        for page_index in 0..MAX_CATALOG_PAGES {
            let budget = MAX_CATALOG_BODY_BYTES.saturating_sub(spent_bytes);
            if budget == 0 {
                break;
            }
            let fetched = self
                .fetch_catalog_body(config, cursor.as_deref(), budget)
                .await;
            // The initial request owns the error contract: a failed first page
            // must keep surfacing the upstream status. Continuations are best
            // effort, so a broken follow-up page yields the models already
            // collected instead of failing the whole settings-page action.
            let body = match fetched {
                Ok(body) => body,
                Err(error) if page_index == 0 => return Err(error),
                Err(_) => break,
            };
            spent_bytes += body.len();
            let page = match parse_model_catalog_page(&body) {
                Ok(page) => page,
                Err(error) if page_index == 0 => return Err(error),
                Err(_) => break,
            };
            let entries = page.by_id.len();
            for (id, summary) in page.by_id {
                collected.entry(id).or_insert(summary);
            }
            // `has_more: true` is the only licence to continue: providers that
            // answer a single page must never see a second request.
            let Some(next) = page.next_cursor else {
                break;
            };
            if entries == 0 || collected.len() >= MAX_CATALOG_MODELS {
                break;
            }
            // A cursor that repeats would re-fetch a page forever.
            if !used_cursors.insert(next.clone()) {
                break;
            }
            cursor = Some(next);
        }

        Ok(ProviderModelCatalogResponse {
            models: collected.into_values().take(MAX_CATALOG_MODELS).collect(),
        })
    }

    /// Fetch one catalog page body under the remaining byte budget.
    ///
    /// Parameter: `cursor` is `None` for the first request, which carries no
    /// query parameter at all — strict gateways reject unknown parameters, and
    /// single-page providers must see a byte-identical request. Continuations
    /// send the provider's `after_id` cursor plus its maximum page size.
    /// `budget` is how many body bytes the whole catalog walk still has left.
    async fn fetch_catalog_body(
        &self,
        config: &ProviderConfig,
        cursor: Option<&str>,
        budget: usize,
    ) -> Result<String> {
        let mut request = self
            .transport()?
            .get(model_catalog_url(config))
            .timeout(self.timeout);
        if let Some(cursor) = cursor {
            // `query` appends inside the existing query segment, so a base URL
            // that already carries `?tenant=...` keeps its parameters first
            // instead of getting a second `?` or a suffix after a fragment.
            let limit = CATALOG_PAGE_LIMIT.to_string();
            request = request.query(&[("after_id", cursor), ("limit", limit.as_str())]);
        }
        for (name, value) in Family::of(config).headers(config) {
            request = request.header(name, value);
        }
        let response = request
            .send()
            .await
            .map_err(|_| catalog_transport_failure(&config.provider_id))?;
        let status = response.status();
        if !status.is_success() {
            // Carry the upstream status so the settings UI can tell an auth
            // failure (401/403) from a wrong endpoint (404) instead of showing
            // one generic "model request failed" for every case.
            return Err(ArkError::model(format!(
                "model catalog request for provider `{}` returned HTTP {}",
                config.provider_id,
                status.as_u16()
            ))
            .with_upstream_status(status.as_u16()));
        }
        if response
            .content_length()
            .is_some_and(|size| usize::try_from(size).map_or(true, |size| size > budget))
        {
            return Err(catalog_body_too_large(&config.provider_id));
        }
        let mut bytes = Vec::new();
        let mut response = response;
        while let Some(chunk) = response.chunk().await.map_err(|error| {
            ArkError::model(format!(
                "model catalog response for provider `{}` could not be read: {error}",
                config.provider_id
            ))
        })? {
            let remaining = budget.saturating_sub(bytes.len());
            if chunk.len() > remaining {
                return Err(catalog_body_too_large(&config.provider_id));
            }
            bytes.extend_from_slice(&chunk);
        }
        std::str::from_utf8(&bytes)
            .map(str::to_string)
            .map_err(|_| ArkError::model("model catalog response is not UTF-8 JSON"))
    }
}

fn catalog_body_too_large(provider_id: &str) -> ArkError {
    ArkError::model(format!(
        "model catalog response for provider `{provider_id}` exceeds the {MAX_CATALOG_BODY_BYTES} byte limit"
    ))
}

/// Keep transport errors free of `reqwest`'s URL text, because a custom base
/// URL can contain credential query parameters.
fn catalog_transport_failure(provider_id: &str) -> ArkError {
    ArkError::model(format!(
        "model catalog request failed for provider `{provider_id}`; check the base URL and network"
    ))
}

/// Resolve the standard `{base}/models` endpoint from a provider base URL.
///
/// The version-segment rule lives in [`crate::config::url::model_catalog_url`],
/// shared with the chat families: discovery must hit the same version prefix a
/// turn would, otherwise a provider that answers `/v4/chat/completions` also
/// answers 404 for `/v4/v1/models`. This wrapper only supplies the resolved base
/// URL and never exposes the URL in an error message.
fn model_catalog_url(config: &ProviderConfig) -> String {
    crate::config::url::model_catalog_url(&config.resolved_base_url())
}

/// Parse common provider catalog shapes into the stable wire response.
///
/// The parser deliberately records only explicit metadata. A model identifier
/// does not imply a context length or multimodal support, so missing fields stay
/// `None` rather than being guessed from a name prefix.
///
/// Production discovery always walks pages through [`parse_model_catalog_page`];
/// this single-page entry point exists so parser tests can assert the wire
/// response shape without modelling pagination.
#[cfg(test)]
pub(crate) fn parse_model_catalog_response(body: &str) -> Result<ProviderModelCatalogResponse> {
    let page = parse_model_catalog_page(body)?;
    Ok(ProviderModelCatalogResponse {
        models: page.by_id.into_values().take(MAX_CATALOG_MODELS).collect(),
    })
}

/// One catalog page: parsed models plus the cursor for its successor.
struct CatalogPage {
    by_id: BTreeMap<String, ProviderModelSummary>,
    /// Cursor to send as `after_id`, present only when the upstream both
    /// declares `has_more: true` and names a cursor.
    next_cursor: Option<String>,
}

/// Parse one page of a provider catalog response.
///
/// The parser deliberately records only explicit metadata. A model identifier
/// does not imply a context length or multimodal support, so missing fields stay
/// `None` rather than being guessed from a name prefix.
fn parse_model_catalog_page(body: &str) -> Result<CatalogPage> {
    let root: Value = serde_json::from_str(body).map_err(|error| {
        ArkError::model(format!("model catalog returned invalid JSON: {error}"))
    })?;
    let values = root
        .get("data")
        .or_else(|| root.get("models"))
        .and_then(Value::as_array)
        .ok_or_else(|| ArkError::model("model catalog response has no `data` or `models` array"))?;

    let mut by_id = BTreeMap::new();
    for value in values {
        let Some(id) = string_at(value, &["id"]).or_else(|| string_at(value, &["slug"])) else {
            continue;
        };
        let id = id.trim();
        if id.is_empty() {
            continue;
        }
        by_id
            .entry(id.to_string())
            .or_insert_with(|| ProviderModelSummary {
                id: id.to_string(),
                label: label_at(value),
                context_window_tokens: number_at(
                    value,
                    &[
                        &["context_length"],
                        &["context_window"],
                        &["context_window_tokens"],
                        &["max_context_length"],
                        &["max_model_len"],
                        &["max_input_tokens"],
                        &["max_input_length"],
                        &["limits", "context_length"],
                        &["top_provider", "context_length"],
                        &["metadata", "context_length"],
                    ],
                )
                .or_else(|| provider_array_context_length(value)),
                supports_vision: vision_at(value),
                max_output_tokens: number_at(
                    value,
                    &[
                        &["max_completion_tokens"],
                        &["max_output_tokens"],
                        // Carried as the output cap, never as a context window:
                        // several gateways publish both and `max_tokens` is the
                        // smaller one.
                        &["max_tokens"],
                        &["top_provider", "max_completion_tokens"],
                    ],
                )
                .and_then(|value| u32::try_from(value).ok()),
            });
    }

    let next_cursor = if root.get("has_more").and_then(Value::as_bool) == Some(true) {
        string_at(&root, &["last_id"])
            .map(str::trim)
            .filter(|cursor| !cursor.is_empty())
            .map(str::to_string)
            // A provider that omits `last_id` still tells us where the page
            // ended: the last id it listed.
            .or_else(|| by_id.keys().next_back().cloned())
    } else {
        None
    };

    Ok(CatalogPage { by_id, next_cursor })
}

/// Read a display label, preferring `name` and falling back to `display_name`.
///
/// A blank value counts as absent, otherwise a provider that sends `name: ""`
/// would hide the usable label sitting next to it. The returned text is kept
/// verbatim; only the emptiness test trims.
fn label_at(value: &Value) -> Option<String> {
    [&["name"][..], &["display_name"][..]]
        .into_iter()
        .find_map(|path| {
            string_at(value, path)
                .filter(|text| !text.trim().is_empty())
                .map(str::to_string)
        })
}

fn string_at<'a>(value: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut current = value;
    for key in path {
        current = current.get(*key)?;
    }
    current.as_str()
}

fn number_at(value: &Value, paths: &[&[&str]]) -> Option<u64> {
    paths.iter().find_map(|path| {
        let mut current = value;
        for key in *path {
            current = current.get(*key)?;
        }
        current
            .as_u64()
            .or_else(|| current.as_str()?.trim().parse::<u64>().ok())
            .filter(|value| *value > 0)
    })
}

fn vision_at(value: &Value) -> Option<bool> {
    bool_at(
        value,
        &[
            &["supports_vision"],
            // workbuddy-style gateway (measured 2026-11-18): per-model
            // `supports_images`, no modalities array anywhere in the row.
            &["supports_images"],
            &["capabilities", "vision"],
            &["supports_image_in"],
        ],
    )
    .or_else(|| {
        modalities_at(value, &["architecture", "input_modalities"])
            .or_else(|| modalities_at(value, &["input_modalities"]))
            .or_else(|| modalities_at(value, &["modalities", "input"]))
            .map(|modalities| {
                modalities
                    .iter()
                    .any(|modality| modality.eq_ignore_ascii_case("image"))
            })
    })
}

fn bool_at(value: &Value, paths: &[&[&str]]) -> Option<bool> {
    paths.iter().find_map(|path| {
        let mut current = value;
        for key in *path {
            current = current.get(*key)?;
        }
        current.as_bool()
    })
}

/// HuggingFace Router style: each upstream entry in `providers[]` carries its
/// own `context_length`; take the first positive one. Aggregators otherwise
/// publish no top-level window, so without this the model would read as unknown.
fn provider_array_context_length(value: &Value) -> Option<u64> {
    let providers = value.get("providers")?.as_array()?;
    providers
        .iter()
        .find_map(|provider| number_at(provider, &[&["context_length"], &["max_model_len"]]))
}

fn modalities_at<'a>(value: &'a Value, path: &[&str]) -> Option<Vec<&'a str>> {
    let mut current = value;
    for key in path {
        current = current.get(*key)?;
    }
    let array = current.as_array()?;
    Some(array.iter().filter_map(Value::as_str).collect())
}

#[cfg(test)]
mod tests {
    use super::{catalog_transport_failure, model_catalog_url, parse_model_catalog_response};
    use crate::{EndpointFormat, ProviderConfig};

    #[test]
    fn rich_catalog_metadata_is_preserved_without_guessing() {
        let catalog = parse_model_catalog_response(
            r#"{
                "data": [{
                    "id": "openai/gpt-4o",
                    "name": "GPT-4o",
                    "context_length": 128000,
                    "architecture": {"input_modalities": ["text", "image"]},
                    "top_provider": {"max_completion_tokens": 16384}
                }, {
                    "id": "text-only",
                    "architecture": {"input_modalities": ["text"]}
                }, {
                    "id": "unknown-shape"
                }]
            }"#,
        )
        .unwrap();

        assert_eq!(catalog.models.len(), 3);
        assert_eq!(catalog.models[0].id, "openai/gpt-4o");
        assert_eq!(catalog.models[0].label.as_deref(), Some("GPT-4o"));
        assert_eq!(catalog.models[0].context_window_tokens, Some(128_000));
        assert_eq!(catalog.models[0].supports_vision, Some(true));
        assert_eq!(catalog.models[0].max_output_tokens, Some(16_384));
        assert_eq!(catalog.models[1].supports_vision, Some(false));
        assert_eq!(catalog.models[2].context_window_tokens, None);
        assert_eq!(catalog.models[2].supports_vision, None);
    }

    #[test]
    fn aggregator_context_and_vision_aliases_are_probed() {
        let catalog = parse_model_catalog_response(
            r#"{
                "data": [
                    {"id": "hf", "providers": [{"context_length": 32768}]},
                    {"id": "vllm", "max_model_len": 65536, "modalities": {"input": ["text", "image"]}},
                    {"id": "alias", "top_provider": {"context_length": 8192}, "supports_image_in": true},
                    {"id": "metadata", "metadata": {"context_length": "4096"}}
                ]
            }"#,
        )
        .unwrap();

        let by_id = |id: &str| catalog.models.iter().find(|m| m.id == id).unwrap();
        assert_eq!(by_id("hf").context_window_tokens, Some(32_768));
        assert_eq!(by_id("vllm").context_window_tokens, Some(65_536));
        assert_eq!(by_id("vllm").supports_vision, Some(true));
        assert_eq!(by_id("alias").context_window_tokens, Some(8_192));
        assert_eq!(by_id("alias").supports_vision, Some(true));
        assert_eq!(by_id("metadata").context_window_tokens, Some(4_096));
        // A bare /models row still reports unknown, not a guessed window.
        let bare = parse_model_catalog_response(r#"{"data": [{"id": "bare"}]}"#).unwrap();
        assert_eq!(bare.models[0].context_window_tokens, None);
    }

    #[test]
    fn workbuddy_supports_images_alias_is_recognized() {
        // workbuddy's gateway publishes per-model vision as `supports_images`
        // (measured 2026-11-18: 68 of 75 models carry the flag, no modalities
        // array), so without this alias every model imports as vision-unknown
        // and the operator must hand-set it.
        let catalog = parse_model_catalog_response(
            r#"{
                "data": [{
                    "id": "cn:flash",
                    "context_length": 1000000,
                    "supports_images": true
                }, {
                    "id": "cn:text-only",
                    "context_length": 96000,
                    "supports_images": false
                }]
            }"#,
        )
        .unwrap();
        let by_id = |id: &str| catalog.models.iter().find(|m| m.id == id).unwrap();
        assert_eq!(by_id("cn:flash").supports_vision, Some(true));
        assert_eq!(by_id("cn:text-only").supports_vision, Some(false));
    }

    /// antdigital publishes the window as `max_input_tokens` and the reply cap
    /// as `max_tokens` on the same row (measured 2026-12-15: 46 of 81 rows carry
    /// a window, 40 carry an output cap, `capabilities` is null on every row).
    /// Reading `max_tokens` as a window would truncate every model's window to
    /// its output cap, so the two must stay separate.
    #[test]
    fn max_input_tokens_is_the_window_and_max_tokens_stays_the_output_cap() {
        let catalog = parse_model_catalog_response(
            r#"{
                "data": [{
                    "type": "model",
                    "id": "deepseek-v4.1-flash-1214",
                    "capabilities": null,
                    "display_name": "DeepSeek-V4.1-Flash-1214",
                    "created_at": "2026-12-15T03:47:13Z",
                    "max_input_tokens": 1000000,
                    "max_tokens": 384000
                }, {
                    "id": "output-cap-only",
                    "max_tokens": 8192
                }]
            }"#,
        )
        .unwrap();

        let by_id = |id: &str| catalog.models.iter().find(|m| m.id == id).unwrap();
        assert_eq!(
            by_id("deepseek-v4.1-flash-1214").context_window_tokens,
            Some(1_000_000)
        );
        assert_eq!(
            by_id("deepseek-v4.1-flash-1214").max_output_tokens,
            Some(384_000)
        );
        // No window field on the row: the output cap must not stand in for one.
        assert_eq!(by_id("output-cap-only").context_window_tokens, None);
        assert_eq!(by_id("output-cap-only").max_output_tokens, Some(8_192));
        // `capabilities: null` carries no modality, so vision stays unknown.
        assert_eq!(by_id("deepseek-v4.1-flash-1214").supports_vision, None);
    }

    #[test]
    fn max_input_length_is_also_probed_as_the_window() {
        let catalog = parse_model_catalog_response(
            r#"{"data": [{"id": "window", "max_input_length": 131072}]}"#,
        )
        .unwrap();
        assert_eq!(catalog.models[0].context_window_tokens, Some(131_072));
    }

    #[test]
    fn display_name_backfills_the_label_but_name_wins() {
        let catalog = parse_model_catalog_response(
            r#"{
                "data": [
                    {"id": "display-only", "display_name": "DeepSeek-V4.1-Flash-1214"},
                    {"id": "both", "name": "Short Name", "display_name": "Long Display Name"},
                    {"id": "blank-name", "name": "   ", "display_name": "Recovered"},
                    {"id": "neither"}
                ]
            }"#,
        )
        .unwrap();

        let by_id = |id: &str| catalog.models.iter().find(|m| m.id == id).unwrap();
        assert_eq!(
            by_id("display-only").label.as_deref(),
            Some("DeepSeek-V4.1-Flash-1214")
        );
        assert_eq!(by_id("both").label.as_deref(), Some("Short Name"));
        // A blank `name` counts as absent instead of hiding the usable label.
        assert_eq!(by_id("blank-name").label.as_deref(), Some("Recovered"));
        assert_eq!(by_id("neither").label, None);
    }

    #[test]
    fn catalog_url_reuses_an_existing_version_prefix() {
        let v1 = ProviderConfig::new("catalog", "unused")
            .with_base_url("https://gateway.example/api/v1/");
        assert_eq!(
            model_catalog_url(&v1),
            "https://gateway.example/api/v1/models"
        );

        let root = ProviderConfig::new("catalog", "unused")
            .with_base_url("https://gateway.example")
            .with_format(EndpointFormat::OpenAiResponses);
        assert_eq!(
            model_catalog_url(&root),
            "https://gateway.example/v1/models"
        );
    }

    #[test]
    fn transport_failures_do_not_echo_a_base_url_or_secret() {
        let error = catalog_transport_failure("catalog");
        assert!(error.message.contains("catalog"));
        assert!(!error.message.contains("api_key"));
        assert!(!error.message.contains("secret"));
    }

    /// A non-2xx catalog answer must carry the upstream status, so the settings
    /// UI can tell a bad key (401) from a wrong base URL (404) instead of
    /// showing the same generic message for both.
    #[tokio::test]
    async fn a_failed_catalog_keeps_the_upstream_status() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = [0_u8; 4_096];
            let _ = socket.read(&mut request).unwrap();
            socket
                .write_all(
                    b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
        });

        let config = ProviderConfig::new("catalog", "unused")
            .with_base_url(format!("http://{address}/v1"))
            .with_api_key("secret");
        let error = super::ModelCatalogClient::new(reqwest::Client::new())
            .list(&config)
            .await
            .unwrap_err();

        assert_eq!(error.upstream_status, Some(401));
        assert!(error.message.contains("401"), "{}", error.message);
        // The transport layer's own status stays the documented 502 for a
        // proxied model failure; only `upstream_status` names the provider.
        assert_eq!(
            error.code,
            ark_common::ArkErrorCode::ModelRequestFailed,
            "{}",
            error.message
        );
        server.join().unwrap();
    }

    /// Serve `responses` in order, one connection per request, and return the
    /// request heads the client actually sent. `Connection: close` keeps every
    /// request on its own connection so the accept count matches the request
    /// count; the accept loop is deadline-bounded so a client that sends fewer
    /// requests makes the assertion fail instead of hanging the suite.
    fn serve_http_sequence(
        responses: Vec<(u16, &'static str)>,
    ) -> (std::net::SocketAddr, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{ErrorKind, Read, Write};
        use std::net::TcpListener;
        use std::time::{Duration, Instant};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut heads = Vec::new();
            for (status, body) in responses {
                let socket = loop {
                    match listener.accept() {
                        Ok((socket, _)) => break Some(socket),
                        Err(error) if error.kind() == ErrorKind::WouldBlock => {
                            if Instant::now() >= deadline {
                                break None;
                            }
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break None,
                    }
                };
                let Some(mut socket) = socket else { break };
                socket.set_nonblocking(false).ok();
                let mut buffer = [0_u8; 8_192];
                let read = socket.read(&mut buffer).unwrap_or(0);
                heads.push(String::from_utf8_lossy(&buffer[..read]).into_owned());
                let response = format!(
                    "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).unwrap();
            }
            heads
        });
        (address, server)
    }

    /// antdigital caps `limit` at 100 and answers 20 rows by default with
    /// `has_more: true` (measured 2026-12-15: 81 models over 5 default pages).
    /// Discovery must follow the `after_id` cursor, keep the union sorted by id,
    /// and leave the first request untouched so single-page gateways see the
    /// same bytes as before.
    #[tokio::test]
    async fn a_paginated_catalog_is_walked_by_cursor() {
        let first_page = r#"{"data":[{"id":"m-b","display_name":"B"},{"id":"m-d","display_name":"D"}],"first_id":"m-b","last_id":"m-d","has_more":true}"#;
        let second_page = r#"{"data":[{"id":"m-a"},{"id":"m-c"},{"id":"m-b"}],"first_id":"m-a","last_id":"m-c","has_more":false}"#;
        let (address, server) = serve_http_sequence(vec![(200, first_page), (200, second_page)]);

        let config = ProviderConfig::new("catalog", "unused")
            .with_base_url(format!("http://{address}/v1"))
            .with_api_key("secret");
        let catalog = super::ModelCatalogClient::new(reqwest::Client::new())
            .list(&config)
            .await
            .unwrap();

        let ids: Vec<&str> = catalog.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["m-a", "m-b", "m-c", "m-d"]);
        // The first row wins a duplicate id, so the page-1 label survives.
        assert_eq!(catalog.models[1].label.as_deref(), Some("B"));

        let heads = server.join().unwrap();
        assert_eq!(heads.len(), 2, "{heads:?}");
        assert!(
            heads[0].starts_with("GET /v1/models HTTP/1.1"),
            "{}",
            heads[0]
        );
        assert!(heads[1].contains("after_id=m-d"), "{}", heads[1]);
        assert!(heads[1].contains("limit=100"), "{}", heads[1]);
    }

    /// A cursor appended to a base URL that already carries a query string must
    /// land inside that query segment, not after it.
    #[tokio::test]
    async fn a_cursor_extends_an_existing_query_string() {
        let first_page = r#"{"data":[{"id":"m-a"}],"last_id":"m-a","has_more":true}"#;
        let second_page = r#"{"data":[{"id":"m-b"}],"has_more":false}"#;
        let (address, server) = serve_http_sequence(vec![(200, first_page), (200, second_page)]);

        let config = ProviderConfig::new("catalog", "unused")
            .with_base_url(format!("http://{address}/v1?tenant=ark"))
            .with_api_key("secret");
        let catalog = super::ModelCatalogClient::new(reqwest::Client::new())
            .list(&config)
            .await
            .unwrap();

        assert_eq!(catalog.models.len(), 2);
        let heads = server.join().unwrap();
        assert!(
            heads[0].starts_with("GET /v1/models?tenant=ark HTTP/1.1"),
            "{}",
            heads[0]
        );
        assert!(
            heads[1].starts_with("GET /v1/models?tenant=ark&after_id=m-a"),
            "{}",
            heads[1]
        );
    }

    /// A continuation that fails must not discard the page already collected:
    /// a broken second page still leaves the operator with usable models.
    #[tokio::test]
    async fn a_failed_continuation_keeps_the_first_page() {
        let first_page = r#"{"data":[{"id":"m-a"},{"id":"m-b"}],"last_id":"m-b","has_more":true}"#;
        let (address, server) = serve_http_sequence(vec![(200, first_page), (500, "")]);

        let config = ProviderConfig::new("catalog", "unused")
            .with_base_url(format!("http://{address}/v1"))
            .with_api_key("secret");
        let catalog = super::ModelCatalogClient::new(reqwest::Client::new())
            .list(&config)
            .await
            .unwrap();

        let ids: Vec<&str> = catalog.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["m-a", "m-b"]);
        server.join().unwrap();
    }

    /// A cursor that does not advance would re-fetch the same page forever, so
    /// discovery stops as soon as it sees a repeated cursor.
    #[tokio::test]
    async fn a_repeating_cursor_stops_paging() {
        let page = r#"{"data":[{"id":"m-a"}],"last_id":"m-a","has_more":true}"#;
        let (address, server) = serve_http_sequence(vec![(200, page), (200, page)]);

        let config = ProviderConfig::new("catalog", "unused")
            .with_base_url(format!("http://{address}/v1"))
            .with_api_key("secret");
        let catalog = super::ModelCatalogClient::new(reqwest::Client::new())
            .list(&config)
            .await
            .unwrap();

        let ids: Vec<&str> = catalog.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["m-a"]);
        // Exactly two requests: the repeat is detected before a third is sent.
        assert_eq!(server.join().unwrap().len(), 2);
    }

    /// Without `has_more: true` there is no second request at all, which is what
    /// keeps strict gateways on their existing single-request behaviour.
    #[tokio::test]
    async fn a_single_page_catalog_never_asks_for_more() {
        let page = r#"{"data":[{"id":"m-a"}],"last_id":"m-a"}"#;
        let (address, server) = serve_http_sequence(vec![(200, page)]);

        let config = ProviderConfig::new("catalog", "unused")
            .with_base_url(format!("http://{address}/v1"))
            .with_api_key("secret");
        let catalog = super::ModelCatalogClient::new(reqwest::Client::new())
            .list(&config)
            .await
            .unwrap();

        assert_eq!(catalog.models.len(), 1);
        let heads = server.join().unwrap();
        assert_eq!(heads.len(), 1);
        assert!(
            heads[0].starts_with("GET /v1/models HTTP/1.1"),
            "{}",
            heads[0]
        );
    }
}
