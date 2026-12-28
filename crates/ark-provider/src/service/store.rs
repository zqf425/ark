//! `ProviderStore`: the single mutation point for the provider table (§7.2).
//!
//! Reads clone a small immutable snapshot out of the mutex, so a caller that
//! mutates and then reads in the same breath always sees the new state: there is
//! no cached client, no versioned copy, and no deferred flush to go stale.
//!
//! Writes follow one order — validate, persist, then swap the in-memory snapshot.
//! A failed write therefore leaves memory and disk both untouched, and a
//! successful one leaves them identical.
//!
//! `list()` projects through [`ProvidersDocument::view_of`] and is always
//! redacted. The explicit [`ProviderStore::get`] returns the full stored entry,
//! including its api key, only for the settings edit form; `resolve()` hands the
//! key to `ark-llm` in-process. Neither exit is logged.

mod migration;
mod speech;

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use ark_common::{ArkError, Result};
use ark_contract::{
    ProviderEntry, ProviderListResponse, ProviderModelCatalogConnection,
    ProviderModelCatalogRequest, ProviderModelCatalogResponse, ProviderTestRequest,
    ProviderTestResponse,
};
use ark_llm::{ModelCatalogClient, ProviderConfig, DEFAULT_CONTEXT_WINDOW_TOKENS};
use tracing::warn;

use ark_contract::ProviderContextWindow;

use crate::config::providers_path;
use crate::domain::speech::{has_chat_model, in_chat_inventory, is_speech_only};
use crate::domain::validate::normalize_edit;
use crate::domain::{
    context_window_for_model, normalize_entry, resolve_from_document, validate_base_url,
    validate_endpoint_format, ProvidersDocument as Document,
};
use crate::service::entry_config::config_from_entry;
use crate::service::persist::{load_document, write_document, DocumentLoad};
use crate::service::probe;

/// The provider routing table: CRUD, validation, masking and connectivity probe.
///
/// # Secret storage
///
/// `api_key` is persisted in `providers.json` next to the rest of the entry, with
/// the same file permissions as ordinary configuration. This is a deliberate v1
/// simplification; the follow-up is to move the secret into the OS keyring
/// (Windows Credential Manager / macOS Keychain) and keep only a reference in the
/// table. Until then, the store must not be handed a path inside a shared or
/// world-readable directory.
pub struct ProviderStore {
    path: PathBuf,
    /// Snapshot of the persisted document. Swapped wholesale after a write.
    inner: Mutex<Document>,
    /// One reusable client for explicit model-discovery actions.
    catalog: ModelCatalogClient,
}

impl std::fmt::Debug for ProviderStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderStore")
            .field("path", &self.path)
            .field("providers", &self.lock().providers.len())
            .finish_non_exhaustive()
    }
}

impl ProviderStore {
    /// Open an offline ProviderStore at a PathBuf data directory. Local CRUD
    /// and resolution work normally. Network discovery and probes require
    /// an injected transport through Self::with_catalog_client.
    ///
    /// A missing file is an empty table. A corrupt file is also treated as empty,
    /// but warns loudly: refusing to start would lock the user out of the very
    /// dialog needed to fix it.
    pub fn new(data_dir: PathBuf) -> Self {
        Self::with_catalog_client(data_dir, ModelCatalogClient::default())
    }

    /// Open the table with an injected model-catalog client.
    ///
    /// Parameter: `data_dir` owns the provider document; `catalog` carries the
    /// process HTTP pool and transport policy. Returns the initialized store.
    pub fn with_catalog_client(data_dir: PathBuf, catalog: ModelCatalogClient) -> Self {
        let path = providers_path(&data_dir);
        let document = match load_document(&path) {
            DocumentLoad::Loaded(mut document) => {
                migration::migrate_on_open(&path, &mut document);
                document
            }
            DocumentLoad::Missing => Document::default(),
            DocumentLoad::Unusable(reason) => {
                warn!(path = %path.display(), %reason, "provider table is unreadable");
                Document::default()
            }
        };
        Self {
            path,
            inner: Mutex::new(document),
            catalog,
        }
    }

