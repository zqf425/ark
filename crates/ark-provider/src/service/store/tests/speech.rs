//! Speech and chat share credentials, never model selection or model metadata.

use crate::service::store::ProviderStore;
use ark_contract::{ProviderEntry, SpeechModelSelection, SpeechProvider};
use std::fs;

fn speech(base_url: &str, api_key: Option<&str>) -> SpeechProvider {
    SpeechProvider {
        protocol: Some(ark_contract::SpeechProtocol::AudioTranscriptions),
        headers: Default::default(),
        base_url: base_url.into(),
        model: "dictation".into(),
        api_key: api_key.map(str::to_owned),
    }
}

fn select(provider_id: &str, model: &str) -> Option<SpeechModelSelection> {
    Some(SpeechModelSelection {
        provider_id: provider_id.into(),
        model: model.into(),
    })
}

fn provider(model: &str, url: &str) -> ProviderEntry {
    let mut entry = ProviderEntry::new("p", model);
    entry.base_url = url.into();
    entry.speech_models = Some(vec!["dictation".into()]);
    entry
}

#[test]
fn speech_selection_resolves_the_enabled_providers_live_url_and_key() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProviderStore::new(dir.path().to_owned());
    let mut entry = provider("text", "https://voice.example/v1");
    entry.api_key = Some("test-key".into());
    entry.supports_vision = Some(true);
    entry.speech_models = Some(vec![" dictation ".into(), "dictation".into()]);
    store.upsert(entry.clone(), true).unwrap();
    store.set_default("p", Some("text")).unwrap();
    assert!(store.speech_provider().unwrap().is_none());
    assert!(store.set_default_speech_model(select("p", "text")).is_err());
    assert!(store
        .set_default_speech_model(select("missing", "dictation"))
        .is_err());
    let saved = store
        .set_default_speech_model(select("p", "dictation"))
        .unwrap();
    assert_eq!(saved.default_speech_model, select("p", "dictation"));
    assert_eq!(saved.default_model.as_deref(), Some("text"));
    assert_eq!(
        saved.providers[0].speech_models,
        Some(vec!["dictation".into()])
    );
    let settings = store.speech_provider().unwrap().unwrap();
    assert_eq!(
        settings,
        speech("https://voice.example/v1", Some("test-key"))
    );
    assert!(!format!("{settings:?}").contains("test-key"));
    assert_eq!(store.resolve(None).unwrap().model, "text");
    assert!(store
        .resolve_for_model(None, Some("dictation".into()))
        .is_err());
    assert!(store.context_window_for(None, Some("dictation")).is_none());
    assert!(store.resolve_vision(None, Some("dictation")).is_none());
    assert!(store.set_default("p", Some("dictation")).is_err());
    entry.base_url = "https://new.example".into();
    entry.api_key = Some("new-key".into());
    entry.speech_models = None;
    store.upsert(entry, false).unwrap();
    let reopened = ProviderStore::new(dir.path().to_owned());
    assert_eq!(
        reopened.speech_provider().unwrap(),
        Some(speech("https://new.example", Some("new-key")))
    );
    let cleared = reopened.set_default_speech_model(None).unwrap();
    assert_eq!(cleared.default_speech_model, None);
    assert_eq!(cleared.default_model.as_deref(), Some("text"));
    assert_eq!(
        cleared.providers[0].speech_models,
        Some(vec!["dictation".into()])
    );
    assert_eq!(reopened.speech_provider().unwrap(), None);
}

#[test]
fn speech_only_entries_cannot_become_chat_models_even_with_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProviderStore::new(dir.path().to_owned());
    let mut entry = provider("", "http://localhost:5000/v1");
    entry.api_key = Some("key".into());
    entry.supports_vision = Some(true);
    assert!(store.upsert(entry.clone(), true).is_err());
    let saved = store.upsert(entry, false).unwrap();
    assert_eq!(saved.default_provider_id, None);
    assert!(store.resolve(Some("p")).is_none());
    assert!(store
        .resolve_for_model(Some("p"), Some("text".into()))
        .is_err());
    assert!(store.resolve_vision(Some("p"), None).is_none());
    assert!(store.context_window_for(Some("p"), None).is_none());
    assert!(store.set_default("p", None).is_err());
    store
        .set_default_speech_model(select("p", "dictation"))
        .unwrap();
    assert_eq!(
        store.speech_provider().unwrap(),
        Some(speech("http://localhost:5000/v1", Some("key")))
    );
}

