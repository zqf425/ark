//! Base platform contracts: providers, skills, workspace, MCP servers.
//!
//! These four are *platform* concerns, not plugin concerns (design 7.5.4). The
//! shapes here are the wire shapes the GUI and the runtime agree on, so they
//! live in the contract crate next to `RuntimeEvent` rather than inside the
//! service crates that happen to implement them.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::capability::Capability;

// ---------------------------------------------------------------------------
// Long-term memory
// ---------------------------------------------------------------------------

/// A user-maintained fact or preference reusable across sessions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct MemoryEntry {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// `POST /v1/memory`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct CreateMemoryRequest {
    pub text: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub source: Option<String>,
}

/// `PATCH /v1/memory/{id}`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct UpdateMemoryRequest {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    /// Double option so one wire shape carries three intents: key omitted =
    /// leave `source` untouched, explicit `null` = clear it, a string = set it.
    /// A plain `Option` could never express "clear", which left a stored
    /// source unremovable through the API.
    ///
    /// The custom deserializer is required, not cosmetic: serde's derived
    /// `Option` handling collapses an explicit JSON `null` into the outer
    /// `None` ("untouched") even for `Option<Option<T>>`, so without it the
    /// clear intent silently disappears at the HTTP boundary.
    ///
    /// This asymmetry is deserialize-only: serialization still writes `None`
    /// and `Some(None)` identically as `null`, so a serialized form of this
    /// struct must never be fed back through the API — an "untouched" would
    /// silently upgrade to "clear". It is a request DTO, not a round-trip
    /// payload.
    #[serde(default, deserialize_with = "source_update::deserialize")]
    pub source: Option<Option<String>>,
}

/// Three-state deserialization for `source` (see [`UpdateMemoryRequest`]).
///
/// `deserialize_option` distinguishes the two cases the derived impl cannot:
/// `null` reaches `visit_none` (clear) while a present value reaches
/// `visit_some` (set); a missing key never reaches the deserializer at all
/// (`#[serde(default)]` yields "untouched").
mod source_update {
    use serde::{Deserialize, Deserializer};

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct SourceUpdateVisitor;

        impl<'de> serde::de::Visitor<'de> for SourceUpdateVisitor {
            type Value = Option<Option<String>>;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a string, null, or an omitted key")
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(Some(None))
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(Some(None))
            }

            fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
            where
                D: Deserializer<'de>,
            {
                String::deserialize(deserializer).map(|value| Some(Some(value)))
            }
        }

        deserializer.deserialize_option(SourceUpdateVisitor)
    }
}

#[cfg(test)]
mod source_update_tests {
    use super::*;

    /// Regression: the derived `Option` handling collapsed an explicit `null`
    /// into "untouched", so the clear intent never survived the HTTP boundary.
    /// This test pins the wire layer, not the store layer.
    #[test]
    fn update_source_deserializes_the_three_wire_intents() {
        let untouched: UpdateMemoryRequest = serde_json::from_str("{}").expect("empty body");
        assert_eq!(untouched.source, None);

        let cleared: UpdateMemoryRequest =
            serde_json::from_str(r#"{"source": null}"#).expect("null");
        assert_eq!(cleared.source, Some(None));

        let set: UpdateMemoryRequest =
            serde_json::from_str(r#"{"source": "web"}"#).expect("string");
        assert_eq!(set.source, Some(Some("web".to_string())));
    }

    #[test]
    fn serialization_collapses_untouched_and_cleared_to_null() {
        // Deliberate asymmetry with deserialization: the wire only needs to
        // carry intents *into* the runtime, and `null` on output covers both
        // "untouched" and "clear". Documented on `source` — this struct must
        // not be round-tripped, or an untouched field silently clears.
        let request = UpdateMemoryRequest {
            source: Some(None),
            ..UpdateMemoryRequest::default()
        };
        let json = serde_json::to_string(&request).expect("serializable");
        assert_eq!(json, r#"{"text":null,"tags":null,"source":null}"#);
    }
}

/// `GET /v1/memory`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct MemoryListResponse {
    pub entries: Vec<MemoryEntry>,
}

/// `GET /v1/memory/diagnostics`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct MemoryDiagnosticsResponse {
    pub storage_path: String,
    #[ts(as = "f64")]
    pub entry_count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_written_at: Option<DateTime<Utc>>,
}

// ---------------------------------------------------------------------------
// Model providers
// ---------------------------------------------------------------------------

/// Provider preference. Only the resolved wire format reaches the desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum SpeechProtocol {
    Auto,
    AudioTranscriptions,
    ChatAudioUrl,
    ChatInputAudio,
}

