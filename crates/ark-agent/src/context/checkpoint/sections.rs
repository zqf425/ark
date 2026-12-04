/// Which `[section]` a prior checkpoint's lines belong to while absorbing it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CheckpointSection {
    None,
    UserRequests,
    Entries,
    Failures,
    ResolvedFailures,
    ToolEvidence,
    Identifiers,
}

pub(super) fn recent<T>(items: &[T], limit: usize) -> std::slice::Iter<'_, T> {
    let start = items.len().saturating_sub(limit);
    items[start..].iter()
}

pub(super) fn recent_refs<'a, T>(items: &[&'a T], limit: usize) -> Vec<&'a T> {
    let start = items.len().saturating_sub(limit);
    items[start..].to_vec()
}