#[test]
fn mutating_a_provider_prunes_only_invalid_selections() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProviderStore::new(dir.path().to_owned());
    let mut entry = provider("text", "https://voice.example");
    for action in ["disable", "prune", "delete"] {
        entry.enabled = true;
        entry.speech_models = Some(vec!["dictation".into()]);
        store.upsert(entry.clone(), true).unwrap();
        store
            .set_default_speech_model(select("p", "dictation"))
            .unwrap();
        let saved = match action {
            "disable" => {
                entry.enabled = false;
                store.upsert(entry.clone(), false).unwrap()
            }
            "prune" => {
                entry.speech_models = Some(vec![]);
                store.upsert(entry.clone(), false).unwrap()
            }
            _ => store.delete("p").unwrap(),
        };
        assert_eq!(saved.default_speech_model, None);
        assert!(store
            .set_default_speech_model(select("p", "dictation"))
            .is_err());
        assert_eq!(
            ProviderStore::new(dir.path().to_owned())
                .speech_provider()
                .unwrap(),
            None
        );
    }
}

#[test]
fn chat_models_can_also_transcribe_without_losing_their_chat_settings() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProviderStore::new(dir.path().to_owned());
    let mut entry = provider("main", "https://voice.example");
    entry.api_key = Some("test-key".into());
    entry.supports_vision = Some(true);
    entry.models = Some(
        serde_json::from_str(
            r#"[{"id":"other","supports_vision":true,"context_window_tokens":32000}]"#,
        )
        .unwrap(),
    );
    store.upsert(entry.clone(), true).unwrap();
    store.set_default("p", Some("other")).unwrap();
    entry.models = None;
    entry.speech_models = Some(vec!["main".into(), "other".into(), "dictation".into()]);
    let list = store.upsert(entry.clone(), false).unwrap();
    assert_eq!(list.providers[0].model, "main");
    assert_eq!(list.providers[0].models[0].id, "other");
    assert_eq!(list.default_model.as_deref(), Some("other"));
    assert!(store
        .resolve_for_model(None, Some("dictation".into()))
        .is_err());
    assert_eq!(store.resolve_vision(None, None), Some(true));
    assert_eq!(
        store
            .context_window_for(None, None)
            .unwrap()
            .context_window_tokens,
        Some(32000)
    );
    for id in ["main", "other"] {
        store.set_default("p", Some(id)).unwrap();
        store.set_default_speech_model(select("p", id)).unwrap();
        assert_eq!(store.resolve_turn(None, None).unwrap().0.model, id);
        assert_eq!(store.speech_provider().unwrap().unwrap().model, id);
    }
    entry.speech_models = None;
    let reopened = ProviderStore::new(dir.path().to_owned());
    let list = reopened.upsert(entry.clone(), false).unwrap();
    assert_eq!(list.default_speech_model, select("p", "other"));
    entry.base_url = "http://unsafe.example".into();
    assert!(reopened.upsert(entry.clone(), false).is_err());
    entry.base_url = "https://voice.example".into();
    entry.speech_models = Some(vec!["main".into()]);
    let list = reopened.upsert(entry.clone(), false).unwrap();
    assert_eq!(list.default_speech_model, None);
    assert_eq!(list.default_model.as_deref(), Some("other"));
    entry.model.clear();
    assert!(reopened.upsert(entry, false).is_err());
}

