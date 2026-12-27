//! Distinct chat and transcription inventories on one provider.

use ark_common::{ArkError, Result};
use ark_contract::{ProviderEntry, SpeechProvider};
use url::Url;

use super::validate_model;

pub(crate) fn is_speech_model(entry: &ProviderEntry, model: &str) -> bool {
    entry
        .speech_models
        .iter()
        .flatten()
        .any(|id| id.trim() == model)
}

pub(crate) fn has_chat_model(entry: &ProviderEntry) -> bool {
    let model = entry.model.trim();
    !model.is_empty() && !is_speech_model(entry, model)
}

pub(crate) fn in_chat_inventory(entry: &ProviderEntry, model: &str) -> bool {
    model == entry.model.trim()
        || entry
            .models
            .iter()
            .flatten()
            .any(|item| item.id.trim() == model)
}

pub(crate) fn normalize_inventory(entry: &ProviderEntry) -> Result<Option<Vec<String>>> {
    let Some(ids) = entry.speech_models.as_deref() else {
        return Ok(None);
    };
    let mut normalized = Vec::new();
    for raw in ids {
        let model = speech_model(raw)?;
        if in_chat_inventory(entry, &model) {
            return Err(ArkError::validation(
                "a model cannot be both speech and chat",
            ));
        }
        if !normalized.contains(&model) {
            normalized.push(model);
            if normalized.len() > ProviderEntry::MODELS_MAX {
                return Err(ArkError::validation(
                    "speech model inventory exceeds the limit of 64",
                ));
            }
        }
    }
    if !normalized.is_empty() {
        validate_connection(&entry.base_url, entry.api_key.as_deref())?;
    }
    Ok(Some(normalized))
}

pub(crate) fn normalize_settings(mut settings: SpeechProvider) -> Result<SpeechProvider> {
    settings.model = speech_model(&settings.model)?;
    validate_connection(&settings.base_url, settings.api_key.as_deref())?;
    settings.base_url = settings.base_url.trim().trim_end_matches('/').to_owned();
    settings.api_key = settings
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_owned);
    Ok(settings)
}

fn speech_model(raw: &str) -> Result<String> {
    let model = validate_model(raw)?;
    if model.contains(char::is_control) {
        return Err(ArkError::validation("invalid speech model"));
    }
    Ok(model)
}

fn validate_connection(raw: &str, api_key: Option<&str>) -> Result<()> {
    if !allowed_url(raw.trim()) {
        return Err(ArkError::validation(
            "speech base_url requires HTTPS or loopback HTTP without credentials, query or fragment",
        ));
    }
    if api_key.is_some_and(|key| key.trim().contains(char::is_control)) {
        return Err(ArkError::validation("invalid speech API key"));
    }
    Ok(())
}

// Only a bare origin aliases /v1. A custom proxy path must remain distinct.
pub(crate) fn same_endpoint(left: &str, right: &str) -> bool {
    fn endpoint(raw: &str) -> Option<Url> {
        let value = raw.trim().trim_end_matches('/');
        if !allowed_url(value) {
            return None;
        }
        let mut parsed = Url::parse(value).ok()?;
        if parsed.path() == "/" {
            parsed.set_path("/v1");
        }
        Some(parsed)
    }
    matches!((endpoint(left), endpoint(right)), (Some(a), Some(b)) if a == b)
}

fn allowed_url(value: &str) -> bool {
    let Some((_, rest)) = value.split_once("://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or_default();
    if authority.is_empty()
        || authority.contains('@')
        || value.contains('\\')
        || value
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return false;
    }
    let Ok(url) = Url::parse(value) else {
        return false;
    };
    if url.host().is_none()
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return false;
    }
    // Inspect the literal host too: URL parsing normalizes e.g. 127.1 to 127.0.0.1.
    let host = authority
        .rsplit_once(':')
        .filter(|(_, port)| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
        .map_or(authority, |(host, _)| host);
    url.scheme() == "https"
        || (url.scheme() == "http"
            && (host.eq_ignore_ascii_case("localhost") || matches!(host, "127.0.0.1" | "[::1]")))
}
