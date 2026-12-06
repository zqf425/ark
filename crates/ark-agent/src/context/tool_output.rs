//! The single model-visible projection of one tool result.
//!
//! Both writers of a tool result — the live turn (`append_tool_history`) and the
//! next turn's durable replay (`replay::model_history`) — must emit the same
//! bytes. They read the same string (the tool's own capped output, persisted
//! verbatim), so one pure function keeps them identical. When they diverged,
//! the next turn's first request stopped matching the previous turn's last
//! request at the first oversized result and the provider's prompt cache lost
//! everything after it.
//!
//! The projection only ever removes bytes: an output inside the budget is
//! returned unchanged, a larger one keeps its head and tail and says what was
//! dropped. Keeping the tail matters because the most diagnostic part of a
//! tool result (exit code, stderr summary, closing JSON) usually sits at the
//! end.

/// Bytes of one tool result the model may see.
///
/// Same budget the durable replay already used, so replaying a thread costs the
/// same tokens as before while the live turn stopped re-sending up to the tool
/// caps (64 KiB for bash/web_fetch, 256 KiB in general) on every later round.
pub const TOOL_OUTPUT_BUDGET_BYTES: usize = 16 * 1024;

/// Bytes reserved for the omission marker so the projection never exceeds the
/// budget regardless of how long the reported numbers are.
const MARKER_RESERVE_BYTES: usize = 160;

/// Share of the kept bytes taken from the head of the output. The tail keeps
/// the rest: head 75% / tail 25%.
const HEAD_NUMERATOR: usize = 3;
const HEAD_DENOMINATOR: usize = 4;

/// Project one tool result into the model-visible form.
///
/// Pure and idempotent per input: the same output always yields the same
/// string, which is what lets the live turn and the replay agree.
pub fn project_tool_output(output: &str) -> String {
    if output.len() <= TOOL_OUTPUT_BUDGET_BYTES {
        return output.to_string();
    }
    let keep = TOOL_OUTPUT_BUDGET_BYTES - MARKER_RESERVE_BYTES;
    let head_budget = keep * HEAD_NUMERATOR / HEAD_DENOMINATOR;
    let tail_budget = keep - head_budget;
    let head_end = floor_boundary(output, head_budget);
    let tail_start = ceil_boundary(output, output.len() - tail_budget);
    format!(
        "{}\n[tool output truncated: kept the first {head_end} and last {} of {} bytes]\n{}",
        &output[..head_end],
        output.len() - tail_start,
        output.len(),
        &output[tail_start..],
    )
}

/// Largest char boundary at or below `index`.
fn floor_boundary(text: &str, index: usize) -> usize {
    let mut end = index.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}

/// Smallest char boundary at or above `index`.
fn ceil_boundary(text: &str, index: usize) -> usize {
    let mut start = index.min(text.len());
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    start
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_output_inside_the_budget_is_returned_byte_for_byte() {
        let output = "line one\nline two\n";
        assert_eq!(project_tool_output(output), output);
    }

    #[test]
    fn an_empty_output_stays_empty() {
        assert_eq!(project_tool_output(""), "");
    }

    #[test]
    fn an_oversized_output_keeps_head_and_tail_inside_the_budget() {
        let output = "a".repeat(TOOL_OUTPUT_BUDGET_BYTES * 4);
        let projected = project_tool_output(&output);
        assert!(
            projected.len() <= TOOL_OUTPUT_BUDGET_BYTES,
            "{}",
            projected.len()
        );
        assert!(projected.starts_with("aaaa"));
        assert!(projected.ends_with("aaaa"));
        assert!(projected.contains("tool output truncated"));
        assert!(projected.contains(&format!("of {} bytes", output.len())));
    }

    #[test]
    fn the_projection_never_splits_a_multi_byte_character() {
        let output = "中".repeat(TOOL_OUTPUT_BUDGET_BYTES);
        let projected = project_tool_output(&output);
        assert!(projected.len() <= TOOL_OUTPUT_BUDGET_BYTES);
        assert_eq!(projected, project_tool_output(&output), "pure per input");
    }

    #[test]
    fn the_same_input_always_projects_to_the_same_bytes() {
        let output: String = (0..4_000).map(|index| format!("row {index}\n")).collect();
        assert_eq!(project_tool_output(&output), project_tool_output(&output));
    }
}