#[test]
fn removing_a_dual_use_model_does_not_transfer_flags_or_restore_its_pin() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProviderStore::new(dir.path().to_owned());
    let mut entry = provider("dictation", "https://voice.example");
    entry.api_key = Some("test-key".into());
    entry.context_window_tokens = Some(32000);
    entry.supports_vision = Some(true);
    entry.models = Some(serde_json::from_str(r#"["plain"]"#).unwrap());
    store.upsert(entry.clone(), true).unwrap();
    store.set_default("p", Some("dictation")).unwrap();
    let replacement = ProviderEntry::new("p", "plain");
    let mut replacement = replacement;
    replacement.models = Some(vec![]);
    replacement.speech_models = Some(vec![]);
    let saved = store.upsert(replacement, false).unwrap();
    assert_eq!(saved.providers[0].supports_vision, None);
    assert_eq!(saved.providers[0].context_window_tokens, None);
    assert_eq!(store.upsert(entry, false).unwrap().default_model, None);
}

#[test]
fn video_declarations_follow_registered_chat_ids_across_edits() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProviderStore::new(dir.path().to_owned());
    let mut input = serde_json::json!({
        "id": "p", "model": "main", "models": ["other"],
        "video_models": [" main ", "other", "main"]
    });
    let entry = |value: &serde_json::Value| serde_json::from_value(value.clone()).unwrap();
    let saved = store.upsert(entry(&input), false).unwrap();
    let view = serde_json::to_value(saved.providers.first().unwrap()).unwrap();
    assert_eq!(view["video_models"], serde_json::json!(["main", "other"]));
    let reopened = ProviderStore::new(dir.path().to_owned());
    let loaded = serde_json::to_value(reopened.get("p").unwrap()).unwrap();
    assert_eq!(loaded["video_models"], view["video_models"]);
    input["video_models"] = serde_json::json!(["absent"]);
    assert!(reopened.upsert(entry(&input), false).is_err());
    input.as_object_mut().unwrap().remove("video_models");
    input["model"] = "changed".into();
    let partial = reopened.upsert(entry(&input), false).unwrap();
    assert_eq!(
        serde_json::to_value(partial).unwrap()["providers"][0]["video_models"],
        serde_json::json!(["other"])
    );
    input["video_models"] = serde_json::json!([]);
    let cleared = reopened.upsert(entry(&input), false).unwrap();
    assert_eq!(
        serde_json::to_value(cleared).unwrap()["providers"][0]["video_models"],
        serde_json::json!([])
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
        store.upsert(provider("", url), false).unwrap();
    }
    store
        .set_default_speech_model(select("p", "dictation"))
        .unwrap();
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
        let error = store.upsert(provider("", url), false).unwrap_err();
        assert!(!error.message.contains("secret"));
    }
    let mut invalid = provider("", "https://voice.example");
    invalid.speech_models = Some(vec!["   ".into()]);
    assert!(store.upsert(invalid, false).is_err());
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
        .set_default_speech_model(select("p", "dictation"))
        .is_err());
    assert!(store.set_default_speech_model(None).is_err());
    assert!(store
        .upsert(provider("", "https://voice.example"), false)
        .is_err());
    assert_eq!(fs::read(path).unwrap(), b"{invalid");
}

#[test]
fn speech_provider_writes_publish_only_after_persistence() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("blocked");
    let store = ProviderStore::new(data.clone());
    fs::write(&data, "not a directory").unwrap();
    let result = store.upsert(provider("", "https://voice.example"), false);
    assert!(result.is_err());
    fs::remove_file(data).unwrap();
    assert_eq!(store.speech_provider().unwrap(), None);
}

#[test]
fn legacy_speech_settings_join_the_matching_provider_only_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("providers.json");
    let mut model = ProviderEntry::new("code", "programming");
    model.base_url = "https://api.siliconflow.cn".into();
    model.api_key = Some("shared-key".into());
    let old = serde_json::json!({
        "providers": [model],
        "default_provider_id": "code",
        "default_model": "programming",
        "speech_provider": speech("https://api.siliconflow.cn/v1", Some("shared-key"))
    });
    fs::write(&path, old.to_string()).unwrap();
    let store = ProviderStore::new(dir.path().to_owned());
    let list = serde_json::to_value(store.list()).unwrap();
    assert_eq!(list["default_speech_model"]["provider_id"], "code");
    assert_eq!(list["default_speech_model"]["model"], "dictation");
    assert_eq!(list["providers"][0]["speech_models"][0], "dictation");
    assert_eq!(list["providers"].as_array().unwrap().len(), 1);
    assert_eq!(list["default_model"], "programming");
    assert!(!list.to_string().contains("shared-key"));
    let migrated = fs::read_to_string(&path).unwrap();
    assert_eq!(migrated.matches("shared-key").count(), 1);
    assert!(!migrated.contains("speech_provider"));
    let reloaded = ProviderStore::new(dir.path().to_owned());
    assert_eq!(serde_json::to_value(reloaded.list()).unwrap(), list);
    assert_eq!(fs::read_to_string(path).unwrap(), migrated);
}

#[test]
fn speech_limit_is_independent_and_counts_distinct_ids() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProviderStore::new(dir.path().to_owned());
    let mut entry = provider("text", "https://voice.example");
    let count = ProviderEntry::MODELS_MAX;
    let inventory: Vec<_> = (0..count).map(|i| format!("text-{i}")).collect();
    entry.models = Some(serde_json::from_value(serde_json::json!(inventory)).unwrap());
    let mut ids: Vec<_> = (0..count).map(|i| format!("audio-{i}")).collect();
    ids.push("audio-1".into());
    entry.speech_models = Some(ids.clone());
    let saved = store.upsert(entry.clone(), false).unwrap();
    assert_eq!(saved.providers[0].speech_models.as_ref().unwrap().len(), 64);
    ids.push("too-many".into());
    entry.speech_models = Some(ids);
    assert!(store.upsert(entry, false).is_err());
}

