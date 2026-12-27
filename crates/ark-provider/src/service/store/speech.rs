//! Independent desktop transcription settings in the model provider document.

use std::sync::MutexGuard;

use ark_common::{ArkError, Result};
use ark_contract::SpeechProvider;
use url::Url;

use super::{load_document, Document, DocumentLoad, ProviderStore};
use crate::domain::validate_model;

impl ProviderStore {
    /// Read the optional full `SpeechProvider` for the desktop host, including its key.
    pub fn speech_provider(&self) -> Result<Option<SpeechProvider>> {
        Ok(self.speech_snapshot()?.speech_provider.clone())
    }

    /// Replace the optional speech configuration, clearing it on `None`.
    /// Returns `Result<()>` after the shared provider snapshot is persisted.
    pub fn set_speech_provider(&self, settings: Option<SpeechProvider>) -> Result<()> {
        let settings = settings.map(normalize).transpose()?;
        let document = self.speech_snapshot()?;
        if document.speech_provider == settings {
            return Ok(());
        }
        let mut next = document.clone();
        next.speech_provider = settings;
        self.commit(document, next)?;
        Ok(())
    }

    // The model editor can recover a damaged file from an empty startup snapshot.
    // A speech-only request must never use that fallback to replace model settings.
    fn speech_snapshot(&self) -> Result<MutexGuard<'_, Document>> {
        let document = self.lock();
        match load_document(&self.path) {
            DocumentLoad::Loaded(current) if current == *document => Ok(document),
            DocumentLoad::Missing
                if *document == Document::default() && !self.path.try_exists()? =>
            {
                Ok(document)
            }
            DocumentLoad::Unusable(_) => Err(ArkError::store("cannot read provider configuration")),
            _ => Err(ArkError::conflict(
                "provider configuration changed outside the runtime",
            )),
        }
    }
}

fn normalize(mut settings: SpeechProvider) -> Result<SpeechProvider> {
    let base_url = settings.base_url.trim();
    if !allowed_url(base_url) {
        return Err(ArkError::validation(
            "speech base_url requires HTTPS or loopback HTTP without credentials, query or fragment",
        ));
    }
    settings.base_url = base_url.trim_end_matches('/').to_owned();
    settings.model = validate_model(&settings.model)?;
    settings.api_key = settings
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_owned);
    if settings.model.contains(char::is_control)
        || settings
            .api_key
            .as_deref()
            .is_some_and(|key| key.contains(char::is_control))
    {
        return Err(ArkError::validation("invalid speech model or API key"));
    }
    Ok(settings)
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
