//! One-time upgrade of the standalone 0.4.6 speech configuration.

use std::path::Path;

use ark_common::Result;
use ark_contract::{ProviderEntry, SpeechModelSelection};
use tracing::warn;

use super::{write_document, Document};
use crate::domain::speech::{
    in_chat_inventory, is_speech_model, normalize_settings, same_endpoint,
};

pub(super) fn migrate_on_open(path: &Path, document: &mut Document) {
    match migrate(document) {
        Ok(false) => {}
        Ok(true) => {
            // Read-only installations still use the same logical settings. The
            // next successful store write or restart will retry persistence.
            if write_document(path, document).is_err() {
                warn!("speech provider migration could not be persisted");
            }
        }
        Err(_) => warn!("invalid legacy speech provider; configuration left unchanged"),
    }
}

pub(super) fn migrate(document: &mut Document) -> Result<bool> {
    let Some(legacy) = document.speech_provider.as_deref() else {
        return Ok(false);
    };
    let legacy = normalize_settings(legacy.clone())?;
    let model = legacy.model;
    let provider_id = if let Some(entry) = document
        .providers
        .iter_mut()
        .find(|entry| can_share(entry, &legacy.base_url, legacy.api_key.as_deref(), &model))
    {
        if !is_speech_model(entry, &model) {
            entry
                .speech_models
                .get_or_insert_with(Vec::new)
                .push(model.clone());
        }
        entry.id.clone()
    } else {
        let mut id = String::from("speech");
        for suffix in 1.. {
            if !document.contains(&id) {
                break;
            }
            id = format!("speech-{suffix}");
        }
        let mut entry = ProviderEntry::new(id.clone(), "");
        entry.base_url = legacy.base_url;
        entry.api_key = legacy.api_key;
        entry.endpoint_format = "openai_chat".into();
        entry.speech_models = Some(vec![model.clone()]);
        document.put(entry);
        id
    };
    document
        .default_speech_model
        .get_or_insert(SpeechModelSelection { provider_id, model });
    document.speech_provider = None;
    Ok(true)
}

fn can_share(entry: &ProviderEntry, base_url: &str, key: Option<&str>, model: &str) -> bool {
    entry.enabled
        && !in_chat_inventory(entry, model)
        && entry
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty())
            == key
        && same_endpoint(&entry.base_url, base_url)
        && (is_speech_model(entry, model)
            || entry
                .speech_models
                .as_ref()
                .is_none_or(|ids| ids.len() < ProviderEntry::MODELS_MAX))
}