/// Reference to a provider's transcription model. No URL or credentials are copied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct SpeechModelSelection {
    pub provider_id: String,
    pub model: String,
}

/// Desktop-only transcription settings returned by the protected speech endpoint.
/// Never included in provider lists, model resolution or MCP discovery.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
pub struct SpeechProvider {
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
    /// Omitted by legacy runtimes and standalone settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub protocol: Option<SpeechProtocol>,
    /// Authentication only. Do not include these values in diagnostics or provider lists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub headers: Option<BTreeMap<String, String>>,
}

impl std::fmt::Debug for SpeechProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpeechProvider")
            .field("has_api_key", &self.api_key.is_some())
            .finish_non_exhaustive()
    }
}

/// One configured model provider.
///
/// `api_key` is an input on the upsert path. The list read path goes through
/// [`ProviderView`], which reports `has_api_key` and a masked hint instead of
/// the secret; `GET /v1/runtime/providers/{id}` is the explicit edit read that
/// returns this full entry, including the stored key, to the settings form only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ProviderEntry {
    /// Stable id, e.g. `deepseek` or `qwen-local`.
    pub id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: Option<String>,
    /// `openai_chat` | `openai_responses` | `anthropic_messages`.
    #[serde(default)]
    pub endpoint_format: String,
    #[serde(default)]
    pub model: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub temperature: Option<f32>,
    /// Total tokens accepted by the selected model, when the provider catalog
    /// reported it. `None` means the provider did not publish this capability.
    #[serde(default)]
    #[ts(as = "Option<f64>")]
    pub context_window_tokens: Option<u64>,
    /// Whether the selected model accepts image input. `None` means unknown,
    /// not false: generic model-list endpoints often do not publish modalities.
    #[serde(default)]
    pub supports_vision: Option<bool>,
    /// Model inventory imported from the provider catalog (or pasted in), one
    /// entry per model. `model` remains the default a turn uses when the
    /// thread does not override it; the inventory is what the session model
    /// picker offers, and each entry carries the context window / vision
    /// metadata the operator or the catalog explicitly recorded for that
    /// model. Normalized on save: trimmed, deduplicated (case-sensitive —
    /// model ids are case-sensitive upstream), `model` itself removed.
    ///
    /// `Option`, not `Vec`: an omitted key means "keep the stored inventory"
    /// (the MCP `provider_upsert` tool and other partial-edit clients never
    /// send it), while an explicit empty list means "clear it". A plain `Vec`
    /// could not tell the two apart and would let an unrelated label edit
    /// silently wipe an imported inventory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<ProviderModelInventoryItem>>,
    /// Dictation candidates. IDs absent from the chat inventory are transcription-only.
    /// Omit to preserve the stored list or pass an empty array to clear it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speech_models: Option<Vec<String>>,
    /// Optional transcription format. Omit to preserve an existing preference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speech_protocol: Option<SpeechProtocol>,
    /// Chat model IDs explicitly marked as video-capable. Omit to retain
    /// declarations for remaining chat models or pass an empty array to clear.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_models: Option<Vec<String>>,
}

