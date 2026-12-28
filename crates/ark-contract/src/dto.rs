//! Wire DTOs for the HTTP boundary (design appendix A / §7.9).
//!
//! These are transport shapes, not domain entities: they are what the renderer
//! and external clients see. Field names stay stable so a differential test can
//! compare the old runtime and `arkd` payload by payload.

use ark_common::{ThreadId, TurnId, Usage};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{event::RuntimeEvent, item::ThreadItem, ChildCompletionNotice, ContextUsage};

/// Maximum UTF-8 byte length accepted for one turn request.
pub const MAX_TURN_TEXT_BYTES: usize = 1024 * 1024;

/// `GET /health` — unauthenticated liveness probe.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct HealthResponse {
    pub status: String,
    pub version: String,
    #[ts(as = "f64")]
    pub uptime_ms: u64,
}

/// `GET /v1/runtime/info`.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct RuntimeInfo {
    pub runtime: String,
    pub version: String,
    pub data_dir: String,
    #[ts(as = "f64")]
    pub thread_count: u64,
    pub started_at: DateTime<Utc>,
}

/// One catalog entry with an opaque, provider-compatible function description.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct RuntimeToolEntry {
    pub name: String,
    #[ts(type = "unknown")]
    pub schema: serde_json::Value,
}

/// GET /v1/runtime/tools. All fields describe the same catalog revision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct RuntimeToolsReport {
    #[ts(as = "f64")]
    pub version: u64,
    pub names: Vec<String>,
    pub tools: Vec<RuntimeToolEntry>,
}

/// Default page size of `GET /v1/threads`.
pub const THREAD_PAGE_DEFAULT_LIMIT: u32 = 50;
/// Maximum page size of `GET /v1/threads`; larger values are clamped.
pub const THREAD_PAGE_MAX_LIMIT: u32 = 200;

/// One row of `GET /v1/threads`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ThreadSummary {
    pub thread_id: ThreadId,
    pub title: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<f64>")]
    pub last_seq: Option<u64>,
    /// Source thread when this thread is a fork; `None` for a root thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<ThreadId>,
    /// Durable `seq` in the source log where the fork was cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<f64>")]
    pub fork_at_seq: Option<u64>,
    /// Number of leading render items copied from the source at fork time.
    /// The canvas folds exactly this prefix so a fork never looks like a
    /// duplicate of its source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<f64>")]
    pub inherited_item_count: Option<u32>,
    /// Thread's resolved workspace override, so the renderer can group threads
    /// into projects without one detail request per row. `None` means the
    /// thread follows the global default workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default)]
    pub archived: bool,
    /// Whether the runtime currently has a turn in flight for this thread.
    ///
    /// Live registry state, not durable state: only the process answering the
    /// request knows it, and a restart always reads `false`.
    #[serde(default)]
    pub running: bool,
    /// Whether this thread has at least one active (queued/running) child run.
    ///
    /// Separate from `running`: an in-flight turn and an in-flight sub-agent
    /// are different facts, and conflating them would let the rail's turn
    /// spinner inherit a child's lifetime (and vice versa). Live registry
    /// state, false after a restart because orphaned runs converge to a
    /// terminal record.
    #[serde(default)]
    pub children_active: bool,
    /// Timestamp of the newest durable event: the "last activity" a list
    /// orders by. The index projects it so the order survives a restart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_event_at: Option<DateTime<Utc>>,
}

/// `GET /v1/threads` query parameters.
///
/// Ordering is the store's deterministic order (active first, then
/// last activity (`last_event_at ?? updated_at`) descending, thread id as
/// final tiebreak); `offset` counts rows in that order so a page never
/// repeats or skips rows between calls.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ThreadListQuery {
    /// Page size, clamped to `[1, THREAD_PAGE_MAX_LIMIT]` when present.
    #[serde(default)]
    #[ts(as = "Option<f64>")]
    pub limit: Option<u32>,
    /// Zero-based row offset into the deterministic ordering.
    #[serde(default)]
    #[ts(as = "Option<f64>")]
    pub offset: Option<u32>,
    /// When true, return only archived threads; when false, only active ones;
    /// when absent, return all. Composes with `limit`/`offset` and `q`.
    #[serde(default)]
    pub archived: Option<bool>,
    /// Case-insensitive substring filter on the thread title; composes with
    /// `limit`/`offset` and `archived`.
    #[serde(default)]
    pub q: Option<String>,
}

