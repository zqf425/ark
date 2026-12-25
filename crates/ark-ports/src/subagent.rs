//! Sub-agent port (design §7.8 / §7.14).
//!
//! There is still exactly **one** decision loop: `ark-agent`'s reactor. A child
//! run is that same reactor executed against a child session, not a second agent
//! implementation. This trait is the seam that lets the `delegate_task` tool ask
//! for a child run without `ark-tool` depending on the delegation runtime, the
//! store, or the model wiring.
//!
//! The runtime owns policy (enabled flag, concurrency budget, records, abort and
//! steering handles); an implementation only has to answer two questions and
//! start one run.

use ark_common::{ChildId, Result, ThreadId, TurnId, Usage};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

/// Why a non-completed run stopped.
pub mod stop_reason {
    pub const USER: &str = "user";
    pub const ERROR: &str = "error";
    pub const BUDGET: &str = "budget";
    pub const RESTART: &str = "restart";
}

/// One delegation request.
///
/// `parent_thread_id` / `parent_turn_id` come from the caller's `ToolContext`,
/// so a child can never be attached to a thread it was not launched from.
/// An HTTP resume retains the original thread and supplies an independent
/// turn id for cancellation. The durable parent turn stays unchanged.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SubagentRequest {
    pub parent_thread_id: ThreadId,
    pub parent_turn_id: TurnId,
    /// Short human label shown in the parent's UI.
    pub label: String,
    /// The task text handed to the child as its first user message.
    pub prompt: String,
    /// Workspace root for the child's tools; defaults to the parent's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Model override; falls back to the parent turn's model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Provider override; falls back to the parent turn's provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    /// Permission override (`strict`, `workspace_write`, or `unattended`);
    /// absent values inherit the parent thread's effective setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autonomy: Option<String>,
    /// Continue an interrupted run on its original session instead of creating a
    /// new child. When set, `prompt` is the new message for that session; it is
    /// appended after the replayed history, never substituted for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_child_id: Option<ChildId>,
}

/// What a finished child run reports back to the parent.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SubagentOutcome {
    pub child_id: ChildId,
    pub status: ark_common::ChildRunStatus,
    /// The child's final answer. This is what the parent model reads: not the
    /// child's whole event log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub usage: Usage,
    /// Tool calls the child executed, so the parent can tell "thought" from "did".
    pub tool_invocations: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
}

impl SubagentOutcome {
    /// True when the child produced a terminal answer the parent can use.
    pub fn is_usable(&self) -> bool {
        matches!(
            self.status,
            ark_common::ChildRunStatus::Completed | ark_common::ChildRunStatus::Aborted
        )
    }
}

/// Start and manage child runs.
#[async_trait]
pub trait SubagentRunner: Send + Sync {
    /// Whether delegation is currently switched on (a `Hot` config field).
    fn is_enabled(&self) -> bool;

    /// Children holding a concurrency slot right now.
    fn active_count(&self) -> u32;

    /// Run one child to a terminal state, enforcing the concurrency budget.
    ///
    /// Fails fast (rather than queueing forever) when the budget and the queue
    /// are both saturated, so a parent turn cannot hang on delegation.
    async fn delegate(&self, request: SubagentRequest) -> Result<SubagentOutcome>;

    /// Start one child under a runtime-owned supervisor and return immediately.
    ///
    /// The queued record is durable and the supervisor has been spawned before
    /// this returns, so the run remains abortable and converges to a terminal
    /// state even if the parent turn ends.
    async fn delegate_background(&self, request: SubagentRequest) -> Result<ChildId>;

    /// Prepare a run without starting it, returning its child id.
    ///
    /// Validation that *can* be decided immediately (disabled policy, empty
    /// prompt, unknown child, unknown parent, already completed, still active,
    /// depth violation) happens here and surfaces synchronously. The `queued`
    /// record is already durable when this returns, so an HTTP client can show
    /// the run before it has produced anything.
    ///
    /// The caller owns the execution step: it calls [`Self::run_child`] on its
    /// own task. That is what lets `POST /v1/child-runs/{id}/resume` answer
    /// immediately instead of holding the connection for a run that may take
    /// minutes.
    async fn prepare_child(&self, request: SubagentRequest) -> Result<ChildId>;

    /// Run a child prepared by [`Self::prepare_child`] to a terminal state.
    ///
    /// `NotFound` when the id was never prepared (or was already taken by
    /// another caller), so two tasks can never run the same child twice.
    async fn run_child(&self, child: ChildId) -> Result<SubagentOutcome>;
}

/// Live policy the runtime reads on every spawn (design §7.15: `subagents` is a
/// `Hot` config field, so a settings change must apply to the next child without
/// a restart).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubagentPolicy {
    pub enabled: bool,
    /// Children allowed to run at once.
    pub max_concurrency: u32,
    /// Children allowed to *wait* for a slot. Beyond this a spawn fails fast, so
    /// a parent turn can never hang on delegation.
    pub max_queued: u32,
    /// Whether `delegate_task` dispatches in the background when the model does
    /// not pass an explicit `background` flag. Default on: the parent turn must
    /// not block for minutes on a child run; completion reaches the parent via
    /// the durable notification/inbox path instead. An explicit `background:
    /// false` in the tool args still forces the foreground contract.
    pub default_background: bool,
}

impl Default for SubagentPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            max_concurrency: 2,
            max_queued: 20,
            default_background: true,
        }
    }
}

/// Read access to the live policy, implemented by the composition root.
pub trait SubagentPolicySource: Send + Sync {
    fn policy(&self) -> SubagentPolicy;
}

/// Management surface for child runs (used by the HTTP layer).
///
/// Kept separate from [`SubagentRunner`] on purpose: spawning a child is the
/// agent's concern, while listing/aborting/steering belongs to the boundary.
/// Both are backed by the same runtime object.
#[async_trait]
pub trait SubagentRegistry: Send + Sync {
    /// Records for one parent, or every parent when `parent` is `None`, newest
    /// first. Status reflects the latest record for each child.
    fn list(&self, parent: Option<ThreadId>) -> Vec<crate::store::ChildRunRecord>;

    /// One record by child id (latest status).
    fn get(&self, child: ChildId) -> Option<crate::store::ChildRunRecord>;

    /// Trip the child's cancel token. `false` when it is not running.
    fn abort(&self, child: ChildId) -> bool;

    /// Cancel runs owned by this parent thread and turn (ThreadId, TurnId).
    /// Returns (). Registries that reuse child ids must target the live
    /// execution handle, since the durable record can name an older turn.
    fn abort_turn_children(&self, thread: ThreadId, turn: TurnId) {
        for record in self.list(Some(thread)) {
            if record.parent_turn_id == turn && record.is_active() {
                self.abort(record.child_id);
            }
        }
    }

    /// Queue a correction for a running child. `false` when it is not running or
    /// the queue is full.
    fn steer(&self, child: ChildId, text: &str) -> bool;

    /// Destroy a child and its session, coordinated with the runtime lifecycle.
    ///
    /// `Ok(false)` means the record does not exist under `parent`. `Conflict`
    /// means it is still active and must be aborted first; the caller must not
    /// bypass this check and delete the authoritative log directly.
    async fn destroy_child(&self, parent: ThreadId, child: ChildId) -> Result<bool>;

    /// Children holding a concurrency slot right now.
    fn active_count(&self) -> u32;

    /// Whether delegation is switched on.
    fn is_enabled(&self) -> bool;

    /// Drop process-local records for a parent thread that has been deleted.
    fn forget_parent(&self, _parent: ThreadId) {}
}