    /// Path of the backing file.
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    fn lock(&self) -> MutexGuard<'_, Document> {
        // A poisoned lock only means another thread panicked mid-mutation; the
        // snapshot is still a consistent value, so recover it.
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Redacted list view of the *default* provider's limits. Never contains
    /// a plaintext key. Projection rules live in `list_from_document`.
    pub fn list(&self) -> ProviderListResponse {
        list_from_document(&self.lock())
    }

    /// Context limits of one *effective model* (the session meter's numbers).
    ///
    /// Session compaction follows `resolve_for_model` — an override reads its
    /// own inventory row — so the renderer must ask with the same
    /// `(provider, model)` pair instead of dividing by the default entry's
    /// window. `None` only when the provider does not resolve to a usable
    /// config at all; a model without any declared window reports the same 256K
    /// default the runtime compacts against, never `None`.
    pub fn context_window_for(
        &self,
        id: Option<&str>,
        model: Option<&str>,
    ) -> Option<ProviderContextWindow> {
        let document = self.lock();
        let (target, pinned) = resolve_from_document(&document, id)?;
        let config = config_from_entry(target)?;
        let effective = model
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .or(pinned)
            .unwrap_or_else(|| config.model.clone());
        if is_speech_only(target, &effective) {
            return None;
        }
        // Same selection as `resolve_for_model`: the stored model reads the
        // entry-level field (whose `effective_context_window` already includes
        // the 256K default), any other model reads its inventory row and falls
        // back to the shared default when that row declares none.
        let window = if effective == config.model {
            config.effective_context_window()
        } else {
            context_window_for_model(target, &effective).unwrap_or(DEFAULT_CONTEXT_WINDOW_TOKENS)
        };
        Some(ProviderContextWindow {
            model: effective,
            context_window_tokens: Some(window),
            compaction_threshold_tokens: Some(ark_common::compaction_threshold(
                window,
                u64::from(config.max_tokens.unwrap_or(0)),
            )),
        })
    }

    /// Full entry for the settings edit form, including the stored api key.
    ///
    /// This is intentionally separate from `list()`: the table, capabilities
    /// and diagnostics must stay redacted, while editing a saved provider must
    /// not silently present an empty key.
    pub fn get(&self, id: &str) -> Result<ProviderEntry> {
        let id = id.trim();
        if id.is_empty() {
            return Err(ArkError::validation("provider id is required"));
        }
        self.lock()
            .get(id)
            .cloned()
            .ok_or_else(|| ArkError::not_found(format!("provider `{id}` does not exist")))
    }

    /// Add or replace a provider. Returns the updated list.
    ///
    /// `make_default` promotes the entry to the default in the same write, so a
    /// first-time setup is one round trip instead of two.
    pub fn upsert(&self, entry: ProviderEntry, make_default: bool) -> Result<ProviderListResponse> {
        let document = if entry.speech_models.is_some() || entry.speech_protocol.is_some() {
            self.speech_snapshot()?
        } else {
            self.lock()
        };
        let previous = document.get(entry.id.trim());
        let entry = keep_omitted_edit_fields(normalize_edit(entry, previous)?, previous);
        if make_default && !has_chat_model(&entry) {
            return Err(ArkError::validation(
                "a speech-only provider cannot be the default chat provider",
            ));
        }
        let mut next = document.clone();
        if next.default_provider_id.as_deref() == Some(entry.id.as_str()) {
            if !has_chat_model(&entry) {
                next.default_provider_id = None;
                next.default_model = None;
            } else if next
                .default_model
                .as_deref()
                .is_some_and(|id| !in_chat_inventory(&entry, id))
            {
                next.default_model = None;
            }
        }
        next.put(entry.clone());
        if make_default {
            // Enabling and promoting in one call is the settings dialog's
            // "add provider" path; a disabled entry is never made default.
            // A pinned default model belongs to the previous provider, so a
            // real switch clears it; re-saving the same default keeps it.
            if entry.enabled {
                let switches = next.default_provider_id.as_deref() != Some(entry.id.as_str());
                next.default_provider_id = Some(entry.id);
                if switches {
                    next.default_model = None;
                }
            }
        }
        self.commit(document, next)
    }