/// `POST /v1/threads`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct CreateThreadRequest {
    #[serde(default)]
    pub title: Option<String>,
    /// Per-thread workspace the new session starts in. The server validates it
    /// through `WorkspaceService::validate` (the same rule as the composer's
    /// pick), so an invalid path is rejected instead of seeded as a dead
    /// override; absent keeps the default-workspace seeding.
    #[serde(default)]
    pub workspace: Option<String>,
}

/// `PATCH /v1/threads/{id}`.
///
/// Every field is optional, and an absent field (or an explicit `null`) means
/// "keep the current value": this is a merge, never a replacement. This route
/// cannot clear an override that is already stored, so a client confirms what
/// is actually in effect by reading `GET /v1/threads/{id}` rather than
/// assuming its request was applied verbatim.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct UpdateThreadRequest {
    /// New title; an empty or whitespace-only value is rejected with 400.
    #[serde(default)]
    pub title: Option<String>,
    /// Archive flag. Archiving suppresses auto-continuation, unarchiving resumes it.
    #[serde(default)]
    pub archived: Option<bool>,
    /// Per-thread overrides to merge into the stored ones; absent keeps them all.
    #[serde(default)]
    pub runtime: Option<ThreadRuntimeSettings>,
}

/// `DELETE /v1/threads?workspace=` — bulk delete of every settled thread in
/// one project. Skipped ids are threads the server refused (a still-running
/// turn answers 409 on the single route); the caller sees them to keep the
/// rows instead of guessing why a thread survived.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct BulkDeleteThreadsResponse {
    /// Thread ids whose durable state was deleted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted: Vec<ThreadId>,
    /// Thread ids that were skipped, each with the structured error code that
    /// refused it (e.g. `conflict` for a running turn).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<BulkDeleteSkipped>,
}

/// One thread the bulk delete did not touch, with the reason.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct BulkDeleteSkipped {
    pub thread_id: ThreadId,
    /// Structured refusal reason; the wire value is the `ArkErrorCode`
    /// snake_case name (e.g. `conflict` for a still-running turn).
    pub code: ark_common::ArkErrorCode,
}

/// Reasoning-effort vocabulary accepted for the thread runtime override.
pub const REASONING_EFFORTS: &[&str] = &["off", "low", "medium", "high"];

/// Per-thread overrides applied when the next turn is created.
///
/// Empty fields fall back to the runtime defaults. The values are metadata, not
/// secrets: model credentials remain exclusively in the provider table.
///
/// The same shape is echoed back by `GET /v1/threads/{id}` and by
/// `POST /v1/sessions/{id}/resume-thread`, so a client can confirm the stored
/// overrides without reading `thread.json`. A field omitted from the response
/// means "no override stored", never "the global default is stored here".
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ThreadRuntimeSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autonomy: Option<String>,
    /// Reasoning-effort override for the next turn: `off` | `low` | `medium` |
    /// `high`. Empty means unset, like the other override fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
}

/// `GET /v1/threads/{id}` — metadata, items and durable child terminal summaries.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ThreadDetail {
    pub summary: ThreadSummary,
    #[serde(default)]
    pub items: Vec<ThreadItem>,
    #[serde(default)]
    pub child_ids: Vec<ark_common::ChildId>,
    #[serde(default)]
    pub child_completions: Vec<ChildCompletionNotice>,
    /// Attachments authorized for this thread, projected from
    /// `attachment_associated` events.
    ///
    /// A projection, not a second store: replay after a restart reproduces the
    /// same set, and a rewind that drops the association event drops the entry.
    #[serde(default)]
    pub attachment_ids: Vec<ark_common::AttachmentId>,
    /// Stored per-thread overrides, exactly as `PATCH` merged them last time.
    ///
    /// Omitted fields mean no override is stored for that field, so the next
    /// turn falls back to the runtime defaults.
    #[serde(default)]
    pub runtime: ThreadRuntimeSettings,
    /// Process-local state that is not persisted with the session settings.
    pub runtime_snapshot: ThreadRuntimeSnapshot,
}

