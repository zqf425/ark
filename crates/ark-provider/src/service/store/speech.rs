//! Resolve the desktop's speech selection against the current provider snapshot.

use std::sync::MutexGuard;

use ark_common::{ArkError, Result};
use ark_contract::{ProviderListResponse, SpeechModelSelection, SpeechProvider};

use super::{list_from_document, load_document, migration, Document, DocumentLoad, ProviderStore};
use crate::domain::speech::{normalize_settings, protocol, speech_headers, validate_protocol};

impl ProviderStore {
    /// Resolve the desktop speech selection, returning its current URL and key
    /// as `Result<Option<SpeechProvider>>`. No selection means system dictation.
    pub fn speech_provider(&self) -> Result<Option<SpeechProvider>> {
        let document = self.speech_snapshot()?;
        if document.speech_provider.is_some() {
            return Err(ArkError::store("invalid legacy speech configuration"));
        }
        document
            .effective_speech_selection()
            .map(|selection| resolve(&document, selection))
            .transpose()
    }

    /// Select an enabled provider's speech model, or clear only the selection
    /// with `None`. Returns the redacted `ProviderListResponse` after persistence.
    pub fn set_default_speech_model(
        &self,
        selection: Option<SpeechModelSelection>,
    ) -> Result<ProviderListResponse> {
        let document = self.speech_snapshot()?;
        let selection = selection.map(|value| SpeechModelSelection {
            provider_id: value.provider_id.trim().to_owned(),
            model: value.model.trim().to_owned(),
        });
        if let Some(value) = &selection {
            resolve(&document, value)?;
        }
        if document.default_speech_model == selection && document.speech_provider.is_none() {
            return Ok(list_from_document(&document));
        }
        let mut next = document.clone();
        next.speech_provider = None;
        next.default_speech_model = selection;
        self.commit(document, next)
    }

    // Never replace an unreadable model table with its empty startup fallback.
    pub(super) fn speech_snapshot(&self) -> Result<MutexGuard<'_, Document>> {
        let document = self.lock();
        match load_document(&self.path) {
            DocumentLoad::Loaded(mut current) => {
                if current != *document {
                    migration::migrate(&mut current)?;
                }
                if current == *document {
                    return Ok(document);
                }
            }
            DocumentLoad::Missing
                if *document == Document::default() && !self.path.try_exists()? =>
            {
                return Ok(document)
            }
            DocumentLoad::Unusable(_) => {
                return Err(ArkError::store("cannot read provider configuration"))
            }
            DocumentLoad::Missing => {}
        }
        Err(ArkError::conflict(
            "provider configuration changed outside the runtime",
        ))
    }
}

fn resolve(document: &Document, selection: &SpeechModelSelection) -> Result<SpeechProvider> {
    let entry = document
        .speech_entry(selection)
        .ok_or_else(|| ArkError::validation("speech model is unavailable on this provider"))?;
    validate_protocol(entry)?;
    let headers = speech_headers(entry)?;
    normalize_settings(SpeechProvider {
        protocol: Some(protocol(entry, &selection.model)),
        base_url: entry.base_url.clone(),
        model: selection.model.clone(),
        api_key: if headers.is_empty() {
            entry.api_key.clone()
        } else {
            None
        },
        headers: (!headers.is_empty()).then_some(headers),
    })
}
