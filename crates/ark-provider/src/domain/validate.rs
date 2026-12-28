//! Validation rules for one provider entry.
//!
//! Every failure is an `ArkErrorCode::ValidationError` whose message is written
//! for the settings dialog: it names the offending field and the accepted
//! values, so the GUI can show it verbatim.

use ark_common::{ArkError, Result};
use ark_contract::{ProviderEntry, ProviderModelInventoryItem};
use ark_llm::EndpointFormat;

use crate::config::ID_MAX_LEN;
use crate::domain::speech::{has_chat_model, in_chat_inventory, normalize_inventory};
use crate::domain::ProvidersDocument;

/// Select one entry and its effective default-model pin from one document.
///
/// The caller assembles the config while still holding the document lock, so a
/// concurrent swap cannot mix credentials and model metadata from two revisions.
pub(crate) fn resolve_from_document<'a>(
    document: &'a ProvidersDocument,
    id: Option<&str>,
) -> Option<(&'a ProviderEntry, Option<String>)> {
    let explicit = id.map(str::trim).filter(|value| !value.is_empty());
    let entry = match explicit {
        Some(id) => document.get(id)?,
        None => document.get(document.effective_default()?)?,
    };
    if !has_chat_model(entry) {
        return None;
    }
    let pinned = explicit
        .is_none()
        .then(|| document.effective_default_model())
        .flatten();
    Some((entry, pinned))
}

/// Metadata belongs to the effective model id, never to the previous request.
pub(crate) fn context_window_for_model(entry: &ProviderEntry, model: &str) -> Option<u64> {
    if model == entry.model.trim() {
        return entry.context_window_tokens;
    }
    entry
        .models
        .iter()
        .flatten()
        .find(|item| item.id == model)
        .and_then(|item| item.context_window_tokens)
}

/// Validate and normalize the id: non-empty and `^[A-Za-z0-9._-]{1,64}$`.
pub fn validate_id(raw: &str) -> Result<String> {
    let id = raw.trim();
    if id.is_empty() {
        return Err(ArkError::validation(
            "provider id is required; use letters, digits, dot, dash or underscore",
        ));
    }
    if id.chars().count() > ID_MAX_LEN {
        return Err(ArkError::validation(format!(
            "provider id is too long: at most {ID_MAX_LEN} characters"
        )));
    }
    let valid = id
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'));
    if !valid {
        return Err(ArkError::validation(format!(
            "provider id `{id}` contains unsupported characters; \
             use letters, digits, dot, dash or underscore"
        )));
    }
    Ok(id.to_string())
}

/// Validate the model name. A provider without a model cannot serve a request.
pub fn validate_model(raw: &str) -> Result<String> {
    let model = raw.trim();
    if model.is_empty() {
        return Err(ArkError::validation(
            "model is required; set the model name this provider should call",
        ));
    }
    Ok(model.to_string())
}

/// Parse `endpoint_format` through the shared adapter so a typo cannot silently
/// pick a wire family. A blank value means the default family.
pub fn validate_endpoint_format(raw: &str) -> Result<EndpointFormat> {
    EndpointFormat::parse(raw).map_err(|_| {
        ArkError::validation(format!(
            "unsupported endpoint format `{}`; expected openai_chat, openai_responses \
             or anthropic_messages",
            raw.trim()
        ))
    })
}

/// `base_url` is optional. When present it must be an absolute http(s) URL; the
/// path/version appending is left to `ark-llm`, which owns the wire family.
pub fn validate_base_url(raw: &str) -> Result<String> {
    let value = raw.trim();
    if value.is_empty() {
        return Ok(String::new());
    }
    let parsed = url::Url::parse(value).map_err(|err| {
        ArkError::validation(format!(
            "base URL `{}` is not a valid URL: {err}",
            crate::domain::redact_url(value)
        ))
    })?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(ArkError::validation(format!(
                "base URL must start with http:// or https://, but its scheme is `{other}`"
            )))
        }
    }
    if parsed.host_str().map(str::is_empty).unwrap_or(true) {
        return Err(ArkError::validation("base URL must include a host name"));
    }
    Ok(value.trim_end_matches('/').to_string())
}

/// `temperature` is optional; when present it must stay in `0..=2`. A NaN value
/// is rejected as well, because it compares false against every bound.
pub fn validate_temperature(value: Option<f32>) -> Result<Option<f32>> {
    let Some(temp) = value else {
        return Ok(None);
    };
    if !temp.is_finite() || !(0.0..=2.0).contains(&temp) {
        return Err(ArkError::validation(format!(
            "temperature must be between 0 and 2, got {temp}"
        )));
    }
    Ok(Some(temp))
}