/// Controls that exist only while the current arkd process owns the turn.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ThreadRuntimeSnapshot {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_turn: Option<TurnSummary>,
    #[serde(default)]
    pub pending_approvals: Vec<PendingApprovalView>,
    #[serde(default)]
    pub pending_user_inputs: Vec<PendingUserInputView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct PendingApprovalView {
    pub approval_id: String,
    pub turn_id: TurnId,
    pub tool: String,
    pub summary: String,
    pub requested_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct PendingUserInputView {
    pub request_id: String,
    pub turn_id: TurnId,
    pub prompt: String,
    pub requested_at: DateTime<Utc>,
}

/// `POST /v1/threads/{id}/turns`.
///
/// `attachment_ids` is optional and additive. The runtime validates that every
/// id was already associated with *this* thread before the turn starts; the
/// first phase records which attachments the turn referenced and does not send
/// bytes to the model (multimodal delivery is a separate phase).
///
/// The same body also drives `POST /v1/threads/{id}/turns/{turnId}/steer`:
/// there the ids must likewise be associated with the thread and ride the
/// queued correction into the next model round.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct TurnRequest {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<ark_common::TurnRequestId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachment_ids: Vec<ark_common::AttachmentId>,
}

/// `POST /v1/threads/{id}/rewind`.
///
/// Exactly one target must be provided. A turn target means the rewind starts
/// at that turn's `turn_started` event; a sequence target starts at that event.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct RewindRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<f64>")]
    pub seq: Option<u64>,
}

/// Result of physically truncating a thread's authoritative event history.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct RewindResponse {
    #[ts(as = "f64")]
    pub last_seq: u64,
    #[ts(as = "f64")]
    pub rewind_from_seq: u64,
    #[serde(default)]
    pub already_rewound: bool,
}

/// `POST /v1/approvals/{id}`.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ResolveApprovalRequest {
    pub approved: bool,
}

/// `POST /v1/user-inputs/{id}`.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ResolveUserInputRequest {
    pub answer: String,
}

/// One task in the durable thread plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

/// User-maintained task shown in the Code plan panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct TodoEntry {
    pub id: String,
    pub title: String,
    pub status: TodoStatus,
}

/// The current durable goal plus todo list of one thread.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct PlanView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_run: Option<GoalRun>,
    #[serde(default)]
    pub todos: Vec<TodoEntry>,
}

/// Explicit opt-in actions, separate from the legacy passive goal editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum GoalAction {
    Start,
    Pause,
    Resume,
    Edit,
}

#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct GoalControlRequest {
    pub action: GoalAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    Active,
    Paused,
    Blocked,
    Completed,
}

/// The owner prevents a late terminal event from advancing a newer goal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct GoalRun {
    pub status: GoalStatus,
    pub turns: u32,
    pub max_turns: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_turn_id: Option<TurnId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// `POST /v1/threads/{id}/goal`.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct GoalRequest {
    pub goal: String,
}

/// `POST /v1/threads/{id}/todos` replaces the complete ordered list.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct TodosRequest {
    #[serde(default)]
    pub todos: Vec<TodoEntry>,
}

/// One file mutation projected from a durable tool call.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct WorkspaceChange {
    pub path: String,
    pub operation: String,
    pub turn_id: TurnId,
    #[ts(as = "f64")]
    pub seq: u64,
}

/// `GET /v1/threads/{id}/changes`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct WorkspaceChangesResponse {
    #[serde(default)]
    pub changes: Vec<WorkspaceChange>,
}

/// A workspace known to the runtime. `path` is always the canonical root chosen
/// by the host, never an untrusted request string.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct WorkspaceDescriptor {
    pub path: String,
    #[ts(as = "f64")]
    pub generation: u64,
}

/// `GET /v1/workspace` — active workspace plus the bounded recent history.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct WorkspaceView {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<WorkspaceDescriptor>,
    #[serde(default)]
    pub recent: Vec<WorkspaceDescriptor>,
    #[ts(as = "f64")]
    pub generation: u64,
}

/// `GET /v1/workspace/file?path=...` — a bounded read-only preview of one file
/// under the active workspace root (requirements/workspace-file-preview.md).
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct WorkspaceFilePreview {
    /// The normalized input path, echoed for display.
    pub path: String,
    /// UTF-8 text (lossy for non-UTF-8 bytes), capped at the preview budget.
    pub content: String,
    /// The budget cut the content; the tail is not included.
    pub truncated: bool,
    /// Lossy decoding replaced bytes: treat as binary, do not render as text.
    pub binary: bool,
    #[ts(as = "f64")]
    pub size_bytes: u64,
}

/// `POST /v1/workspace/switch`.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct SwitchWorkspaceRequest {
    pub path: String,
}