#[test]
fn legacy_conflicts_create_an_independent_speech_provider_without_overwriting_chat() {
    for conflict in ["key", "disabled", "model", "path"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("providers.json");
        let mut entry = ProviderEntry::new("speech", "code");
        entry.base_url = "https://voice.example".into();
        entry.api_key = Some("original-key".into());
        match conflict {
            "key" => entry.api_key = Some("other-key".into()),
            "disabled" => entry.enabled = false,
            "model" => entry.model = "dictation".into(),
            _ => entry.base_url = "https://voice.example/proxy".into(),
        }
        let original = speech("https://voice.example/v1", Some("original-key"));
        let old = serde_json::json!({"providers":[entry],"speech_provider":original});
        fs::write(&path, old.to_string()).unwrap();
        let store = ProviderStore::new(dir.path().to_owned());
        assert_eq!(store.get("speech").unwrap(), entry);
        let selected = store.list().default_speech_model.unwrap();
        assert_ne!(selected.provider_id, "speech");
        assert!(store.resolve(Some(&selected.provider_id)).is_none());
        assert!(store.list().default_provider_id.is_none());
        assert_eq!(store.speech_provider().unwrap(), Some(original));
        assert!(!fs::read_to_string(path)
            .unwrap()
            .contains("speech_provider"));
    }
}

#[test]
fn invalid_legacy_address_is_never_migrated_or_returned() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("providers.json");
    let old =
        serde_json::json!({"speech_provider":speech("http://remote.example",Some("private"))})
            .to_string();
    fs::write(&path, &old).unwrap();
    let store = ProviderStore::new(dir.path().to_owned());
    let error = store.speech_provider().unwrap_err();
    assert!(!error.message.contains("private"));
    assert_eq!(fs::read_to_string(path).unwrap(), old);
}

#[test]
fn standalone_keyless_speech_survives_a_failed_migration_write_and_a_retry() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("blocked");
    fs::write(&data, "not a directory").unwrap();
    let path = data.join("providers.json");
    let legacy = speech("http://localhost:8080", None);
    let old = serde_json::json!({"speech_provider":legacy});
    let mut snapshot = serde_json::from_value(old.clone()).unwrap();
    super::super::migration::migrate_on_open(&path, &mut snapshot);
    assert!(snapshot.speech_provider.is_none());
    assert!(snapshot.default_speech_model.is_some());
    assert_eq!(snapshot.providers.len(), 1);
    assert!(!path.exists());
    fs::remove_file(&data).unwrap();
    fs::create_dir_all(&data).unwrap();
    fs::write(&path, old.to_string()).unwrap();
    let store = ProviderStore::new(data);
    assert_eq!(store.speech_provider().unwrap(), Some(legacy));
    assert_eq!(*store.lock(), snapshot);
    assert!(store.resolve(None).is_none());
}

#[test]
fn changing_a_default_chat_provider_to_speech_only_drops_the_chat_pin() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProviderStore::new(dir.path().to_owned());
    let mut entry = provider("chat", "https://voice.example");
    entry.api_key = Some("test-key".into());
    store.upsert(entry.clone(), true).unwrap();
    store.set_default("p", Some("chat")).unwrap();
    store
        .set_default_speech_model(select("p", "dictation"))
        .unwrap();
    entry.model.clear();
    entry.api_key = None;
    entry.speech_models = None;
    let result = store.upsert(entry, false).unwrap();
    assert!(result.default_model.is_none());
    assert!(result.default_provider_id.is_none());
    assert!(result.active_provider_id.is_none());
    assert!(store.resolve(None).is_none());
    assert_eq!(
        store.speech_provider().unwrap(),
        Some(speech("https://voice.example", Some("test-key")))
    );
}

#[test]
fn speech_protocol_projects_chat_audio_and_only_the_explicit_auth_header() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProviderStore::new(dir.path().to_owned());
    let mut entry = provider("dictation", "https://voice.example/v1");
    entry.api_key = Some("default-key".into());
    for (name, value) in [
        ("Api-Key", "auth-secret"),
        ("Content-Type", "invalid"),
        ("Cookie", "private"),
        ("X-Debug", "never"),
    ] {
        entry.headers.insert(name.into(), value.into());
    }
    let list = store.upsert(entry, false).unwrap();
    store
        .set_default_speech_model(select("p", "dictation"))
        .unwrap();
    let speech = store.speech_provider().unwrap().unwrap();
    let wire = serde_json::to_value(&speech).unwrap();
    assert_eq!(wire["protocol"], "chat_audio_url");
    assert!(wire["api_key"].is_null());
    assert_eq!(
        wire["headers"],
        serde_json::json!({"api-key":"auth-secret"})
    );
    assert!(!format!("{speech:?}").contains("auth-secret"));
    assert!(!serde_json::to_string(&list)
        .unwrap()
        .contains("auth-secret"));
}

