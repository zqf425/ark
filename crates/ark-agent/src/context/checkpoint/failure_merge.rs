use std::collections::{HashMap, HashSet};

use super::{tool_evidence::truncate_middle, MAX_FAILURE_LINE_CHARS};

/// The ordered rows keep the first spelling of a diagnostic. All passes use
/// the same bounded, normalized key, including a later checkpoint absorption.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct FailureLog {
    pub(super) rows: Vec<(String, String)>,
    by_key: HashMap<String, usize>,
}

impl FailureLog {
    /// Add a diagnostic (&str). Absorbed checkpoint rows already include the
    /// occurrences they summarize. Return the cached match key (&str).
    pub(super) fn add(&mut self, line: &str, absorbed: bool) -> &str {
        let (bare, count) = strip_failure_counter(line);
        let mut line = truncate_middle(bare, MAX_FAILURE_LINE_CHARS);
        let key = failure_match_key(&line);
        if count > 1 {
            line.push_str(&format!(" (repeated x{count})"));
        }
        let index = self.insert(key, line, absorbed);
        &self.rows[index].0
    }

    /// Merge an extracted key and diagnostic (String, String), returning the
    /// row index (usize). Absorption restores status without adding occurrences.
    pub(super) fn insert(&mut self, key: String, line: String, absorbed: bool) -> usize {
        if let Some(&index) = self.by_key.get(&key) {
            if !absorbed {
                let (_, incoming) = strip_failure_counter(&line);
                bump_failure_count(&mut self.rows[index].1, incoming.max(1));
            }
            return index;
        }
        let index = self.rows.len();
        self.by_key.insert(key.clone(), index);
        self.rows.push((key, line));
        index
    }
}

/// A successful retry resolves a diagnostic only when no other tool
/// signature still owns it. Track owner counts instead of scanning all other
/// signatures for every line of each successful retry.
#[derive(Default)]
pub(super) struct PendingFailures {
    by_signature: HashMap<String, HashSet<String>>,
    owners: HashMap<String, usize>,
}

impl PendingFailures {
    /// Update pending keys for a signature (String) and its &FailureLog.
    /// Add newly resolved keys to &mut HashSet<String> and return ().
    pub(super) fn observe(
        &mut self,
        signature: String,
        failures: &FailureLog,
        resolved: &mut HashSet<String>,
    ) {
        if !failures.rows.is_empty() {
            let owned = self.by_signature.entry(signature).or_default();
            for (key, _) in &failures.rows {
                if owned.insert(key.clone()) {
                    *self.owners.entry(key.clone()).or_default() += 1;
                }
            }
            return;
        }
        if let Some(keys) = self.by_signature.remove(&signature) {
            for key in keys {
                if let Some(count) = self.owners.get_mut(&key) {
                    *count -= 1;
                    if *count == 0 {
                        self.owners.remove(&key);
                        resolved.insert(key);
                    }
                }
            }
        }
    }
}

/// Collapse digit runs to a placeholder so numeric variants compare equal —
/// but only in counting contexts (`count=`, `actual 28`, `got 27`). Semantic
/// numbers elsewhere (error codes `A3`/`A4`, HTTP statuses `401`/`500`, asset
/// versions `v2`/`v3`) must stay distinct: they are exactly what tells the
/// next model which case not to repeat (review M3).
///
/// Takes a diagnostic `&str` and returns its normalized `String` key.
fn failure_match_key(line: &str) -> String {
    // The caller has already removed the counter and applied the shared
    // head/tail bound before this one normalization pass.
    let lower = line.to_ascii_lowercase();
    let chars: Vec<char> = lower.chars().collect();
    let mut normalized = String::with_capacity(lower.len());
    let mut index = 0usize;
    while index < chars.len() {
        let character = chars[index];
        if !character.is_ascii_digit() {
            normalized.push(character);
            index += 1;
            continue;
        }
        let run_start = index;
        while index < chars.len() && chars[index].is_ascii_digit() {
            index += 1;
        }
        if is_counting_context(&chars, run_start, index) {
            normalized.push('\u{0}');
        } else {
            normalized.extend(&chars[run_start..index]);
        }
    }
    normalized
}

/// Do the digits at `chars[start..end]` sit in a counting context? Scan the
/// two tokens nearest the run: each matches when it *ends* with a counting
/// keyword, so both `count=27` and the compound `actionCount=27` qualify
/// (recheck N2 — a whole-token comparison would silently exclude compound
/// words). CJK forms (`实际 28`, `共17条`) likewise match by suffix. Error
/// codes, HTTP statuses and path versions keep their digits: `ERROR A4`,
/// `HTTP 500`, `v3` carry no counting keyword.
fn is_counting_context(chars: &[char], _start: usize, end: usize) -> bool {
    let is_separator = |c: char| {
        matches!(
            c,
            ' ' | '=' | ':' | ',' | '，' | '、' | '(' | '（' | ')' | '）' | '[' | '【' | '-'
        )
    };
    let counting = |token: &[char]| -> bool {
        let keyword: String = token.iter().collect();
        // Suffix match on purpose: compound words like `actionCount` must
        // trigger the collapse just like a bare `count` (recheck N2).
        keyword.ends_with("count")
            || keyword.ends_with("actual")
            || keyword.ends_with("got")
            || keyword.ends_with("expected")
            || keyword.ends_with("实际")
            || keyword.ends_with("共")
            || keyword.ends_with("行")
    };
    // Split everything before the run into tokens, then check the two tokens
    // nearest the run: `…的 actionCount=27，实际 28` reads `实际` for the
    // second number and `actioncount` for the first. `tokens` is oldest-first.
    let mut tokens: Vec<&[char]> = Vec::new();
    let mut index = 0usize;
    while index < end {
        if is_separator(chars[index]) {
            index += 1;
            continue;
        }
        let start = index;
        while index < end && !is_separator(chars[index]) {
            index += 1;
        }
        tokens.push(&chars[start..index]);
    }
    tokens.iter().rev().take(2).any(|token| counting(token))
}

/// Split a trailing occurrence counter off a failure entry. The counter is
/// always appended by [`bump_failure_count`] as ` (repeated xN)`; the phrase
/// is unique enough that literal data ending in it is not a realistic shape,
/// while a bare `[xN]` suffix collides with ordinary data (review M4's
/// `ERROR: crc mismatch [x86]`). Returns `(text, count)`; `count` is 0 for an
/// uncounted entry.
fn strip_failure_counter(entry: &str) -> (&str, u32) {
    const MARKER: &str = " (repeated x";
    if let Some(open) = entry.rfind(MARKER) {
        let inside = &entry[open + MARKER.len()..];
        if let Some(close) = inside.find(')') {
            if close == inside.len() - 1 {
                if let Ok(count) = inside[..close].parse::<u32>() {
                    if count >= 2 {
                        return (&entry[..open], count);
                    }
                }
            }
        }
    }
    (entry, 0)
}

/// Bump or add the trailing occurrence counter on a collapsed failure entry.
/// A bare entry already represents one occurrence, so the first merge shows
/// `(repeated x2)`; an existing counter increments.
fn bump_failure_count(entry: &mut String, incoming: u32) {
    let (text, count) = strip_failure_counter(entry);
    *entry = format!(
        "{text} (repeated x{})",
        count.max(1).saturating_add(incoming)
    );
}