/// `POST /v1/workspace/pick` — native folder chooser result. `path` is `None`
/// when the user cancelled or the host has no native dialog; it is a real
/// existing directory chosen by the user, not a validated workspace.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct FolderPickResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// `POST /v1/runtime/log-dir/open` — the runtime log directory opened on the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct OpenLogDirResponse {
    pub path: String,
}

/// One Git status entry. `patch` is optional because binary and capped output
/// are represented explicitly rather than silently reading arbitrary files.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct WorkspaceDiffFile {
    pub path: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_path: Option<String>,
    #[serde(default)]
    pub binary: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub patch: Option<String>,
    #[serde(default)]
    pub truncated: bool,
}

/// Bounded Git view for the active workspace. Staged, unstaged and untracked
/// are deliberately separate: session tool events are not a Git diff.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct WorkspaceDiff {
    #[ts(as = "f64")]
    pub generation: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    #[serde(default)]
    pub staged: Vec<WorkspaceDiffFile>,
    #[serde(default)]
    pub unstaged: Vec<WorkspaceDiffFile>,
    #[serde(default)]
    pub untracked: Vec<WorkspaceDiffFile>,
    #[ts(as = "f64")]
    pub file_count: u64,
    #[ts(as = "f64")]
    pub patch_bytes: u64,
    #[serde(default)]
    pub truncated: bool,
}

/// `GET /v1/threads/{id}/files?path=...`.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct FilePreview {
    pub path: String,
    pub content: String,
    #[ts(as = "f64")]
    pub source_seq: u64,
}

/// One completed shell command projected from a durable tool call.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct TerminalEntry {
    pub call_id: String,
    pub turn_id: TurnId,
    pub command: String,
    pub output: String,
    pub ok: bool,
    #[ts(as = "f64")]
    pub duration_ms: u64,
    #[ts(as = "f64")]
    pub seq: u64,
}

/// `GET /v1/threads/{id}/terminal`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct TerminalEntriesResponse {
    #[serde(default)]
    pub entries: Vec<TerminalEntry>,
}

/// `GET /v1/threads/{id}/turns/{turnId}`.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct TurnSummary {
    pub turn_id: TurnId,
    pub thread_id: ThreadId,
    pub state: String,
    pub started_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `GET /v1/usage`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct UsageResponse {
    #[ts(as = "f64")]
    pub turns: u64,
    #[serde(flatten)]
    pub usage: Usage,
}

/// One turn's folded usage inside `GET /v1/threads/{id}/usage`.
///
/// The per-turn breakdown exists because the turn header shows *that turn's*
/// active span. Before it existed the renderer re-derived that span
/// from `GET /v1/debug/llm-rounds`, which is a bounded diagnostics page: a long
/// session pushed whole turns past the page and their clocks silently collapsed
/// to a fraction of the real span. This fold is the same one the thread totals
/// use, so "sum of turns == thread total" holds by construction.
///
/// `usage.duration_ms` stays the sum of measured model-call time (the "model
/// time" readout); `active_ms` is the new wall-clock-with-user-waits-excluded
/// readout. Both are optional so older aggregates keep deserializing.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct TurnUsage {
    pub turn_id: TurnId,
    /// Completed model rounds folded into this turn.
    #[ts(as = "f64")]
    pub samples: u64,
    #[serde(flatten)]
    pub usage: Usage,
    /// Wall-clock span of the turn minus the time the turn sat waiting for a
    /// user gate (approval ask / user-input ask), milliseconds. Running turns
    /// measure up to the fold timestamp, so the clock advances live.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<f64>")]
    pub active_ms: Option<u64>,
    /// Number of user-gate suspensions folded into `active_ms`. A turn the
    /// user parked for an hour with an open approval shows the same clock as
    /// an uninterrupted one; this counter makes that fact visible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<f64>")]
    pub gate_suspensions: Option<u64>,
}