#[test]
fn speech_protocol_override_survives_partial_updates_and_can_reset_to_auto() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProviderStore::new(dir.path().to_owned());
    let entry = provider("dictation", "https://voice.example/v1");
    let mut request = serde_json::to_value(&entry).unwrap();
    for (setting, expected) in [
        ("audio_transcriptions", "audio_transcriptions"),
        ("chat_input_audio", "chat_input_audio"),
        ("auto", "chat_audio_url"),
    ] {
        request["speech_protocol"] = setting.into();
        store
            .upsert(serde_json::from_value(request.clone()).unwrap(), false)
            .unwrap();
        store
            .set_default_speech_model(select("p", "dictation"))
            .unwrap();
        let mut partial = entry.clone();
        partial.speech_models = None;
        store.upsert(partial, false).unwrap();
        let reloaded = ProviderStore::new(dir.path().to_owned());
        let wire = serde_json::to_value(reloaded.speech_provider().unwrap()).unwrap();
        assert_eq!(wire["protocol"], expected);
    }
    request["speech_protocol"] = "unknown".into();
    assert!(serde_json::from_value::<ProviderEntry>(request).is_err());
}

#[test]
fn speech_protocol_is_per_selected_model_and_honors_full_endpoints() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProviderStore::new(dir.path().to_owned());
    for (base, model, expected) in [
        (
            "https://voice.example/v1",
            "dictation",
            "audio_transcriptions",
        ),
        ("https://voice.example/v1", "other", "chat_audio_url"),
        (
            "https://voice.example/v1/audio/transcriptions/",
            "other",
            "audio_transcriptions",
        ),
        (
            "https://voice.example/v1/chat/completions",
            "dictation",
            "chat_audio_url",
        ),
    ] {
        let mut entry = provider("main", base);
        entry.models = Some(serde_json::from_str(r#"["other"]"#).unwrap());
        entry.speech_models = Some(vec!["dictation".into(), "other".into()]);
        store.upsert(entry, false).unwrap();
        store.set_default_speech_model(select("p", model)).unwrap();
        let wire = serde_json::to_value(store.speech_provider().unwrap()).unwrap();
        assert_eq!(wire["protocol"], expected, "{base}, {model}");
    }
}

#[test]
fn speech_protocol_rejects_ambiguous_authentication_or_conflicting_full_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProviderStore::new(dir.path().to_owned());
    let mut entry = provider("dictation", "https://voice.example/v1");
    entry.headers.insert("api-key".into(), "private-key".into());
    entry
        .headers
        .insert("X-API-Key".into(), "different-key".into());
    store.upsert(entry.clone(), false).unwrap();
    let error = store
        .set_default_speech_model(select("p", "dictation"))
        .unwrap_err();
    assert!(!error.message.contains("private-key"));
    let mut invalid = serde_json::to_value(&entry).unwrap();
    invalid["headers"] = serde_json::json!({"X-Api-Key":"secret"});
    invalid["speech_protocol"] = "chat_input_audio".into();
    invalid["base_url"] = "https://voice.example/v1/audio/transcriptions".into();
    assert!(store
        .upsert(serde_json::from_value(invalid).unwrap(), false)
        .is_err());
}

#[test]
fn speech_protocol_recognizes_legacy_chat_formats_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("providers.json");
    for format in [
        None,
        Some("chat"),
        Some("openai-chat"),
        Some("chat_completions"),
    ] {
        let mut entry =
            serde_json::to_value(provider("dictation", "https://voice.example/v1")).unwrap();
        if let Some(name) = format {
            entry["endpoint_format"] = name.into();
        } else {
            entry.as_object_mut().unwrap().remove("endpoint_format");
        }
        let original = serde_json::json!({
            "providers": [entry],
            "default_speech_model": select("p", "dictation"),
        })
        .to_string();
        fs::write(&path, &original).unwrap();
        let store = ProviderStore::new(dir.path().to_owned());
        let speech = store.speech_provider().unwrap().unwrap();
        assert_eq!(
            speech.protocol,
            Some(ark_contract::SpeechProtocol::ChatAudioUrl)
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }
}
