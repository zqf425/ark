//! Turn budgets. One struct, consulted by both the pure step and the reactor so
//! a limit can never be enforced in two places with two different meanings.

use serde::{Deserialize, Serialize};

/// Hard limits for a single turn.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TurnLimits {
    /// Maximum model round-trips in one turn.
    pub max_rounds: u32,
    /// Maximum cumulative tokens (prompt + completion) in one turn.
    pub max_tokens: u64,
    /// Maximum number of tool calls in one turn. `u32::MAX` is the boundary's
    /// sentinel for "unlimited" (`tuning.max_tool_calls = 0`).
    pub max_tool_calls: u32,
    /// A call whose signature repeats at least this many times is suppressed.
    /// `u32::MAX` is the boundary's sentinel for "unlimited" — with it the
    /// refusal can never fire, which is how `tuning.max_identical_calls = 0`
    /// disables the storm breaker.
    pub max_identical_calls: u32,
    /// Maximum folds per turn that *fail* to bring the prefix back under
    /// `context_limit_tokens`. Every fold that succeeds is unbounded: a single
    /// turn may legitimately fold once per `context_limit_tokens` of new tool
    /// output, and capping those made a long turn fail at the threshold instead
    /// of compacting.
    pub max_compactions: u32,
    /// Prompt estimate above which compaction is triggered.
    pub context_limit_tokens: u64,
    /// Messages kept verbatim at the tail when compacting.
    pub keep_recent_messages: usize,
    /// Storm-breaker window in model rounds. `0` counts repeats across the
    /// whole turn — the historical behaviour.
    pub tool_storm_window_size: u32,
    /// Cap on concurrent calls inside one read-only batch. `0` means no cap.
    pub max_parallel_tool_calls: u32,
}

impl Default for TurnLimits {
    fn default() -> Self {
        Self {
            max_rounds: 1_000,
            // `TurnLimits` is the agent's effective internal budget. The wire
            // and config layers represent "unlimited" as zero; their boundary
            // translates it to this finite sentinel before constructing a turn.
            max_tokens: u64::MAX,
            max_tool_calls: 1_000,
            max_identical_calls: 3,
            max_compactions: 2,
            // 80% of the 256K default context window
            // (`ark_llm::DEFAULT_CONTEXT_WINDOW_TOKENS`, mirrored here because
            // ark-agent must not depend on ark-llm); arkd derives the real
            // per-turn value from the resolved provider, so this only backs
            // direct `TurnLimits::default()` users.
            context_limit_tokens: 204_800,
            keep_recent_messages: 12,
            tool_storm_window_size: 0,
            max_parallel_tool_calls: 0,
        }
    }
}

impl TurnLimits {
    /// Small, predictable limits for tests that must not depend on defaults.
    pub fn tiny() -> Self {
        Self {
            max_rounds: 4,
            max_tokens: 10_000,
            max_tool_calls: 8,
            max_identical_calls: 2,
            max_compactions: 1,
            context_limit_tokens: 2_000,
            keep_recent_messages: 4,
            tool_storm_window_size: 0,
            max_parallel_tool_calls: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_use_the_effective_settings_baseline() {
        let limits = TurnLimits::default();
        assert_eq!(limits.max_rounds, 1_000);
        assert_eq!(limits.max_tokens, u64::MAX);
        assert_eq!(limits.max_tool_calls, 1_000);
    }

    #[test]
    fn defaults_are_ordered_sensibly() {
        let limits = TurnLimits::default();
        assert!(limits.max_rounds > 0);
        assert!(limits.max_tool_calls >= limits.max_rounds);
        assert!(limits.keep_recent_messages > 0);
    }

    #[test]
    fn tiny_limits_fit_tests() {
        let limits = TurnLimits::tiny();
        assert_eq!(limits.max_identical_calls, 2);
        assert!(limits.context_limit_tokens < TurnLimits::default().context_limit_tokens);
    }
}