/// `GET /v1/threads/{id}/usage`.
///
/// Aggregated from the thread's authoritative `usage` events, so it survives
/// restarts and never drifts from what the model actually reported.
///
/// `active_ms` is the wall-clock duration of the thread's turn activity with
/// user-caused waits excluded: every turn's span from `turn_started` to its
/// terminal event (a running turn extends to now), minus the windows the turn
/// sat on an approval / user-input gate, plus the auto-recovery and
/// auto-continuation backoff gaps the harness inserted *between* turns (the
/// idle gap before a user's next message stays out: that is the user thinking,
/// not the session working). See `aggregate_thread_usage` for the fold.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ThreadUsageResponse {
    pub thread_id: ThreadId,
    /// Turns that produced at least one usage sample.
    #[ts(as = "f64")]
    pub turns: u64,
    /// Individual model rounds folded in.
    #[ts(as = "f64")]
    pub samples: u64,
    /// Durable log watermark covered by this aggregate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<f64>")]
    pub last_seq: Option<u64>,
    /// Per-turn breakdown, oldest first: the authoritative source for every
    /// per-turn readout (the turn header's clock). Not a page — this route
    /// replays the whole log, so a long session reports all of its turns.
    #[serde(default)]
    pub turn_usage: Vec<TurnUsage>,
    #[serde(flatten)]
    pub usage: Usage,
    /// Newest positive `prompt_tokens` reading. A completed call whose provider
    /// omitted usage still counts as a sample but cannot replace this reading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<f64>")]
    pub last_valid_prompt_tokens: Option<u64>,
    /// Newest request-composition estimate paired with a positive prompt-token
    /// reading. This is diagnostic metadata, not part of [`Self::usage`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_context_usage: Option<ContextUsage>,
    /// Durable sequence of [`Self::last_context_usage`], so a stale HTTP seed
    /// cannot overwrite a newer live context event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<f64>")]
    pub last_context_usage_seq: Option<u64>,
    /// See the struct doc: wall-clock turn activity minus user-gate waits,
    /// plus harness recovery/continuation gaps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<f64>")]
    pub active_ms: Option<u64>,
    /// User-gate suspensions folded into `active_ms`, summed over turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<f64>")]
    pub gate_suspensions: Option<u64>,
}

/// One model round in `GET /v1/debug/llm-rounds`.
///
/// A round is one completed model call, bounded by the authoritative `usage`
/// event the loop appends right after the call settles. `started_at` is the
/// previous boundary inside the same turn (the previous round's end or the
/// `turn_started` timestamp). The flattened usage's `duration_ms` is the
/// round duration the projection reports: the loop's measured model-call
/// wall time when present, the boundary window (which includes tool time)
/// as the fallback for logs written before the field existed.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct LlmRound {
    pub thread_id: ThreadId,
    pub turn_id: TurnId,
    /// 1-based index of this model call within its turn.
    #[ts(as = "f64")]
    pub round: u64,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    /// Errors the runtime recorded inside this round's window, newest last.
    /// Always serialized (possibly empty) so the wire shape matches the
    /// generated TS type, where `errors` is a required array.
    #[serde(default)]
    pub errors: Vec<LlmRoundError>,
    #[serde(flatten)]
    pub usage: Usage,
}

/// One structured runtime error observed during a model round.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct LlmRoundError {
    pub code: ark_common::ArkErrorCode,
    pub message: String,
}

/// `GET /v1/debug/llm-rounds`.
///
/// Bounded by `limit` (clamped to `[0, LLM_ROUNDS_MAX_LIMIT]`); rounds are
/// returned newest-last within the selected window. Without a `thread_id` the
/// scan covers at most the `LLM_ROUNDS_MAX_THREADS` most recently updated
/// threads, so the route can never walk the whole store.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct LlmRoundsResponse {
    #[serde(default)]
    pub rounds: Vec<LlmRound>,
    /// True when more matching rounds exist beyond this page.
    #[serde(default)]
    pub truncated: bool,
}

/// Page size bounds of `GET /v1/debug/llm-rounds`.
pub const LLM_ROUNDS_DEFAULT_LIMIT: u32 = 100;
pub const LLM_ROUNDS_MAX_LIMIT: u32 = 500;
/// Threads scanned when `GET /v1/debug/llm-rounds` has no `thread_id`.
pub const LLM_ROUNDS_MAX_THREADS: usize = 20;

/// Wire format version of `GET /v1/threads/{id}/export`.
pub const THREAD_EXPORT_FORMAT_VERSION: u32 = 1;

/// `POST /v1/sessions/{id}/resume-thread`.
///
/// The runtime has one durable conversation object: the thread. A session id
/// is therefore accepted as the thread id itself (compat adapter), so resuming
/// restores the existing thread instead of duplicating the data model.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct SessionResumeResponse {
    pub session_id: ThreadId,
    pub thread: ThreadDetail,
}