/// One entry of a provider's imported model inventory.
///
/// The id is the wire model id; the metadata fields are what the operator or
/// the catalog explicitly recorded for *this* model, so a thread override can
/// compact against the right context window and gate images on the right
/// modality flag. `None` means unknown, never inferred from the name.
///
/// Deserialization also accepts a bare string: inventories persisted before
/// per-model metadata (and partial-edit clients that still send
/// `["id", …]`) keep loading unchanged and simply read as unknown metadata.
#[derive(Debug, Clone, PartialEq, Serialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ProviderModelInventoryItem {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<f64>")]
    pub context_window_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_vision: Option<bool>,
}

impl<'de> Deserialize<'de> for ProviderModelInventoryItem {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Id(String),
            Full {
                id: String,
                #[serde(default)]
                context_window_tokens: Option<u64>,
                #[serde(default)]
                supports_vision: Option<bool>,
            },
        }
        match Raw::deserialize(deserializer)? {
            Raw::Id(id) => Ok(Self {
                id,
                context_window_tokens: None,
                supports_vision: None,
            }),
            Raw::Full {
                id,
                context_window_tokens,
                supports_vision,
            } => Ok(Self {
                id,
                context_window_tokens,
                supports_vision,
            }),
        }
    }
}

fn default_true() -> bool {
    true
}

impl ProviderEntry {
    /// Ceiling on the imported model inventory. A catalog can list hundreds of
    /// ids; without a cap the provider table, every list response and the
    /// session model picker all grow without bound.
    pub const MODELS_MAX: usize = 64;

    pub fn new(id: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: None,
            base_url: String::new(),
            api_key: None,
            endpoint_format: String::new(),
            model: model.into(),
            enabled: true,
            headers: BTreeMap::new(),
            max_tokens: None,
            temperature: None,
            context_window_tokens: None,
            supports_vision: None,
            models: None,
            speech_models: None,
            speech_protocol: None,
            video_models: None,
        }
    }
}

/// Redacted provider as returned by `GET /v1/runtime/providers`.
///
/// The edit form reads a full [`ProviderEntry`] from
/// `GET /v1/runtime/providers/{id}`; this list view stays redacted so a secret
/// never rides along with the table, capabilities or diagnostics responses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ProviderView {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub base_url: String,
    pub endpoint_format: String,
    pub model: String,
    pub enabled: bool,
    pub is_default: bool,
    pub has_api_key: bool,
    /// First and last four characters only, e.g. `sk-a...cdef`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key_hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<f64>")]
    pub context_window_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_vision: Option<bool>,
    /// Redacted inventory mirror of [`ProviderEntry::models`].
    #[serde(default)]
    pub models: Vec<ProviderModelInventoryItem>,
    /// Dictation candidates, including chat models that also transcribe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speech_models: Option<Vec<String>>,
    /// Chat model IDs declared to support video.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_models: Option<Vec<String>>,
}

/// `GET /v1/runtime/model-providers`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ProviderListResponse {
    pub providers: Vec<ProviderView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_provider_id: Option<String>,
    /// Model pinned for the default provider. `None` means "serve the
    /// provider's stored `model`": the default is keyed by provider id and the
    /// model only overrides what a turn resolves from that provider.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// Absent means system dictation. Selection is independent of the chat default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_speech_model: Option<SpeechModelSelection>,
    /// Provider id the running process is actually bound to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_provider_id: Option<String>,
    /// Compaction threshold the runtime derives for the *effective* provider:
    /// 80% of that provider's configured context window, reserving the
    /// entry's `max_tokens` for output. A provider that declares no window
    /// derives from the 256K default window; `None` only when no provider
    /// resolves at all — the renderer then hides the context meter.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<f64>")]
    pub compaction_threshold_tokens: Option<u64>,
    /// Context window the *effective* provider compacts against: the declared
    /// window, or the 256K default when none was published. Shown as the
    /// meter's denominator next to [`Self::compaction_threshold_tokens`], so
    /// the UI can present the raw window and the compaction line separately.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<f64>")]
    pub context_window_tokens: Option<u64>,
}