    /// Remove a provider. Deleting the default clears the default.
    pub fn delete(&self, id: &str) -> Result<ProviderListResponse> {
        let id = id.trim();
        if id.is_empty() {
            return Err(ArkError::validation("provider id is required"));
        }
        let document = self.lock();
        if !document.contains(id) {
            return Err(ArkError::not_found(format!(
                "provider `{id}` does not exist"
            )));
        }
        let mut next = document.clone();
        next.remove(id);
        if next.default_provider_id.as_deref() == Some(id) {
            next.default_provider_id = None;
            next.default_model = None;
        }
        self.commit(document, next)
    }

    /// Name the default provider, optionally pinning one of its models.
    ///
    /// `model` must be the entry's stored model or an inventory row id: the
    /// pinned default is only ever an override of what that provider serves,
    /// never a free-form id. `None` (or blank) pins the provider alone and
    /// clears any previous pin so the entry's stored `model` applies again.
    pub fn set_default(&self, id: &str, model: Option<&str>) -> Result<ProviderListResponse> {
        let id = id.trim();
        if id.is_empty() {
            return Err(ArkError::validation("provider id is required"));
        }
        let document = self.lock();
        let Some(entry) = document.get(id) else {
            return Err(ArkError::not_found(format!(
                "provider `{id}` does not exist"
            )));
        };
        if !entry.enabled {
            return Err(ArkError::validation(format!(
                "provider `{id}` is disabled; enable it before making it the default"
            )));
        }
        if !has_chat_model(entry) {
            return Err(ArkError::validation(
                "a speech-only provider cannot be the default chat provider",
            ));
        }
        let model = model.map(str::trim).filter(|value| !value.is_empty());
        if let Some(model) = model {
            if !in_chat_inventory(entry, model) {
                return Err(ArkError::validation(format!(
                    "provider `{id}` does not serve model `{model}`; import it into the inventory first"
                )));
            }
        }
        let mut next = document.clone();
        next.default_provider_id = Some(id.to_string());
        next.default_model = model.map(str::to_string);
        self.commit(document, next)
    }

    /// Return whether an optional provider ID resolves to a usable endpoint.
    pub fn endpoint_available(&self, id: Option<&str>) -> bool {
        resolve_from_document(&self.lock(), id)
            .is_some_and(|(entry, _)| super::entry_config::usable(entry))
    }

    /// Resolve a provider into client configuration.
    ///
    /// `None` selects the default. The result is `None` when nothing is
    /// configured, when the named provider does not exist, or when the entry is
    /// disabled / has no key: an unusable provider must not become a client with
    /// an empty credential.
    ///
    /// When the default resolves, a pinned default model (see `set_default`)
    /// replaces the entry's stored `model`, and the context window follows the
    /// inventory row recorded for that model.
    pub fn resolve(&self, id: Option<&str>) -> Option<ProviderConfig> {
        self.resolve_turn(id, None).ok().map(|(config, _)| config)
    }

    /// Whether the resolved provider's model explicitly declared vision support.
    ///
    /// Same selection rules as [`Self::resolve`], but reads the catalog-reported
    /// `supports_vision` flag. Metadata belongs to the model id, never to the
    /// provider entry: the effective model — a thread override, or the pinned
    /// default model when the default provider resolves — reads the entry-level
    /// flag when it matches the stored model, an inventory row's flag when one
    /// exists, and is unknown otherwise. `None` (unknown) must be treated as
    /// "not declared": image parts are only sent on an explicit positive, never
    /// inherited from another model or guessed from the model name.
    pub fn resolve_vision(&self, id: Option<&str>, model: Option<&str>) -> Option<bool> {
        let document = self.lock();
        let (target, pinned) = resolve_from_document(&document, id)?;
        let model = model
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .or(pinned.as_deref())
            .unwrap_or(&target.model);
        vision_for_model(target, model)
    }