/// `max_tokens` is optional; zero is meaningless on the wire.
pub fn validate_max_tokens(value: Option<u32>) -> Result<Option<u32>> {
    match value {
        Some(0) => Err(ArkError::validation(
            "max_tokens must be greater than 0 when set",
        )),
        other => Ok(other),
    }
}

/// `context_window_tokens` is a total model limit and must be positive when a
/// catalog has supplied it. `None` is intentionally allowed: many standard
/// `/models` endpoints expose identifiers but no capability metadata.
pub fn validate_context_window_tokens(value: Option<u64>) -> Result<Option<u64>> {
    match value {
        Some(0) => Err(ArkError::validation(
            "context_window_tokens must be greater than 0 when set",
        )),
        other => Ok(other),
    }
}

/// Reject an output reserve that leaves no usable input window. Unknown
/// context windows remain allowed because standard `/models` endpoints often
/// publish only ids; the runtime keeps its explicit fallback for those.
fn validate_output_reserve(
    context_window_tokens: Option<u64>,
    max_tokens: Option<u32>,
    model: &str,
) -> Result<()> {
    if let (Some(window), Some(output)) = (context_window_tokens, max_tokens) {
        if u64::from(output) >= window {
            return Err(ArkError::validation(format!(
                "max_tokens must be smaller than the context window for model `{model}`"
            )));
        }
    }
    Ok(())
}

/// Validate and canonicalize a whole entry.
///
/// The returned entry has trimmed fields and a canonical `endpoint_format`
/// string, so persisting the same input twice writes identical bytes. The
/// model inventory is normalized the same way: trimmed, deduplicated, with
/// empty ids and duplicates of the default `model` dropped.
pub fn normalize_entry(entry: ProviderEntry) -> Result<ProviderEntry> {
    normalize_edit(entry, None)
}

/// Validate both inventories together, preserving omitted metadata exactly even
/// when a partial edit promotes an inventory model to the primary chat model.
pub(crate) fn normalize_edit(
    mut entry: ProviderEntry,
    previous: Option<&ProviderEntry>,
) -> Result<ProviderEntry> {
    let preserve_models = entry.models.is_none();
    if let Some(previous) = previous {
        if preserve_models {
            entry.models = previous.models.clone();
        }
        if entry.speech_protocol.is_none() {
            entry.speech_protocol = previous.speech_protocol;
        }
        if entry.speech_models.is_none() {
            entry.speech_models = previous.speech_models.clone();
        }
    }
    let id = validate_id(&entry.id)?;
    let speech_models = normalize_inventory(&entry)?;
    if speech_models.is_some() {
        crate::domain::speech::validate_protocol(&entry)?;
    }
    let video_models = normalize_video_models(&entry, previous)?;
    let speech_only =
        entry.model.trim().is_empty() && speech_models.as_ref().is_some_and(|ids| !ids.is_empty());
    let model = if speech_only {
        String::new()
    } else {
        validate_model(&entry.model)?
    };
    let format = validate_endpoint_format(&entry.endpoint_format)?;
    let base_url = validate_base_url(&entry.base_url)?;
    let temperature = validate_temperature(entry.temperature)?;
    let max_tokens = validate_max_tokens(entry.max_tokens)?;
    let context_window_tokens = validate_context_window_tokens(entry.context_window_tokens)?;
    validate_output_reserve(context_window_tokens, max_tokens, &model)?;
    let label = entry
        .label
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());
    let api_key = entry
        .api_key
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());
    let models = match entry.models {
        Some(list) if !preserve_models => Some(normalize_models(&model, list, max_tokens)?),
        stored => stored,
    };
    if speech_only && models.as_ref().is_some_and(|ids| !ids.is_empty()) {
        return Err(ArkError::validation(
            "a chat inventory requires a primary chat model",
        ));
    }
    Ok(ProviderEntry {
        id,
        label,
        base_url,
        api_key,
        endpoint_format: format.as_str().to_string(),
        model,
        enabled: entry.enabled,
        headers: entry.headers,
        max_tokens,
        temperature,
        context_window_tokens,
        supports_vision: entry.supports_vision,
        models,
        speech_models,
        speech_protocol: entry.speech_protocol,
        video_models,
    })
}

/// Video is a declaration on registered chat IDs. A partial edit may remove
/// a model without knowing about its flags, so prune stale inherited IDs.
fn normalize_video_models(
    entry: &ProviderEntry,
    previous: Option<&ProviderEntry>,
) -> Result<Option<Vec<String>>> {
    let stored = previous.and_then(|old| old.video_models.as_ref());
    let Some(ids) = entry.video_models.as_ref().or(stored) else {
        return Ok(None);
    };
    let mut normalized = Vec::new();
    for raw in ids {
        let id = raw.trim();
        if id.is_empty() || !in_chat_inventory(entry, id) {
            if entry.video_models.is_some() {
                return Err(ArkError::validation(
                    "video_models requires a registered chat model",
                ));
            }
            continue;
        }
        if !normalized.iter().any(|seen| seen == id) {
            normalized.push(id.to_owned());
        }
    }
    Ok(Some(normalized))
}

