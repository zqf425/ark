use super::{is_failure_line, MAX_TOOL_EVIDENCE_CHARS};
use ark_ports::{ModelMessage, ToolCallRef};
use serde_json::Value;

/// Largest payload still worth parsing for a JSON summary.
const MAX_JSON_SUMMARY_BYTES: usize = 64 * 1024;

pub(super) fn tool_call_evidence(call: &ToolCallRef) -> String {
    const KEYS: [&str; 7] = ["path", "file", "command", "query", "url", "pattern", "cwd"];
    let mut args = Vec::new();
    for key in KEYS {
        let Some(value) = call.arguments.get(key) else {
            continue;
        };
        let text = match value {
            serde_json::Value::String(value) => value.clone(),
            serde_json::Value::Bool(value) => value.to_string(),
            serde_json::Value::Number(value) => value.to_string(),
            _ => continue,
        };
        args.push(format!("{key}={}", truncate_middle(&text, 80)));
        if args.len() == 4 {
            break;
        }
    }
    if args.is_empty() {
        call.name.clone()
    } else {
        format!("{}({})", call.name, args.join(", "))
    }
}

pub(super) fn tool_signature(call: &ToolCallRef) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in call.name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    for byte in serde_json::to_vec(&call.arguments).expect("tool arguments serialize") {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{}:{hash:016x}", call.name)
}

pub(super) fn tool_result_evidence(message: &ModelMessage) -> Option<String> {
    let content = message.content.trim();
    let leading = content
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    // Only the leading line decides. A successful search or read result often
    // quotes source lines that start with `error`, and dropping the whole
    // evidence row for that loses exactly the output the next model needs; the
    // failure section already carries real diagnostics.
    if is_failure_line(leading) {
        return None;
    }
    let name = truncate_middle(message.name.as_deref().unwrap_or("tool"), 80);
    let summary = tool_result_summary(content);
    let budget = MAX_TOOL_EVIDENCE_CHARS
        .saturating_sub(name.chars().count() + 9)
        .max(1);
    Some(format!(
        "{name} result: {}",
        truncate_middle(&summary, budget)
    ))
}

/// Extract a compact, type-aware view instead of keeping only the first line,
/// which is usually `{` for JSON or a file header for a diff.
fn tool_result_summary(content: &str) -> String {
    // Only a bounded JSON document is worth parsing: building a full `Value`
    // tree for a multi-megabyte payload costs more than the summary it yields,
    // and a payload that does not open with a container cannot parse anyway.
    if content.len() <= MAX_JSON_SUMMARY_BYTES
        && (content.starts_with('{') || content.starts_with('['))
    {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(content) {
            if let Some(summary) = json_result_summary(&value) {
                return summary;
            }
        }
    }
    let lines: Vec<&str> = content
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let significant: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| {
            line.contains("test result:")
                || line.starts_with("diff --git")
                || line.starts_with("+++")
                || line.starts_with("---")
                || line.starts_with("@@")
                || line.to_ascii_lowercase().contains("passed")
        })
        .take(4)
        .collect();
    if !significant.is_empty() {
        return significant.join(" | ");
    }
    match lines.as_slice() {
        [] => String::new(),
        [only] => (*only).to_string(),
        [first, .., last] => format!("{first} | {last}"),
    }
}

fn json_result_summary(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Object(object) => Some(object_summary(object)),
        // An array of records is the shape search and list tools return; the
        // line-based fallback would keep only `[` and `]`.
        serde_json::Value::Array(items) => Some(match items.first().and_then(Value::as_object) {
            Some(first) => format!(
                "json array of {} items; first: {}",
                items.len(),
                object_summary(first)
            ),
            None => format!("json array of {} items", items.len()),
        }),
        _ => None,
    }
}

fn object_summary(object: &serde_json::Map<String, serde_json::Value>) -> String {
    const KEYS: [&str; 12] = [
        "status",
        "ok",
        "error",
        "message",
        "summary",
        "count",
        "total",
        "path",
        "file",
        "exit_code",
        "returncode",
        "command",
    ];
    let mut parts = Vec::new();
    for key in KEYS {
        let Some(value) = object.get(key) else {
            continue;
        };
        let text = match value {
            serde_json::Value::String(text) => text.clone(),
            serde_json::Value::Bool(value) => value.to_string(),
            serde_json::Value::Number(value) => value.to_string(),
            serde_json::Value::Null => "null".to_string(),
            _ => continue,
        };
        parts.push(format!("{key}={text}"));
        if parts.len() == 6 {
            break;
        }
    }
    if parts.is_empty() {
        let len = object.len();
        format!("json object with {len} keys")
    } else {
        parts.join(", ")
    }
}

pub(super) fn truncate_middle(value: &str, max_chars: usize) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() <= max_chars {
        return value.to_string();
    }
    let marker = "[... truncated ...]";
    if max_chars <= marker.chars().count() {
        return marker.chars().take(max_chars).collect();
    }
    let head = max_chars / 4;
    let tail = max_chars - head - marker.chars().count();
    let mut out: String = chars[..head].iter().collect();
    out.push_str(marker);
    out.extend(chars[chars.len() - tail..].iter());
    out
}
