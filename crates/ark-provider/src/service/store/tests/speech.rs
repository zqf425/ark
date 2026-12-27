//! The speech document is updated independently of the model table.

use crate::service::store::ProviderStore;
use ark_contract::{ProviderEntry, SpeechProvider};
use std::fs;

fn speech(base_url: &str, api_key: Option<&str>) -> SpeechProvider {
    SpeechProvider {
        base_url: base_url.into(),
        model: "dictation".into(),
        api_key: api_key.map(str::to_owned),
    }
}

#[test]
fn speech_provider_updates_preserve_model_defaults_and_never_enter_model_lists() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProviderStore::new(dir.path().to_owned());
    let mut model = ProviderEntry::new("code", "programming");
    model.base_url = "https://model.example/v1".into();
    model.endpoint_format = "openai_chat".into();
    model.api_key = Some("code-key".into());
    store.upsert(model, true).unwrap();
    store.set_default("code", Some("programming")).unwrap();
    let before = serde_json::to_value(store.list()).unwrap();
    let saved = speech("https://voice.example/v1", Some("speech-key"));
    assert!(!format!("{saved:?}").contains("speech-key"));

    store.set_speech_provider(Some(saved.clone())).unwrap();
    assert_eq!(serde_json::to_value(store.list()).unwrap(), before);
    assert_eq!(
        store.get("code").unwrap().api_key.as_deref(),
        Some("code-key")
    );
    let reloaded = ProviderStore::new(dir.path().to_owned());
    assert_eq!(reloaded.speech_provider().unwrap(), Some(saved.clone()));
    assert_eq!(serde_json::to_value(reloaded.list()).unwrap(), before);
    reloaded.delete("code").unwrap();
    assert!(reloaded.resolve(None).is_none());
    assert_eq!(
        ProviderStore::new(dir.path().to_owned())
            .speech_provider()
            .unwrap(),
        Some(saved)
    );

    for key in [Some("   "), None] {
        reloaded
            .set_speech_provider(Some(speech("https://voice.example/v1", Some("key"))))
            .unwrap();
        reloaded
            .set_speech_provider(Some(speech("https://voice.example/v1", key)))
            .unwrap();
        assert_eq!(reloaded.speech_provider().unwrap().unwrap().api_key, None);
    }
    reloaded.set_speech_provider(None).unwrap();
    reloaded.set_speech_provider(None).unwrap();
    assert_eq!(
        ProviderStore::new(dir.path().to_owned())
            .speech_provider()
            .unwrap(),
        None
    );
}

#[test]
fn speech_provider_accepts_https_or_explicit_http_loopback_only() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProviderStore::new(dir.path().to_owned());
    for url in [
        "https://voice.example:9999/v1",
        "http://localhost:8080/v1",
        "http://127.0.0.1",
        "http://[::1]:8080/v1",
        "http://[::1]",
    ] {
        store.set_speech_provider(Some(speech(url, None))).unwrap();
    }
    let previous = store.speech_provider().unwrap();
    for url in [
        "",
        " ",
        "https://",
        "https:///path",
        "https://voice.example/has spaces",
        "http://remote.example",
        "http://localhost.example",
        "http://127.1",
        "http://127.0.0.2",
        "http://[::2]",
        "ws://localhost/v1",
        "https://voice.example/v1?",
        "https://voice.example/#",
        "https://secret@voice.example/v1",
        "https://@voice.example",
        "https://user:secret@voice.example",
        r"https://voice.example\other",
    ] {
        let error = store
            .set_speech_provider(Some(speech(url, Some("secret"))))
            .unwrap_err();
        assert!(!error.message.contains("secret"));
    }
    let mut invalid = speech("https://voice.example", None);
    invalid.model = "   ".into();
    assert!(store.set_speech_provider(Some(invalid)).is_err());
    assert_eq!(store.speech_provider().unwrap(), previous);
}

#[test]
fn speech_provider_does_not_overwrite_a_corrupt_model_table() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("providers.json");
    fs::write(&path, b"{invalid").unwrap();
    let store = ProviderStore::new(dir.path().to_owned());
    assert!(store.speech_provider().is_err());
    assert!(store
        .set_speech_provider(Some(speech("https://voice.example", None)))
        .is_err());
    assert!(store.set_speech_provider(None).is_err());
    assert_eq!(fs::read(path).unwrap(), b"{invalid");
}

#[test]
fn speech_provider_writes_publish_only_after_persistence() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("blocked");
    let store = ProviderStore::new(data.clone());
    fs::write(&data, "not a directory").unwrap();
    let result = store.set_speech_provider(Some(speech("https://voice.example", None)));
    assert!(result.is_err());
    fs::remove_file(data).unwrap();
    assert_eq!(store.speech_provider().unwrap(), None);
}