/// `GET /v1/runtime/providers/context-window`.
///
/// The context limits of one *effective model*: the session meter divides by
/// these numbers, so they must come from the same selection the turn's
/// compaction uses (an override's inventory row, the pinned default model's
/// row, else the entry-level window), never from a hand-merged default.
/// `context_window_tokens` is the declared window or the shared 256K default;
/// `compaction_threshold_tokens` is the 80% compaction point with the entry's
/// output reserve applied.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ProviderContextWindow {
    /// The model id the window belongs to (override, pinned or stored).
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<f64>")]
    pub context_window_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<f64>")]
    pub compaction_threshold_tokens: Option<u64>,
}

/// `POST /v1/runtime/model-providers/test`.
///
/// Either reference a saved provider by id, or test an unsaved draft. Testing a
/// draft is what lets the settings dialog validate before saving.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ProviderTestRequest {
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub entry: Option<ProviderEntry>,
}

/// Result of one connectivity probe.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ProviderTestResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[ts(as = "f64")]
    pub latency_ms: u64,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_url: Option<String>,
}

/// Connection fields required to query a provider's model catalog.
///
/// This intentionally excludes a model id: discovery happens before the user
/// picks one. Secret fields are write-only and are never echoed in a response.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ProviderModelCatalogConnection {
    pub base_url: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub endpoint_format: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

/// `POST /v1/runtime/providers/models`.
///
/// A saved `provider_id` reuses the stored secret. A draft connection lets the
/// settings form discover models before it persists a provider. When both are
/// supplied, blank draft secrets mean "reuse the saved value", matching normal
/// provider edit semantics.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ProviderModelCatalogRequest {
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub connection: Option<ProviderModelCatalogConnection>,
}

/// One model supplied by a provider catalog.
///
/// Metadata is only populated when the remote response explicitly includes it;
/// ark never infers a context window or vision support from a model name.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ProviderModelSummary {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<f64>")]
    pub context_window_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_vision: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
}

/// Successful model-catalog response, bounded and sorted by stable model id.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ProviderModelCatalogResponse {
    pub models: Vec<ProviderModelSummary>,
}

// ---------------------------------------------------------------------------
// Skills
// ---------------------------------------------------------------------------

/// `triggers` block of a `SKILL.md` front matter.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct SkillTriggers {
    #[serde(default)]
    pub commands: Vec<String>,
    #[serde(default)]
    pub prompt_patterns: Vec<String>,
    #[serde(default)]
    pub file_types: Vec<String>,
}

/// Parsed skill manifest (design appendix: skill runtime).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct SkillManifest {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub version: String,
    #[serde(default = "default_entry")]
    pub entry: String,
    #[serde(default)]
    pub triggers: SkillTriggers,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    #[serde(default)]
    pub assets: Vec<String>,
    #[serde(default)]
    pub priority: i32,
}

fn default_entry() -> String {
    "SKILL.md".to_string()
}

/// Where a skill came from. A thread must not be able to discover another
/// thread's extras, so the origin travels with the summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
#[serde(rename_all = "snake_case")]
pub enum SkillSource {
    /// Runtime-wide root, visible to every thread.
    Base,
    /// Configured on one thread only.
    ThreadExtra,
}

/// One discovered skill, as listed to the GUI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct SkillSummary {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub version: String,
    pub root: String,
    pub entry_path: String,
    pub priority: i32,
    pub source: SkillSource,
    /// True when the directory had no manifest and was read as a bare SKILL.md.
    pub legacy: bool,
}

/// A recoverable per-root load failure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct SkillLoadWarning {
    pub root: String,
    pub message: String,
}

/// Runtime-wide skill diagnostics (`GET /v1/skills`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct SkillDiagnostics {
    pub enabled: bool,
    pub roots: Vec<String>,
    /// Configured spelling to resolved directory, for editing paths such as ~/work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_aliases: Option<BTreeMap<String, String>>,
    pub skills: Vec<SkillSummary>,
    pub validation_errors: Vec<SkillLoadWarning>,
}