    /// Capture connection, window and vision for the same effective model.
    /// An optional provider id and model yield ProviderConfig and its optional vision flag.
    pub fn resolve_turn(
        &self,
        id: Option<&str>,
        model: Option<String>,
    ) -> Result<(ProviderConfig, Option<bool>)> {
        let document = self.lock();
        let trimmed = id.map(str::trim).filter(|value| !value.is_empty());
        let (target, pinned) = resolve_from_document(&document, id)
            .ok_or_else(|| unavailable_provider_error(trimmed))?;
        let mut config =
            config_from_entry(target).ok_or_else(|| unavailable_provider_error(trimmed))?;
        let explicit = model
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if let Some(name) = explicit {
            validate_served_model(target, name)?;
        }
        if let Some(name) = explicit.or(pinned.as_deref()) {
            config.model = name.to_owned();
            config.context_window_tokens = context_window_for_model(target, name);
        }
        let vision = vision_for_model(target, &config.model);
        Ok((config, vision))
    }

    /// Resolve a provider for a turn that may override the model.
    ///
    /// Selection rules match [`Self::resolve`]; the override only replaces the
    /// model, and the context window follows the inventory entry recorded for
    /// that model. An override without an inventory entry clears the window —
    /// the stored limit belongs to the stored model id, and compacting against
    /// another model's limit would corrupt the threshold.
    ///
    /// A served-model check guards the override: when the entry carries a
    /// model inventory, an override that is neither the stored `model` nor an
    /// inventory row is rejected here with a model-listing diagnostic, so a
    /// mismatched `model`/`provider_id` pair fails at dispatch time with an
    /// actionable error instead of at the provider with an opaque upstream
    /// 404 (review: a child delegate passed workbuddy's
    /// `global:deepseek-v4.1-flash` to the brgroup provider). Entries without
    /// an inventory stay permissive: the store cannot distinguish "no
    /// directory was ever imported" from "model absent".
    pub fn resolve_for_model(
        &self,
        id: Option<&str>,
        model: Option<String>,
    ) -> Result<ProviderConfig> {
        self.resolve_turn(id, model).map(|(config, _)| config)
    }

    /// Probe connectivity with one minimal request.
    ///
    /// `request.entry` wins so the settings dialog can test a draft before it is
    /// saved; `request.provider_id` then falls back to the stored table.
    pub async fn test(&self, request: ProviderTestRequest) -> ProviderTestResponse {
        let entry = match self.entry_for_probe(request) {
            Ok(entry) => entry,
            Err(response) => return response,
        };
        match validate_for_probe(&entry) {
            Ok(()) => {}
            Err(message) => return probe::unusable(message, None),
        }
        match config_from_entry(&entry) {
            Some(config) => probe::probe(config, &self.catalog).await,
            None => probe::unusable(
                format!(
                    "provider `{}` cannot be used: it is disabled or has no api key",
                    entry.id
                ),
                None,
            ),
        }
    }

    /// List models exposed by a saved provider or an unsaved settings draft.
    ///
    /// Parameter: `request` identifies a persisted provider or supplies the
    /// connection values currently in the form. Returns a normalized catalog or
    /// a structured validation/transport error.
    ///
    /// Catalog metadata is never persisted by this method: the caller must
    /// explicitly choose a returned model and save the provider entry. That
    /// prevents a transient remote catalog response from silently changing a
    /// running configuration.
    pub async fn models(
        &self,
        request: ProviderModelCatalogRequest,
    ) -> Result<ProviderModelCatalogResponse> {
        let config = self.config_for_catalog(request)?;
        self.catalog.list(&config).await
    }

    /// Resolve the catalog connection without requiring a model id.
    fn config_for_catalog(&self, request: ProviderModelCatalogRequest) -> Result<ProviderConfig> {
        let id = request
            .provider_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let stored =
            match id {
                Some(id) => self.lock().get(id).cloned().ok_or_else(|| {
                    ArkError::not_found(format!("provider `{id}` does not exist"))
                })?,
                None => ProviderEntry::new("catalog-draft", "catalog"),
            };
        match request.connection {
            None if id.is_some() => catalog_config_from_connection(
                ProviderModelCatalogConnection {
                    base_url: stored.base_url.clone(),
                    api_key: None,
                    endpoint_format: stored.endpoint_format.clone(),
                    headers: Default::default(),
                },
                &stored,
            ),
            None => Err(ArkError::validation(
                "send a saved provider_id or a draft catalog connection",
            )),
            Some(connection) => catalog_config_from_connection(connection, &stored),
        }
    }

