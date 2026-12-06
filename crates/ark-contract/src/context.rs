//! Request-context composition projected for the session meter.
//!
//! These are estimates produced by the runtime's single token estimator, not
//! provider-billed per-section counters. The four buckets are mutually exclusive
//! and sum to `estimated_prompt_tokens`.

use serde::{Deserialize, Serialize};

/// Estimated composition of one model request.
///
/// `system` includes every system-role message (static prompt, skills,
/// checkpoint, project instructions, memory and plan). `tools` includes the tool
/// catalogue, tool-call arguments and tool results. `messages` contains user and
/// assistant text plus message framing; `other` contains images and request
/// framing. Reasoning deltas are renderer-only and never enter a later request,
/// so they deliberately have no bucket here.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct ContextUsage {
    #[ts(as = "f64")]
    pub estimated_prompt_tokens: u64,
    #[ts(as = "f64")]
    pub system_tokens: u64,
    #[ts(as = "f64")]
    pub tool_tokens: u64,
    #[ts(as = "f64")]
    pub message_tokens: u64,
    #[ts(as = "f64")]
    pub other_tokens: u64,
}
