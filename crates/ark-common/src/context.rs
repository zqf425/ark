//! Context-window budget arithmetic shared by runtime and manual compaction.

/// Context window assumed when a provider (or its catalog) declares none.
///
/// Single host of the 256K fallback: turn limits, manual compaction and the
/// settings inventory must divide by the same number, so no consumer may
/// restate it. `ark-llm` re-exports this as
/// `ark_llm::DEFAULT_CONTEXT_WINDOW_TOKENS`.
pub const DEFAULT_CONTEXT_WINDOW_TOKENS: u64 = 256_000;

/// Compaction trigger for a context window after reserving reply tokens.
pub fn compaction_threshold(context_window_tokens: u64, max_output_tokens: u64) -> u64 {
    let usable = context_window_tokens
        .saturating_sub(max_output_tokens)
        .max(1);
    (usable / 5 * 4 + usable % 5 * 4 / 5).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserves_output_before_applying_the_trigger_ratio() {
        assert_eq!(compaction_threshold(256_000, 16_000), 192_000);
        assert_eq!(compaction_threshold(1, 2), 1);
    }
}
