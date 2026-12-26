use super::{tool_evidence::truncate_middle, MAX_FAILURE_LINE_CHARS};

/// Append one failure line, collapsing numeric variants of an entry already
/// present instead of spending a new quota slot on them. Counting misses like
/// `actionCount=27, actual 28` re-fire per module and per rerun; session
/// cb274b9d filled its `[failed attempts]` section with near-duplicates.
///
/// The match key strips any `(repeated xN)` counter first: the same diagnostic arriving
/// through a different channel (tool result vs. an absorbed checkpoint whose
/// entry was already bumped) must still merge, or the counter semantics break
/// down into duplicate entries (review findings S2/S3).
///
/// Takes a `&mut Vec<String>`, a diagnostic `&str` and a `usize` character
/// limit. Updates the list in place and returns `()`.
pub(super) fn push_failure(vec: &mut Vec<String>, line: &str, max_chars: usize) {
    let line = truncate_middle(line, max_chars);
    let key = failure_match_key(&line);
    if let Some(existing) = vec
        .iter_mut()
        .find(|existing| failure_match_key(existing) == key)
    {
        bump_failure_count(existing);
        return;
    }
    vec.push(line);
}

/// Collapse digit runs to a placeholder so numeric variants compare equal —
/// but only in counting contexts (`count=`, `actual 28`, `got 27`). Semantic
/// numbers elsewhere (error codes `A3`/`A4`, HTTP statuses `401`/`500`, asset
/// versions `v2`/`v3`) must stay distinct: they are exactly what tells the
/// next model which case not to repeat (review M3). The trailing `(repeated xN)`
/// counter is stripped first so entries bumped in an earlier generation still
/// match their bare form arriving from another channel (review S2/S3).
///
/// Takes a diagnostic `&str` and returns its normalized `String` key.
pub(super) fn failure_match_key(line: &str) -> String {
    let (bare, _) = strip_failure_counter(line);
    // Raw journal rows and previously rendered rows must converge on the same
    // bounded representation before numeric normalization.
    let lower = truncate_middle(bare, MAX_FAILURE_LINE_CHARS).to_ascii_lowercase();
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
fn bump_failure_count(entry: &mut String) {
    let (text, count) = strip_failure_counter(entry);
    *entry = format!("{text} (repeated x{})", count.max(1) + 1);
}