/// Per-thread skill view (`GET /v1/threads/{id}/skills`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ThreadSkillsResponse {
    pub enabled: bool,
    pub base_roots: Vec<String>,
    pub extra_roots: Vec<String>,
    pub loaded_extra_roots: Vec<String>,
    pub base_skills: Vec<SkillSummary>,
    pub extra_skills: Vec<SkillSummary>,
    pub warnings: Vec<SkillLoadWarning>,
    pub base_validation_errors: Vec<SkillLoadWarning>,
}

/// Why a skill was activated for a turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct SkillActivation {
    pub skill_id: String,
    pub reason: String,
    pub score: i32,
}

/// What the turn actually gets from the skill runtime.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct SkillTurnResolution {
    pub active_skill_ids: Vec<String>,
    pub activations: Vec<SkillActivation>,
    pub instructions: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_tool_names: Option<Vec<String>>,
    pub injected_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub catalog: Option<String>,
}

// ---------------------------------------------------------------------------
// Workspace
// ---------------------------------------------------------------------------

/// `GET /v1/workspace/status?path=...`.
///
/// Field names match the existing runtime exactly, so the renderer keeps
/// working unchanged.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct WorkspaceStatus {
    pub path: String,
    pub exists: bool,
    pub is_git_repository: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_dirty: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<f64>")]
    pub file_change_count: Option<u64>,
    pub checked_at: DateTime<Utc>,
}

/// `POST /v1/workspace/validate` response: the directory exists and is the
/// normalized absolute path the caller should switch to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct WorkspaceValidateResponse {
    pub ok: bool,
    pub path: String,
}

// ---------------------------------------------------------------------------
// External MCP servers
// ---------------------------------------------------------------------------

/// How to reach an external MCP server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
#[serde(rename_all = "snake_case")]
pub enum McpTransportKind {
    Stdio,
    Sse,
    StreamableHttp,
}

impl McpTransportKind {
    pub fn as_str(self) -> &'static str {
        match self {
            McpTransportKind::Stdio => "stdio",
            McpTransportKind::Sse => "sse",
            McpTransportKind::StreamableHttp => "streamable_http",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "stdio" => Some(McpTransportKind::Stdio),
            "sse" => Some(McpTransportKind::Sse),
            "streamable_http" | "streamable-http" | "http" => {
                Some(McpTransportKind::StreamableHttp)
            }
            _ => None,
        }
    }
}

/// One configured external MCP server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct McpServerEntry {
    pub id: String,
    pub transport: McpTransportKind,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// `stdio`: executable to spawn.
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// `sse` / `streamable_http`: endpoint URL.
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Tools the user allows this server to contribute; empty means all.
    #[serde(default)]
    pub allow_tools: Vec<String>,
}

/// Server state as reported to the GUI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct McpServerView {
    pub id: String,
    pub transport: McpTransportKind,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default)]
    pub allow_tools: Vec<String>,
    /// Secret values are never returned; these flags only tell an editor that
    /// leaving its blank secret inputs untouched will preserve existing values.
    pub has_env: bool,
    pub has_headers: bool,
    pub connected: bool,
    #[ts(as = "f64")]
    pub tool_count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// `GET /v1/mcp/servers`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct McpServerListResponse {
    pub servers: Vec<McpServerView>,
}

/// Result of connecting to one server and listing its tools.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct McpServerTestResponse {
    pub ok: bool,
    pub tools: Vec<String>,
    #[ts(as = "f64")]
    pub latency_ms: u64,
    pub message: String,
}

// ---------------------------------------------------------------------------
// Plugin host
// ---------------------------------------------------------------------------