    /// Pick the entry to probe, reusing a stored key for a draft that omits it.
    fn entry_for_probe(
        &self,
        request: ProviderTestRequest,
    ) -> std::result::Result<ProviderEntry, ProviderTestResponse> {
        if let Some(draft) = request.entry {
            let normalized = normalize_entry(draft).map_err(|error| {
                probe::unusable(
                    format!("cannot test this configuration: {}", error.message),
                    None,
                )
            })?;
            if normalized.api_key.is_some() {
                return Ok(normalized);
            }
            let stored_key = self
                .lock()
                .get(&normalized.id)
                .and_then(|stored| stored.api_key.clone());
            let mut with_key = normalized;
            with_key.api_key = stored_key;
            return Ok(with_key);
        }
        let Some(id) = request
            .provider_id
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
        else {
            return Err(probe::unusable(
                "nothing to test: send a provider entry or a provider id",
                None,
            ));
        };
        let document = self.lock();
        match document.get(&id) {
            Some(entry) => Ok(entry.clone()),
            None => Err(probe::unusable(
                format!("provider `{id}` does not exist"),
                None,
            )),
        }
    }

    /// Persist `next`, then publish it as the current snapshot.
    fn commit(
        &self,
        mut guard: MutexGuard<'_, Document>,
        mut next: Document,
    ) -> Result<ProviderListResponse> {
        if next.effective_speech_selection().is_none() {
            next.default_speech_model = None;
        }
        write_document(&self.path, &next)?;
        *guard = next;
        // Mutation replies are the same projection as `GET /providers`. The
        // settings picker folds this body straight into state, so dropping
        // `default_model` here would make the UI fall back to the entry's
        // stored model even though the pin was just written.
        Ok(list_from_document(&guard))
    }
}

/// Redacted list projection shared by `list()` and every mutation `commit()`.
///
/// `compaction_threshold_tokens` reports the threshold the runtime derives
/// for the effective provider: 80% of that provider's context window minus
/// its reserved output. `context_window_tokens` reports the window the
/// threshold divides: the pinned default model's inventory window when a
/// pin is valid, else the entry-level declared window, else the 256K
/// default (`ark_llm::DEFAULT_CONTEXT_WINDOW_TOKENS`). The selection
/// mirrors [`ProviderStore::resolve`], so the meter and the first turn always
/// divide by the same number. `None` only when no provider resolves at all —
/// the renderer then hides the context meter instead of guessing a denominator.
fn list_from_document(document: &Document) -> ProviderListResponse {
    let providers = document.views();
    let default_provider_id = document.effective_default().map(str::to_string);
    let default_model = document.effective_default_model();
    // The process binds to the default entry through `resolve(None)`, so the
    // active id is exactly the default that can actually serve a request. A
    // pinned default model replaces the stored model and reads its own
    // inventory window, exactly like `resolve` — metadata belongs to the
    // model id, never to the entry that happens to be default.
    let resolved = document
        .effective_default()
        .and_then(|id| document.get(id))
        .and_then(config_from_entry)
        .map(|mut config| {
            if let Some(model) = default_model.as_deref() {
                if let Some(window) = context_window_for_model(
                    document
                        .get(config.provider_id.as_str())
                        .expect("entry checked above"),
                    model,
                ) {
                    config.context_window_tokens = Some(window);
                }
            }
            config
        });
    let active_provider_id = resolved.as_ref().map(|config| config.provider_id.clone());
    let threshold = resolved
        .as_ref()
        .and_then(ProviderConfig::compaction_threshold);
    let window = resolved
        .as_ref()
        .map(|config| config.effective_context_window());
    ProviderListResponse {
        providers,
        default_provider_id,
        default_model,
        default_speech_model: document.effective_speech_selection().cloned(),
        active_provider_id,
        compaction_threshold_tokens: threshold,
        context_window_tokens: window,
    }
}

fn vision_for_model(target: &ProviderEntry, model: &str) -> Option<bool> {
    if model == target.model {
        return target.supports_vision;
    }
    target
        .models
        .iter()
        .flatten()
        .find(|item| item.id == model)?
        .supports_vision
}

