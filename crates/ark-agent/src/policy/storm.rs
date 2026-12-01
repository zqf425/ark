//! Tool-storm breaker (design §7.1 `policy/`).
//!
//! A model that keeps re-issuing the same call is a failure mode, not progress.
//! The breaker refuses the *n*-th identical call and, critically, hands back a
//! synthetic tool result for it: dropping the call outright would leave an
//! unanswered `tool_call` and poison the history for every later round.

use std::collections::BTreeMap;

use crate::domain::tool::ToolCallRequest;

/// One refused call.
#[derive(Debug, Clone, PartialEq)]
pub struct SuppressedCall {
    pub call: ToolCallRequest,
    /// How many times this exact signature will have been seen, including now.
    pub count: u32,
}

/// Result of one storm check.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StormReport {
    pub allowed: Vec<ToolCallRequest>,
    pub suppressed: Vec<SuppressedCall>,
}

impl StormReport {
    pub fn is_suppressed(&self) -> bool {
        !self.suppressed.is_empty()
    }
}

/// Stateless breaker; the caller owns the repeat counters.
#[derive(Debug, Clone, Copy)]
pub struct StormBreaker {
    max_identical_calls: u32,
}

impl StormBreaker {
    pub fn new(max_identical_calls: u32) -> Self {
        Self {
            max_identical_calls: max_identical_calls.max(1),
        }
    }

    /// Split calls into "run these" and "refuse these".
    ///
    /// `repeats[i]` is how many times `calls[i]`'s storm key already ran
    /// before this batch. Earlier matching calls in this batch count too, so
    /// the call is refused once its effective count exceeds
    /// `max_identical_calls`. A `repeats` slice shorter than `calls` is
    /// treated as zeros.
    pub fn check(&self, calls: &[ToolCallRequest], repeats: &[u32]) -> StormReport {
        let mut report = StormReport::default();
        let mut seen_in_batch = BTreeMap::<String, u32>::new();
        for (idx, call) in calls.iter().enumerate() {
            let already = repeats.get(idx).copied().unwrap_or(0);
            let seen = seen_in_batch.entry(call.storm_key()).or_insert(0);
            let count = already.saturating_add(*seen).saturating_add(1);
            *seen = seen.saturating_add(1);
            if count > self.max_identical_calls {
                report.suppressed.push(SuppressedCall {
                    call: call.clone(),
                    count,
                });
            } else {
                report.allowed.push(call.clone());
            }
        }
        report
    }

    pub fn limit(&self) -> u32 {
        self.max_identical_calls
    }
}