/// One loaded plugin as `GET /v1/runtime/plugins` reports it.
///
/// Contributions come from the buses that actually own them (`UiBus` pages and
/// panels, `McpBus` tools), so this view cannot claim a page or tool the
/// runtime does not serve.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct PluginEntry {
    pub id: String,
    pub version: String,
    /// `PluginKind` in its snake_case wire spelling.
    pub kind: String,
    #[serde(default)]
    pub capabilities: Vec<Capability>,
    #[serde(default)]
    pub pages: Vec<String>,
    #[serde(default)]
    pub panels: Vec<String>,
    /// Qualified tool names, `<plugin_id>.<tool>`.
    #[serde(default)]
    pub tools: Vec<String>,
    /// Hook points the manifest declares. Declared is not granted: the wire
    /// keeps the request so a user can see what a plugin asks for
    /// (requirements/plugin-hook-bus.md). Additive field: absent in older
    /// readers, which is why it defaults to empty.
    #[serde(default)]
    pub hook_points: Vec<String>,
    /// Present only when the plugin declares a `provision` section; carries
    /// the enable-flow state the settings UI renders
    /// (requirements/plugin-provisioning.md). Additive: absent for every
    /// plugin that does not opt in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provision: Option<PluginProvisionView>,
}

/// Provision lifecycle of one directory plugin that declares a `provision`
/// section (requirements/plugin-provisioning.md).
///
/// `state` is one of `disabled | needs_install | enabled | failed`. The host
/// drives every transition; the plugin itself contributes declarations only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct PluginProvisionView {
    pub plugin_id: String,
    pub state: String,
    /// Last detect/install/register outcome, for the settings UI.
    #[serde(default)]
    pub detail: String,
    /// Display form of the governed install command, e.g.
    /// `npm install -g agent-desktop`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub install_command: String,
    /// External MCP server id this plugin registers once enabled.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mcp_server_id: String,
}

/// Body of `POST /v1/runtime/plugins/install`
/// (requirements/plugin-installation.md).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct PluginInstallRequest {
    /// Absolute path of a directory that already contains a `plugin.json`.
    /// Copied into the plugin root; the source is left untouched.
    pub source_path: String,
}

/// Body of `POST /v1/runtime/plugins/{id}/enable`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct PluginEnableRequest {
    /// User consent to run the declared install command when detection says
    /// the tool is missing. Absent means "detect and register only".
    #[serde(default)]
    pub install: bool,
}

/// One startup diagnostic or audit record.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct PluginDiagnosticView {
    /// `plugin_loaded`, `plugin_load_failed`, `plugin_skipped`,
    /// `plugin_manifest_invalid`, `plugin_declaration_mismatch` or `http_denied`.
    pub kind: String,
    pub plugin_id: String,
    #[serde(default)]
    pub version: String,
    pub detail: String,
}

/// `GET /v1/runtime/plugins`.
///
/// `failed` and `skipped` mirror the loader's `LoadReport`, so a caller can tell
/// "the plugin declared something wrong" from "the plugin's `register` failed".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct PluginHostReport {
    pub plugins: Vec<PluginEntry>,
    /// Plugins whose `register` returned an error.
    #[serde(default)]
    pub failed: Vec<String>,
    /// Plugins skipped because a dependency never started.
    #[serde(default)]
    pub skipped: Vec<String>,
    /// Startup diagnostics, in load order.
    #[serde(default)]
    pub diagnostics: Vec<PluginDiagnosticView>,
    /// Refused outbound requests (`http_denied`), newest last.
    #[serde(default)]
    pub http_denials: Vec<PluginDiagnosticView>,
    /// Hook invocations the broker served, newest retained last. Empty until a
    /// plugin supplies hooks (requirements/plugin-hook-bus.md, 审计).
    #[serde(default)]
    pub hook_audit: Vec<HookAuditView>,
    /// Plugins installed on disk but suspended by their `.disabled` marker
    /// (requirements/plugin-installation.md). Listed so the settings page can
    /// offer "activate" for something that contributes nothing right now.
    #[serde(default)]
    pub disabled: Vec<String>,
}

/// One audited hook invocation, as `GET /v1/runtime/plugins` reports it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct HookAuditView {
    /// `hook_decide` for a synchronous verdict, `hook_observe` for a delivery.
    pub kind: String,
    pub plugin_id: String,
    pub hook_point: String,
    pub decision: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub duration_ms: u64,
}