fn unavailable_provider_error(id: Option<&str>) -> ArkError {
    match id {
        Some(id) => ArkError::validation(format!("provider is unavailable: {id:?}")),
        // Child runs use NotFound to fall through to the parent's model.
        None => ArkError::not_found("no usable default provider is configured"),
    }
}

fn validate_served_model(entry: &ProviderEntry, model: &str) -> Result<()> {
    if is_speech_only(entry, model) {
        return Err(ArkError::validation(
            "a transcription-only model cannot serve chat requests",
        ));
    }
    let Some(served) = entry.models.as_deref() else {
        return Ok(());
    };
    if served.is_empty()
        || model == entry.model.trim()
        || served.iter().any(|item| item.id == model)
    {
        return Ok(());
    }
    let stored = entry.model.trim();
    let mut listed = vec![stored];
    for item in served {
        if !listed.contains(&item.id.as_str()) {
            listed.push(&item.id);
        }
    }
    let listed = listed.join(", ");
    Err(ArkError::validation(format!(
        "provider `{}` does not serve model `{model}`; served models: {listed}",
        entry.id
    )))
}

/// Build a catalog-only config from a draft, preserving write-only values from
/// the stored entry when the edit form left them blank.
fn catalog_config_from_connection(
    connection: ProviderModelCatalogConnection,
    stored: &ProviderEntry,
) -> Result<ProviderConfig> {
    let base_url = validate_base_url(&connection.base_url)?;
    let endpoint_format = validate_endpoint_format(&connection.endpoint_format)?;
    let api_key = connection
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .or_else(|| stored.api_key.clone())
        .ok_or_else(|| ArkError::validation("api_key is required before querying models"))?;
    let headers = if connection.headers.is_empty() {
        stored.headers.clone()
    } else {
        connection.headers
    };
    let mut config = ProviderConfig::new(&stored.id, "catalog")
        .with_base_url(base_url)
        .with_api_key(api_key)
        .with_format(endpoint_format)
        .with_headers(headers);
    config.context_window_tokens = None;
    Ok(config)
}

/// The current settings form does not receive secret or advanced values back
/// from the redacted list response. Empty/absent values therefore mean "not
/// edited", not "erase the persisted value". A later explicit patch shape
/// will carry a separate clear operation instead of making absence ambiguous.
fn keep_omitted_edit_fields(
    mut candidate: ProviderEntry,
    previous: Option<&ProviderEntry>,
) -> ProviderEntry {
    let Some(previous) = previous else {
        return candidate;
    };
    if candidate.api_key.is_none() {
        candidate.api_key = previous.api_key.clone();
    }
    if candidate.headers.is_empty() {
        candidate.headers = previous.headers.clone();
    }
    if candidate.max_tokens.is_none() {
        candidate.max_tokens = previous.max_tokens;
    }
    if candidate.temperature.is_none() {
        candidate.temperature = previous.temperature;
    }
    // When the first row is removed, only the promoted model's own metadata applies.
    if has_chat_model(&candidate) {
        candidate.context_window_tokens = candidate
            .context_window_tokens
            .or_else(|| context_window_for_model(previous, &candidate.model));
        candidate.supports_vision = candidate
            .supports_vision
            .or_else(|| vision_for_model(previous, &candidate.model));
    }
    candidate
}

/// Reject a probe target early, with a message an operator can act on.
fn validate_for_probe(entry: &ProviderEntry) -> std::result::Result<(), String> {
    validate_endpoint_format(&entry.endpoint_format).map_err(|error| error.message)?;
    if entry.api_key.as_deref().unwrap_or("").trim().is_empty() {
        return Err(format!(
            "provider `{}` has no api key; save or enter one before testing",
            entry.id
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    mod speech;

    // The suite lives in its own file (AGENTS §4 file-size limit); declared as
    // a descendant so the suite still sees this module through `super::*`.
    // `#[path]` resolves against the module's directory (`src/service/store/`).
    #[path = "store_tests.rs"]
    mod store_tests;
    mod transport;
}
