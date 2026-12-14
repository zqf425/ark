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
//! An output inside the budget is returned unchanged. A larger one keeps its
//! head and tail, says what was dropped, and carries the durable item id so the
//! model can fetch the omitted range with `read_tool_output`. Keeping the tail
//! matters because exit codes, stderr summaries and JSON closings usually sit
//! at the end.

use ark_common::ItemId;

/// Bytes of one tool result the model may see.
///
/// Same budget the durable replay already used, so replaying a thread costs the
/// same tokens as before while the live turn stopped re-sending up to the tool
/// caps (64 KiB for bash/web_fetch, 256 KiB in general) on every later round.
pub const TOOL_OUTPUT_BUDGET_BYTES: usize = 16 * 1024;

/// Bytes reserved for the omission marker so the projection never exceeds the
/// budget regardless of how long the reported numbers are.
const MARKER_RESERVE_BYTES: usize = 256;

/// Share of the kept bytes taken from the head of the output. The tail keeps
/// the rest: head 75% / tail 25%.
const HEAD_NUMERATOR: usize = 3;
const HEAD_DENOMINATOR: usize = 4;

/// Preserve the tool outcome in both live and replayed model history.
/// The dedicated first line survives even when detail looks like source code.
pub(crate) fn project_execution(
    output: &str,
    item_id: ItemId,
    ok: bool,
    detail: Option<&str>,
) -> String {
    if ok {
        return project_tool_output_with_ref(output, Some(item_id));
    }
    let detail = ark_common::text::truncate_utf8(detail.unwrap_or_default(), 512);
    let failure = format!("Error: tool execution failed\n{detail}\n{output}");
    project_tool_output_with_ref(&failure, Some(item_id))
}

/// Project one tool result into the model-visible form.
///
/// Pure and idempotent per input: the same output always yields the same
/// string, which is what lets the live turn and the replay agree.
pub fn project_tool_output(output: &str) -> String {
    project_tool_output_with_ref(output, None)
}

/// Project one tool result and include its durable reference when available.
pub fn project_tool_output_with_ref(output: &str, item_id: Option<ItemId>) -> String {
    if output.len() <= TOOL_OUTPUT_BUDGET_BYTES {
        return output.to_string();
    }
    let keep = TOOL_OUTPUT_BUDGET_BYTES - MARKER_RESERVE_BYTES;
    let head_budget = keep * HEAD_NUMERATOR / HEAD_DENOMINATOR;
    let tail_budget = keep - head_budget;
    let head_end = floor_boundary(output, head_budget);
    let tail_start = ceil_boundary(output, output.len() - tail_budget);
    let tail_len = output.len() - tail_start;
    let omitted = output.len() - head_end - tail_len;
    // The receipt keeps the durable identity and the exact byte counts the
    // model needs to page the omitted range back in.
    let receipt = item_id.map_or_else(
        || format!("kept the first {head_end} and last {tail_len} of {} bytes", output.len()),
        |id| {
            format!(
                "tool_output item_id={id} bytes={} omitted={omitted}; read omitted bytes with read_tool_output(item_id, offset_bytes, max_bytes)",
                output.len()
            )
        },
    );
    format!(
        "{}\n[tool output truncated: {receipt}]\n{}",
        &output[..head_end],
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
    fn a_truncated_result_carries_a_readable_durable_reference() {
        let output = "a".repeat(TOOL_OUTPUT_BUDGET_BYTES * 2);
        let item_id = ItemId::new();
        let projected = project_tool_output_with_ref(&output, Some(item_id));
        assert!(projected.contains(&format!("tool_output item_id={item_id}")));
        assert!(projected.contains("read_tool_output"));
        assert!(projected.len() <= TOOL_OUTPUT_BUDGET_BYTES);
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