/// The result text written for a refused call. Kept here so the wording is
/// stable and testable rather than assembled at a call site.
///
/// A repeating `bash` call is usually a wait loop: real sessions slept
/// `90/240/300`s in `bash` waiting for background children that can only be
/// received by *ending the turn* (the completion notice wakes a later turn,
/// never an in-flight one). The generic advice ("change approach") does not
/// name that exit, so the bash-specific line does — the exact recovery the
/// model needs at the moment the breaker cuts it off.
pub fn suppression_message(tool: &str, count: u32) -> String {
    let wait_hint = if tool == "bash" {
        "; if you are waiting for a background child run, end your turn now — its \
         completion notice wakes the next turn and cannot reach an in-flight one"
    } else {
        ""
    };
    format!(
        "tool call suppressed by storm breaker: `{tool}` has already run {count} times in this turn; \
         stop repeating it and change approach or finish the turn{wait_hint}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(id: &str, tool: &str, path: &str) -> ToolCallRequest {
        ToolCallRequest::new(id, tool, serde_json::json!({ "path": path }))
    }

    #[test]
    fn first_call_is_always_allowed() {
        let breaker = StormBreaker::new(3);
        let calls = vec![call("c1", "read", "a")];
        let report = breaker.check(&calls, &[0]);
        assert_eq!(report.allowed.len(), 1);
        assert!(!report.is_suppressed());
    }

    #[test]
    fn refusal_starts_after_the_limit() {
        let breaker = StormBreaker::new(2);
        let calls = vec![call("c3", "read", "a")];
        // Third occurrence: 2 repeats + this one = 3 > 2.
        let report = breaker.check(&calls, &[2]);
        assert!(report.allowed.is_empty());
        assert_eq!(report.suppressed[0].count, 3);
    }

    #[test]
    fn limit_boundary_is_inclusive() {
        let breaker = StormBreaker::new(2);
        let calls = vec![call("c2", "read", "a")];
        // Second occurrence: 1 repeat + this one = 2, not above the limit.
        assert!(breaker.check(&calls, &[1]).suppressed.is_empty());
    }

    #[test]
    fn missing_repeat_entries_default_to_zero() {
        let breaker = StormBreaker::new(1);
        let calls = vec![call("c1", "read", "a"), call("c2", "read", "b")];
        let report = breaker.check(&calls, &[]);
        assert_eq!(report.allowed.len(), 2);
    }

    #[test]
    fn repeated_calls_in_one_batch_are_suppressed_after_the_limit() {
        let breaker = StormBreaker::new(3);
        let calls = (1..=6)
            .map(|id| call(&format!("c{id}"), "ls", "."))
            .collect::<Vec<_>>();

        let report = breaker.check(&calls, &[0; 6]);

        assert_eq!(report.allowed.len(), 3);
        assert_eq!(report.suppressed.len(), 3);
        assert_eq!(
            report
                .suppressed
                .iter()
                .map(|suppressed| suppressed.count)
                .collect::<Vec<_>>(),
            vec![4, 5, 6]
        );
    }

    #[test]
    fn calls_with_different_arguments_do_not_share_a_batch_limit() {
        let breaker = StormBreaker::new(1);
        let calls = vec![call("c1", "ls", "a"), call("c2", "ls", "b")];

        let report = breaker.check(&calls, &[0; 2]);

        assert_eq!(report.allowed.len(), 2);
        assert!(report.suppressed.is_empty());
    }

    #[test]
    fn zero_limit_is_clamped_to_one() {
        assert_eq!(StormBreaker::new(0).limit(), 1);
    }

    #[test]
    fn the_largest_finite_limit_never_suppresses() {
        // The config→runtime boundary turns `tuning.max_identical_calls = 0`
        // ("disable the breaker") into `u32::MAX`; the breaker must treat that
        // sentinel as an unreachable limit, not as "suppress everything".
        let breaker = StormBreaker::new(u32::MAX);
        let calls: Vec<ToolCallRequest> = (1..=4)
            .map(|idx| call(&format!("c{idx}"), "read", "a"))
            .collect();
        let report = breaker.check(&calls, &[0, 1, 2, 3]);
        assert!(report.suppressed.is_empty());
        assert_eq!(report.allowed.len(), 4);
    }

    #[test]
    fn sleep_prefixed_bash_retries_share_one_limit() {
        // Byte-exact signatures differ; the normalized storm key must make
        // the breaker see one repeating call (the observed 60-minute
        // sleep+push loop would have been cut at the 4th attempt).
        let breaker = StormBreaker::new(3);
        let calls: Vec<ToolCallRequest> = ["5", "60", "300", "590"]
            .iter()
            .enumerate()
            .map(|(idx, seconds)| {
                ToolCallRequest::new(
                    format!("c{idx}"),
                    "bash",
                    serde_json::json!({ "command": format!("sleep {seconds}; git push origin master") }),
                )
            })
            .collect();
        let report = breaker.check(&calls, &[0, 0, 0, 0]);
        assert_eq!(report.allowed.len(), 3);
        assert_eq!(report.suppressed.len(), 1);
        assert_eq!(report.suppressed[0].count, 4);
    }

    #[test]
    fn suppression_message_names_the_tool_and_count() {
        let message = suppression_message("bash", 4);
        assert!(message.contains("bash"));
        assert!(message.contains('4'));
    }

    #[test]
    fn the_bash_suppression_message_names_the_child_wait_exit() {
        // A repeating bash call is the observed wait-for-child failure mode:
        // the model slept in bash for minutes because it never learned that the
        // completion notice only reaches a turn started after the child
        // finishes. The refusal must carry that exit, not generic advice.
        let message = suppression_message("bash", 4);
        assert!(
            message.contains("end your turn now"),
            "bash suppression must name the end-turn exit: {message}"
        );
        assert!(
            message.contains("completion notice"),
            "bash suppression must name the delivery mechanism: {message}"
        );
        // Other tools keep the generic line; the hint is bash-only because the
        // wait loop is bash-only.
        let other = suppression_message("read", 4);
        assert!(
            !other.contains("completion notice"),
            "non-bash suppression must not carry the child hint: {other}"
        );
    }
}
