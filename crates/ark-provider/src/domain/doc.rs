//! The persisted `providers.json` document.
//!
//! One file, one shape: the provider table plus which id is the default. Keeping
//! the default inside the same document means a crash between two writes cannot
//! leave a default pointing at a provider that was never stored.

use ark_contract::{ProviderEntry, ProviderView, SpeechModelSelection};
use serde::{Deserialize, Serialize};

use crate::domain::speech::{has_chat_model, in_chat_inventory, is_speech_model};
use crate::domain::{api_key_hint, validate_endpoint_format};

/// Wire/disk shape of `providers.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProvidersDocument {
    #[serde(default)]
    pub providers: Vec<ProviderEntry>,
    #[serde(default)]
    pub default_provider_id: Option<String>,
    /// Model pinned for the default provider; `None` means "serve the entry's
    /// stored `model`". Kept next to the default id so one write can never
    /// persist a model without its provider.
    #[serde(default)]
    pub default_model: Option<String>,
    /// Only a reference: authentication belongs to the selected provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_speech_model: Option<SpeechModelSelection>,
    /// Migration input for 0.4.6 only. Removed after a successful conversion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speech_provider: Option<ark_contract::SpeechProvider>,
}

impl ProvidersDocument {
    pub fn get(&self, id: &str) -> Option<&ProviderEntry> {
        self.providers.iter().find(|entry| entry.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut ProviderEntry> {
        self.providers.iter_mut().find(|entry| entry.id == id)
    }

    pub fn contains(&self, id: &str) -> bool {
        self.get(id).is_some()
    }

    /// Insert or replace, preserving position on update so the file does not
    /// reorder on every edit.
    pub fn put(&mut self, entry: ProviderEntry) {
        match self.get_mut(&entry.id) {
            Some(slot) => *slot = entry,
            None => self.providers.push(entry),
        }
    }

    /// Remove an entry. Returns the removed entry.
    pub fn remove(&mut self, id: &str) -> Option<ProviderEntry> {
        let index = self.providers.iter().position(|entry| entry.id == id)?;
        Some(self.providers.remove(index))
    }

    /// The default id, if it still names a stored provider.
    pub fn effective_default(&self) -> Option<&str> {
        let id = self.default_provider_id.as_deref()?;
        has_chat_model(self.get(id)?).then_some(id)
    }

    /// The model pinned for the default provider, if it is still valid.
    ///
    /// A pin survives provider edits only while the entry still serves that
    /// model (its stored `model` or an inventory row); a stale pin — inventory
    /// pruned, provider switched — is ignored rather than poisoning `resolve`.
    pub fn effective_default_model(&self) -> Option<String> {
        let entry = self.get(self.effective_default()?)?;
        let model = self.default_model.as_deref()?.trim();
        if model.is_empty() {
            return None;
        }
        (in_chat_inventory(entry, model) && !is_speech_model(entry, model))
            .then(|| model.to_string())
    }

    pub(crate) fn speech_entry(&self, selection: &SpeechModelSelection) -> Option<&ProviderEntry> {
        let entry = self.get(&selection.provider_id)?;
        (entry.enabled
            && is_speech_model(entry, &selection.model)
            && !in_chat_inventory(entry, &selection.model))
        .then_some(entry)
    }

    pub(crate) fn effective_speech_selection(&self) -> Option<&SpeechModelSelection> {
        self.default_speech_model
            .as_ref()
            .filter(|value| self.speech_entry(value).is_some())
    }

    /// Project one stored entry into its redacted view.
    ///
    /// This is the only place a `ProviderView` is built, so there is exactly one
    /// path from the secret to the wire and it always masks.
    pub fn view_of(&self, entry: &ProviderEntry) -> ProviderView {
        let format = validate_endpoint_format(&entry.endpoint_format)
            .unwrap_or_default()
            .as_str()
            .to_string();
        ProviderView {
            id: entry.id.clone(),
            label: entry.label.clone(),
            base_url: entry.base_url.clone(),
            endpoint_format: format,
            model: if has_chat_model(entry) {
                entry.model.clone()
            } else {
                String::new()
            },
            enabled: entry.enabled,
            is_default: self.effective_default() == Some(entry.id.as_str()),
            has_api_key: api_key_hint(entry.api_key.as_deref()).is_some(),
            api_key_hint: api_key_hint(entry.api_key.as_deref()),
            context_window_tokens: entry.context_window_tokens,
            supports_vision: entry.supports_vision,
            models: entry
                .models
                .iter()
                .flatten()
                .filter(|item| !is_speech_model(entry, &item.id))
                .cloned()
                .collect(),
            speech_models: entry.speech_models.clone(),
        }
    }

    /// Project every entry, sorted by id so the GUI list is stable.
    pub fn views(&self) -> Vec<ProviderView> {
        let mut entries: Vec<&ProviderEntry> = self.providers.iter().collect();
        entries.sort_by(|left, right| left.id.cmp(&right.id));
        entries
            .into_iter()
            .map(|entry| self.view_of(entry))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(id: &str) -> ProviderEntry {
        ProviderEntry::new(id, "model-x")
    }

    #[test]
    fn put_replaces_in_place_and_keeps_order() {
        let mut doc = ProvidersDocument::default();
        doc.put(entry("a"));
        doc.put(entry("b"));
        let mut updated = entry("a");
        updated.model = "model-y".into();
        doc.put(updated);
        assert_eq!(doc.providers.len(), 2);
        assert_eq!(doc.providers[0].id, "a");
        assert_eq!(doc.providers[0].model, "model-y");
    }

    #[test]
    fn remove_reports_what_it_removed() {
        let mut doc = ProvidersDocument::default();
        doc.put(entry("a"));
        assert_eq!(doc.remove("a").map(|removed| removed.id), Some("a".into()));
        assert!(doc.remove("a").is_none());
    }

    #[test]
    fn the_effective_default_must_exist() {
        let mut doc = ProvidersDocument::default();
        doc.put(entry("a"));
        doc.default_provider_id = Some("missing".into());
        assert_eq!(doc.effective_default(), None);
        doc.default_provider_id = Some("a".into());
        assert_eq!(doc.effective_default(), Some("a"));
    }

    #[test]
    fn views_never_carry_the_secret() {
        let mut doc = ProvidersDocument::default();
        let mut with_key = entry("a");
        with_key.api_key = Some("sk-1234567890abcdef".into());
        doc.put(with_key);
        doc.default_provider_id = Some("a".into());
        let view = &doc.views()[0];
        assert!(view.has_api_key);
        assert_eq!(view.api_key_hint.as_deref(), Some("sk-1***ef"));
        assert!(view.is_default);
        let json = serde_json::to_string(&doc.views()).unwrap();
        assert!(!json.contains("567890"), "{json}");
    }

    #[test]
    fn views_are_sorted_by_id() {
        let mut doc = ProvidersDocument::default();
        doc.put(entry("z"));
        doc.put(entry("a"));
        let ids: Vec<String> = doc.views().into_iter().map(|view| view.id).collect();
        assert_eq!(ids, vec!["a".to_string(), "z".to_string()]);
    }

    #[test]
    fn speech_provider_round_trips_without_becoming_a_model() {
        let speech = json!({"base_url":"https://voice.example/v1","model":"voice","api_key":null});
        let document: ProvidersDocument =
            serde_json::from_value(json!({"speech_provider": speech})).unwrap();
        assert!(document.providers.is_empty());
        assert!(document.default_provider_id.is_none());
        assert_eq!(
            serde_json::to_value(document).unwrap()["speech_provider"],
            speech
        );
        let old: ProvidersDocument = serde_json::from_str("{}").unwrap();
        assert!(old.speech_provider.is_none());
        assert!(serde_json::to_value(old)
            .unwrap()
            .get("speech_provider")
            .is_none());
    }
}