/// `POST /v1/threads/{id}/review`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ReviewRequest {
    /// Optional area to focus the review on (a path or a short description);
    /// it is appended to the review instruction as plain text.
    #[serde(default)]
    pub focus: Option<String>,
}

/// `GET /v1/threads/{id}/export`.
///
/// A versioned, deterministic, portable snapshot of the thread's durable
/// history: the summary metadata plus the full authoritative event log in
/// ascending `seq` order. It intentionally contains no export timestamp, no
/// credentials, no API keys or headers, and no attachment payloads — replaying
/// the events is exactly what a resumed session needs, nothing else.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ThreadExport {
    #[ts(as = "f64")]
    pub format_version: u32,
    pub thread_id: ThreadId,
    pub title: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub runtime: ThreadRuntimeSettings,
    #[serde(default)]
    pub events: Vec<RuntimeEvent>,
}

// ---------------------------------------------------------------------------
// Child runs (design §7.8 / appendix A)
// ---------------------------------------------------------------------------
//
// Wire naming is snake_case everywhere, including the child-run family below:
// the renderer consumes generated types, so a rename here is a compile error on
// the TS side instead of a silently blanked panel.

/// One row of `GET /v1/child-runs` and the body of `GET /v1/child-runs/{id}`.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ChildRunSummary {
    pub id: ark_common::ChildId,
    pub parent_thread_id: ThreadId,
    pub parent_turn_id: TurnId,
    pub label: String,
    pub status: ark_common::ChildRunStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autonomy: Option<String>,
    /// Real counters the child reported; absent when it never reached a model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<f64>")]
    pub tool_invocations: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_count: Option<u32>,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
}

/// Per-status counts plus the children's folded usage.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ChildRunAggregates {
    #[ts(as = "f64")]
    pub queued: u32,
    #[ts(as = "f64")]
    pub running: u32,
    #[ts(as = "f64")]
    pub completed: u32,
    #[ts(as = "f64")]
    pub failed: u32,
    #[ts(as = "f64")]
    pub aborted: u32,
    #[serde(default)]
    #[ts(as = "f64")]
    pub tool_invocations: u64,
    #[serde(default)]
    pub usage: Usage,
}

/// `GET /v1/child-runs`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ChildRunListResponse {
    pub enabled: bool,
    /// Children holding a concurrency slot right now.
    #[ts(as = "f64")]
    pub active: u32,
    pub child_runs: Vec<ChildRunSummary>,
    pub aggregates: ChildRunAggregates,
}

/// `POST /v1/child-runs/{id}/steer`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct SteerChildRequest {
    pub text: String,
}

/// `POST /v1/child-runs/{id}/resume`. `text` is the message to send into the
/// child's existing session; a resume without it is rejected rather than
/// replaying the original task.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ResumeChildRequest {
    #[serde(default)]
    pub text: String,
}

/// Accepted-result body for abort/steer/resume/delete, so a client never has to
/// guess whether the call did anything.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ChildRunActionResult {
    pub id: ark_common::ChildId,
    /// Echo of the new state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ark_common::ChildRunStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_count: Option<u32>,
}

/// `GET /v1/child-runs/{id}/events` — incremental transcript polling.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ChildRunEventsResponse {
    pub events: Vec<crate::event::RuntimeEvent>,
    #[ts(as = "f64")]
    pub highest_seq: u64,
}

#[cfg(test)]
mod tests {
    #[test]
    fn goal_run_survives_plan_round_trip_and_legacy_plans_stay_passive() {
        let legacy = serde_json::json!({"goal":"ship", "todos":[]});
        let plan: super::PlanView = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(serde_json::to_value(plan).unwrap(), legacy);
        let mut active = legacy;
        active["goal_run"] = serde_json::json!({
            "status":"active", "turns":1, "max_turns":8
        });
        let plan: super::PlanView = serde_json::from_value(active.clone()).unwrap();
        assert_eq!(serde_json::to_value(plan).unwrap(), active);
    }

    use super::*;

    #[test]
    fn child_run_aggregates_use_snake_case_on_the_wire() {
        let payload = serde_json::to_value(ChildRunAggregates {
            tool_invocations: 3,
            ..ChildRunAggregates::default()
        })
        .unwrap();

        assert_eq!(payload.get("tool_invocations"), Some(&serde_json::json!(3)));
        assert!(payload.get("toolInvocations").is_none());
    }
}