/// Canonicalize the model inventory: trim, drop empties and duplicates
/// (including duplicates of the default `model`), then enforce the ceiling so
/// an oversized paste fails transactionally instead of truncating silently.
/// Per-model metadata rides along unchanged; `validate_context_window_tokens`
/// keeps a reported window positive.
fn normalize_models(
    model: &str,
    models: Vec<ProviderModelInventoryItem>,
    max_tokens: Option<u32>,
) -> Result<Vec<ProviderModelInventoryItem>> {
    let mut out: Vec<ProviderModelInventoryItem> = Vec::new();
    for raw in models {
        let id = raw.id.trim();
        if id.is_empty() || id == model || out.iter().any(|seen| seen.id == id) {
            continue;
        }
        let context_window_tokens = validate_context_window_tokens(raw.context_window_tokens)?;
        validate_output_reserve(context_window_tokens, max_tokens, id)?;
        out.push(ProviderModelInventoryItem {
            id: id.to_string(),
            context_window_tokens,
            supports_vision: raw.supports_vision,
        });
    }
    if out.len() > ProviderEntry::MODELS_MAX {
        return Err(ArkError::validation(format!(
            "provider model inventory exceeds {}: {} entries",
            ProviderEntry::MODELS_MAX,
            out.len()
        )));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bare-string inventory rows, matching the pre-metadata wire shape.
    fn item(id: &str) -> ProviderModelInventoryItem {
        ProviderModelInventoryItem {
            id: id.to_string(),
            context_window_tokens: None,
            supports_vision: None,
        }
    }

    #[test]
    fn ids_are_restricted_to_the_documented_alphabet() {
        assert_eq!(validate_id("deepseek").unwrap(), "deepseek");
        assert_eq!(validate_id(" qwen-local_1.2 ").unwrap(), "qwen-local_1.2");
        for bad in ["", "   ", "has space", "sla/sh", "a?b", "emoji-🙂"] {
            let err = validate_id(bad).unwrap_err();
            assert_eq!(err.code, ark_common::ArkErrorCode::ValidationError, "{bad}");
        }
    }

    #[test]
    fn ids_longer_than_the_limit_are_rejected() {
        let ok = "a".repeat(ID_MAX_LEN);
        assert!(validate_id(&ok).is_ok());
        let too_long = "a".repeat(ID_MAX_LEN + 1);
        let err = validate_id(&too_long).unwrap_err();
        assert!(err.message.contains("too long"), "{}", err.message);
    }

    #[test]
    fn omitted_inventory_is_preserved_as_none() {
        let entry = ProviderEntry::new("p", "deepseek-chat");
        let out = normalize_entry(entry).unwrap();
        assert_eq!(out.models, None);
    }

    #[test]
    fn model_inventory_is_trimmed_deduplicated_and_defaults_dropped() {
        let mut entry = ProviderEntry::new("p", "deepseek-chat");
        entry.models = Some(vec![
            item(" deepseek-reasoner "),
            item("deepseek-reasoner"),
            item(""),
            item("deepseek-chat"),
            item("glm-5"),
        ]);
        let out = normalize_entry(entry).unwrap();
        assert_eq!(
            out.models,
            Some(vec![item("deepseek-reasoner"), item("glm-5")])
        );
    }

    /// Per-model metadata survives normalization; a non-positive window is
    /// rejected by the same validator the entry-level field uses.
    #[test]
    fn model_inventory_keeps_metadata_and_validates_the_window() {
        let mut entry = ProviderEntry::new("p", "deepseek-chat");
        entry.models = Some(vec![ProviderModelInventoryItem {
            id: "glm-5".into(),
            context_window_tokens: Some(128_000),
            supports_vision: Some(true),
        }]);
        let out = normalize_entry(entry).unwrap();
        assert_eq!(
            out.models,
            Some(vec![ProviderModelInventoryItem {
                id: "glm-5".into(),
                context_window_tokens: Some(128_000),
                supports_vision: Some(true),
            }])
        );

        let mut bad = ProviderEntry::new("p", "deepseek-chat");
        bad.models = Some(vec![ProviderModelInventoryItem {
            id: "glm-5".into(),
            context_window_tokens: Some(0),
            supports_vision: None,
        }]);
        let err = normalize_entry(bad).unwrap_err();
        assert!(
            err.message.contains("context_window_tokens"),
            "{}",
            err.message
        );
    }

    #[test]
    fn oversized_model_inventory_is_rejected_not_truncated() {
        let mut entry = ProviderEntry::new("p", "m");
        entry.models = Some(
            (0..ProviderEntry::MODELS_MAX + 1)
                .map(|i| item(&format!("m{idx}", idx = i)))
                .collect(),
        );
        let err = normalize_entry(entry).unwrap_err();
        assert!(err.message.contains("exceeds"), "{}", err.message);
    }

    #[test]
    fn explicit_empty_inventory_passes_through_normalization() {
        let mut entry = ProviderEntry::new("p", "deepseek-chat");
        entry.models = Some(Vec::new());
        let out = normalize_entry(entry).unwrap();
        // Empty stays empty here; the "omitted keeps, explicit clears" split
        // lives in `keep_omitted_edit_fields` (store layer).
        assert_eq!(out.models, Some(Vec::new()));
    }

    #[test]
    fn model_is_required() {
        assert_eq!(validate_model(" deepseek-chat ").unwrap(), "deepseek-chat");
        let err = validate_model("  ").unwrap_err();
        assert!(err.message.contains("model is required"));
    }

    #[test]
    fn unknown_endpoint_format_lists_the_valid_values() {
        let err = validate_endpoint_format("grpc").unwrap_err();
        assert_eq!(err.code, ark_common::ArkErrorCode::ValidationError);
        assert!(err.message.contains("openai_chat"), "{}", err.message);
        assert!(err.message.contains("openai_responses"), "{}", err.message);
        assert!(
            err.message.contains("anthropic_messages"),
            "{}",
            err.message
        );
    }

    #[test]
    fn endpoint_format_accepts_aliases_and_blank() {
        assert_eq!(
            validate_endpoint_format("").unwrap(),
            EndpointFormat::OpenAiChat
        );
        assert_eq!(
            validate_endpoint_format("anthropic").unwrap(),
            EndpointFormat::AnthropicMessages
        );
    }

    #[test]
    fn base_url_must_be_absolute_http() {
        assert_eq!(
            validate_base_url(" https://api.deepseek.com/ ").unwrap(),
            "https://api.deepseek.com"
        );
        assert_eq!(validate_base_url("").unwrap(), "");
        for bad in ["api.deepseek.com", "ftp://x.local", "https://"] {
            let err = validate_base_url(bad).unwrap_err();
            assert_eq!(
                err.code,
                ark_common::ArkErrorCode::ValidationError,
                "{bad} should fail"
            );
        }
    }

    #[test]
    fn a_base_url_error_does_not_echo_the_query_secret() {
        let err = validate_base_url("https://x local/v1?api_key=sk-secret-value").unwrap_err();
        assert!(!err.message.contains("sk-secret-value"), "{}", err.message);
    }

    #[test]
    fn temperature_is_bounded_to_zero_through_two() {
        assert_eq!(validate_temperature(None).unwrap(), None);
        assert_eq!(validate_temperature(Some(0.0)).unwrap(), Some(0.0));
        assert_eq!(validate_temperature(Some(2.0)).unwrap(), Some(2.0));
        for bad in [-0.1_f32, 2.1, 100.0, f32::NAN] {
            let err = validate_temperature(Some(bad)).unwrap_err();
            assert!(
                err.message.contains("temperature must be between 0 and 2"),
                "{}",
                err.message
            );
        }
    }

    #[test]
    fn output_reserve_must_leave_input_headroom() {
        assert!(validate_output_reserve(Some(32_768), Some(32_768), "m").is_err());
        assert!(validate_output_reserve(Some(32_768), Some(40_960), "m").is_err());
        assert!(validate_output_reserve(Some(32_768), Some(8_192), "m").is_ok());
        assert!(validate_output_reserve(None, Some(8_192), "m").is_ok());
    }

    #[test]
    fn zero_max_tokens_is_rejected() {
        assert!(validate_max_tokens(Some(0)).is_err());
        assert_eq!(validate_max_tokens(Some(16)).unwrap(), Some(16));
    }

    #[test]
    fn zero_context_window_is_rejected_but_unknown_is_valid() {
        assert_eq!(validate_context_window_tokens(None).unwrap(), None);
        assert_eq!(
            validate_context_window_tokens(Some(128_000)).unwrap(),
            Some(128_000)
        );
        assert!(validate_context_window_tokens(Some(0)).is_err());
    }

    #[test]
    fn normalization_trims_and_canonicalizes() {
        let mut entry = ProviderEntry::new(" deepseek ", " deepseek-chat ");
        entry.base_url = " https://api.deepseek.com/ ".into();
        entry.endpoint_format = "chat".into();
        entry.label = Some("  ".into());
        let out = normalize_entry(entry).unwrap();
        assert_eq!(out.id, "deepseek");
        assert_eq!(out.model, "deepseek-chat");
        assert_eq!(out.base_url, "https://api.deepseek.com");
        assert_eq!(out.endpoint_format, "openai_chat");
        assert_eq!(out.label, None);
    }
}
