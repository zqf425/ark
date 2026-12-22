//! Canonical JSON schemas for the builtin tools (design §7.3).
//!
//! Each schema is built once and leaked into a `OnceLock`, so `Tool::schema`
//! can hand out a `&'static Value` without locking on every model round. The
//! fingerprint is computed from the canonical encoding, which is what keeps the
//! prompt-cache prefix byte-stable between turns.

use std::sync::OnceLock;

/// Canonical encoding: object keys sorted, no whitespace.
pub fn canonical(value: &serde_json::Value) -> String {
    let sorted = sort_value(value);
    serde_json::to_string(&sorted).unwrap_or_default()
}

fn sort_value(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = serde_json::Map::new();
            for key in keys {
                out.insert(key.clone(), sort_value(&map[key]));
            }
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(sort_value).collect())
        }
        other => other.clone(),
    }
}

/// Stable 64-bit FNV-1a fingerprint of the canonical schema text.
pub fn fingerprint(schema: &serde_json::Value) -> u64 {
    fingerprint_text(&canonical(schema))
}

/// FNV-1a over bytes. Stable across runs, unlike `DefaultHasher`.
pub fn fingerprint_text(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn object(properties: serde_json::Value, required: &[&str]) -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

fn read_schema() -> serde_json::Value {
    let mut schema = object(
        serde_json::json!({
            "path": { "type": "string", "description": "File path, absolute or relative to the workspace" },
            "offset": { "type": "integer", "minimum": 0, "description": "First line to read (0-based)" },
            "limit": { "type": "integer", "minimum": 1, "description": "Maximum number of lines" },
        }),
        &["path"],
    );
    // The registry forwards this to the model's function description. Naming
    // the parallel-safe peers matters: models that were never told otherwise
    // serialize every lookup, one round-trip of model latency per call.
    schema["description"] = serde_json::json!(
        "Read a slice of one file. Parallel-safe: issue it together with other \
         independent read/ls/find/grep calls in the same turn."
    );
    schema
}

fn read_tool_output_schema() -> serde_json::Value {
    let mut schema = object(
        serde_json::json!({
            "item_id": { "type": "string", "description": "ToolCall item id from the truncation receipt" },
            "offset_bytes": { "type": "integer", "minimum": 0, "description": "UTF-8 byte offset; defaults to 0" },
            "max_bytes": { "type": "integer", "minimum": 1, "description": "Maximum bytes to return; defaults to 8192 and capped at 32768" },
        }),
        &["item_id"],
    );
    schema["description"] = serde_json::json!(
        "Read a bounded byte range from a previous tool result in this thread. \
         Use the item_id and offsets in the truncation receipt; paginate with \
         next_offset when truncated is true."
    );
    schema
}

fn write_schema() -> serde_json::Value {
    let mut schema = object(
        serde_json::json!({
            "path": { "type": "string", "description": "File path inside the workspace" },
            "content": { "type": "string", "description": "Complete new file content" },
        }),
        &["path", "content"],
    );
    // `write`/`edit` are `Exclusive` (`Tool::concurrency`), so two of them
    // never run at once — the description must not claim otherwise. What it can
    // honestly say is that they may share one model turn, which is where the
    // actual saving is: one model round instead of one per file.
    schema["description"] = serde_json::json!(
        "Write a whole file inside the workspace. Several independent writes may \
         be issued in one turn; they are applied in submission order, so do not \
         rely on two of them observing each other's output."
    );
    schema
}

fn edit_schema() -> serde_json::Value {
    let mut schema = object(
        serde_json::json!({
            "path": { "type": "string", "description": "File path inside the workspace" },
            "old_string": { "type": "string", "description": "Exact text to replace" },
            "new_string": { "type": "string", "description": "Replacement text" },
            "replace_all": { "type": "boolean", "description": "Replace every occurrence" },
        }),
        &["path", "old_string", "new_string"],
    );
    schema["description"] = serde_json::json!(
        "Replace an exact string in one file. Several independent edits may be \
         issued in one turn; they are applied in submission order, so each \
         `old_string` must match the file as the earlier edits left it."
    );
    schema
}

fn ls_schema() -> serde_json::Value {
    let mut schema = object(
        serde_json::json!({
            "path": { "type": "string", "description": "Directory path, defaults to the workspace root" },
            "limit": { "type": "integer", "minimum": 1, "description": "Maximum entries" },
        }),
        &[],
    );
    schema["description"] = serde_json::json!(
        "List one directory level. Parallel-safe: issue it together with other \
         independent read/ls/find/grep calls in the same turn."
    );
    schema
}

fn find_schema() -> serde_json::Value {
    let mut schema = object(
        serde_json::json!({
            "pattern": { "type": "string", "description": "Glob such as *.rs or src/**/*.ts" },
            "path": { "type": "string", "description": "Directory to search below" },
            "limit": { "type": "integer", "minimum": 1, "description": "Maximum results" },
        }),
        &["pattern"],
    );
    schema["description"] = serde_json::json!(
        "Find files whose name matches a glob below a directory. Parallel-safe: \
         issue it together with other independent read/ls/find/grep calls in the \
         same turn."
    );
    schema
}

fn grep_schema() -> serde_json::Value {
    let mut schema = object(
        serde_json::json!({
            "pattern": { "type": "string", "description": "Plain text to search for (no regex engine; see `literal`)" },
            "path": { "type": "string", "description": "Directory or file to search" },
            "glob": { "type": "string", "description": "Only search files matching this glob" },
            "ignore_case": { "type": "boolean", "description": "Case-insensitive match" },
            "literal": { "type": "boolean", "description": "Search for the pattern as exact text; required to search needles that contain regex metacharacters" },
            "context": { "type": "integer", "minimum": 0, "description": "Context lines around a match" },
            "limit": { "type": "integer", "minimum": 1, "description": "Maximum matching lines" },
        }),
        &["pattern"],
    );
    schema["description"] = serde_json::json!(
        "Search file contents for a pattern. Parallel-safe: issue it together \
         with other independent read/ls/find/grep calls in the same turn."
    );
    schema
}

fn bash_schema() -> serde_json::Value {
    let mut schema = object(
        serde_json::json!({
            "command": { "type": "string", "description": "Shell command to run" },
            "timeout_ms": { "type": "integer", "minimum": 1, "description": "Hard timeout in milliseconds" },
            "cwd": { "type": "string", "description": "Working directory inside the workspace" },
        }),
        &["command"],
    );
    // `bash` is `Isolated`, which the port defines as *process* isolation: two
    // shells cannot corrupt each other's memory, but the port states plainly
    // that "the workspace itself is not isolated". Any command that writes the
    // tree (`git commit`, `npm install`, `cat > f`, `rm`) therefore still races
    // a peer, and `ToolCallRequest::resource()` returns `None` for `bash`, so
    // the planner cannot detect the conflict and will batch them regardless.
    // The description must not claim more than that: it names read-only
    // inspection as the safe case and keeps every write serial.
    schema["description"] = serde_json::json!(
        "Run one POSIX shell command inside the workspace with a hard timeout \
         (Git Bash on Windows). Read-only inspection commands (grep/ls/cat/\
         git log/stat/wc) are safe to issue as several calls in one turn and \
         run concurrently. Anything that writes the workspace (git commit, \
         npm/cargo install, redirection, rm/mv/cp, running a script that \
         mutates files) must be issued alone, one call per turn: concurrent \
         writes race and the workspace is not isolated."
    );
    schema
}

fn bash_session_schema() -> serde_json::Value {
    object(
        serde_json::json!({
            "command": { "type": "string", "description": "Shell command to run in the persistent session; a leading `cd <dir>` advances the session working directory for later calls (a target containing an unexpanded `$` variable is not tracked; environment variables are NOT persisted across calls)" },
            "timeout_ms": { "type": "integer", "minimum": 1, "description": "Hard timeout in milliseconds; ignored when run_in_background is true" },
            "run_in_background": { "type": "boolean", "description": "Start the command detached and return a shell task id immediately; poll output with bash_output" },
        }),
        &["command"],
    )
}

fn bash_output_schema() -> serde_json::Value {
    object(
        serde_json::json!({
            "task_id": { "type": "string", "description": "Background shell task id returned by bash_session with run_in_background=true. Only that namespace is accepted: a delegate_task child run id is not a shell task id and is rejected here; a child's answer arrives in a completion notice instead" },
        }),
        &["task_id"],
    )
}

fn bash_kill_schema() -> serde_json::Value {
    object(
        serde_json::json!({
            "task_id": { "type": "string", "description": "Background shell task id from bash_session with run_in_background=true to terminate (not a delegate_task child run id); killing an already-finished task is a no-op" },
        }),
        &["task_id"],
    )
}

fn delegate_task_schema() -> serde_json::Value {
    object(
        serde_json::json!({
            "prompt": { "type": "string", "description": "The complete task for the child run; it sees only this, so state the goal and the boundaries" },
            "label": { "type": "string", "description": "Short human label shown in the parent thread" },
            "model": { "type": "string", "description": "Model override; defaults to the parent turn's model. A model outside the provider's inventory is rejected at dispatch with the list of served models, so pass a `provider_id` that actually serves this model id" },
            "provider_id": { "type": "string", "description": "Provider override; defaults to the parent turn's provider. `model` and `provider_id` are a pair: overriding only the model keeps the parent's provider, which fails when that provider does not serve the model" },
            "autonomy": { "type": "string", "enum": autonomy_values_for_schema(), "description": "Permission override; defaults to the parent thread's permission" },
            "background": { "type": "boolean", "description": "Force the dispatch mode: true returns after the child is queued and keeps it running under the runtime supervisor, false waits for the child's final answer. Absent means the configured default (subagents.default_background, usually background). The id returned in background mode is a sub-agent child run id, not a shell task id: never poll it with bash_output or bash_kill, the child's answer arrives in a completion notice." },
            "resumeChildId": { "type": "string", "description": "Continue this interrupted child on its existing session instead of creating a new child. `prompt` is then the next message for that session: the child keeps its earlier turns and your message is appended after them, so it never re-runs the original task" },
        }),
        &["prompt"],
    )
}

fn request_user_input_schema() -> serde_json::Value {
    object(
        serde_json::json!({
            "prompt": { "type": "string", "description": "The question shown to the user" },
        }),
        &["prompt"],
    )
}

fn web_fetch_schema() -> serde_json::Value {
    object(
        serde_json::json!({
            "url": { "type": "string", "description": "Absolute https URL of a public web page" },
        }),
        &["url"],
    )
}

macro_rules! static_schema {
    ($fn_name:ident, $builder:ident) => {
        pub fn $fn_name() -> &'static serde_json::Value {
            static CELL: OnceLock<serde_json::Value> = OnceLock::new();
            CELL.get_or_init($builder)
        }
    };
}

static_schema!(read, read_schema);
static_schema!(read_tool_output, read_tool_output_schema);
static_schema!(write, write_schema);
static_schema!(edit, edit_schema);
static_schema!(ls, ls_schema);
static_schema!(find, find_schema);
static_schema!(grep, grep_schema);
static_schema!(bash, bash_schema);
static_schema!(bash_session, bash_session_schema);
static_schema!(bash_output, bash_output_schema);
static_schema!(bash_kill, bash_kill_schema);
static_schema!(delegate_task, delegate_task_schema);
static_schema!(request_user_input, request_user_input_schema);
static_schema!(web_fetch, web_fetch_schema);

/// Schema for `name`, or `None` when it is not a builtin.
pub fn schema_of(name: &str) -> Option<&'static serde_json::Value> {
    match name {
        "bash" => Some(bash()),
        "delegate_task" => Some(delegate_task()),
        "edit" => Some(edit()),
        "find" => Some(find()),
        "grep" => Some(grep()),
        "ls" => Some(ls()),
        "read" => Some(read()),
        "read_tool_output" => Some(read_tool_output()),
        "request_user_input" => Some(request_user_input()),
        "web_fetch" => Some(web_fetch()),
        "write" => Some(write()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_encoding_sorts_keys() {
        let a = serde_json::json!({ "b": 1, "a": 2 });
        let b = serde_json::json!({ "a": 2, "b": 1 });
        assert_eq!(canonical(&a), canonical(&b));
        assert_eq!(canonical(&a), "{\"a\":2,\"b\":1}");
    }

    #[test]
    fn fingerprints_are_stable_across_calls() {
        assert_eq!(fingerprint(read()), fingerprint(read()));
        assert_ne!(fingerprint(read()), fingerprint(write()));
    }

    #[test]
    fn every_builtin_schema_declares_an_object_with_required_fields() {
        for name in ["bash", "edit", "find", "grep", "ls", "read", "write"] {
            let schema = schema_of(name).unwrap();
            assert_eq!(schema["type"], "object");
            assert!(schema["properties"].is_object(), "{name} has no properties");
        }
    }

    #[test]
    fn unknown_tool_has_no_schema() {
        assert!(schema_of("nope").is_none());
    }

    /// `grep` has no regex engine: a pattern carrying ERE metacharacters is
    /// refused unless `literal: true`. The model only sees this schema, so a
    /// `pattern` that advertises "regular expression" makes it issue patterns
    /// the tool then rejects. One session paid five failed `grep` calls (and
    /// repeated the same refusal three times) for that mismatch, so the
    /// pattern description must not promise regex support.
    #[test]
    fn grep_schema_does_not_promise_regex_support() {
        let schema = schema_of("grep").unwrap();
        let pattern = schema["properties"]["pattern"]["description"]
            .as_str()
            .unwrap_or_default();
        assert!(
            !pattern.to_lowercase().contains("regular expression"),
            "grep refuses regex patterns; its schema must not advertise them: {pattern}"
        );
        let literal = schema["properties"]["literal"]["description"]
            .as_str()
            .unwrap_or_default();
        assert!(
            literal.contains("regex metacharacters"),
            "the escape hatch must stay visible next to the pattern: {literal}"
        );
    }

    /// The model only learns a tool's concurrency by reading its description;
    /// the harness cannot batch what the model never issues in one turn.
    ///
    /// `bash` is deliberately *not* in the `Parallel-safe` list. Its port
    /// declaration is `Isolated`, which covers process isolation only — the
    /// workspace is not isolated — and `ToolCallRequest::resource()` returns
    /// `None` for `bash`, so the planner batches two shells writing the same
    /// tree without noticing. Only the model can tell a read from a write, so
    /// the description has to split the two cases instead of promising
    /// blanket concurrency.
    #[test]
    fn descriptions_declare_the_concurrency_class_the_policy_applies() {
        for name in ["read", "ls", "find", "grep"] {
            let description = schema_of(name).unwrap()["description"]
                .as_str()
                .unwrap_or_default();
            assert!(
                description.contains("Parallel-safe"),
                "{name} only reads and must say so: {description}"
            );
        }
        for name in ["write", "edit"] {
            let description = schema_of(name).unwrap()["description"]
                .as_str()
                .unwrap_or_default();
            assert!(
                !description.contains("Parallel-safe"),
                "{name} is Exclusive and must not claim parallel safety: {description}"
            );
        }
        let bash = schema_of("bash").unwrap()["description"]
            .as_str()
            .unwrap_or_default();
        assert!(
            !bash.contains("Parallel-safe"),
            "bash is only process-isolated; a blanket parallel claim would \
             invite concurrent writes: {bash}"
        );
        assert!(
            bash.contains("Read-only") && bash.contains("must be issued alone"),
            "bash must separate its read-only case from its write case: {bash}"
        );
    }

    #[test]
    fn fnv_is_deterministic() {
        assert_eq!(fingerprint_text("abc"), fingerprint_text("abc"));
        assert_ne!(fingerprint_text("abc"), fingerprint_text("abd"));
    }
}

/// The `autonomy` enum values shown to the model, derived from the shared
/// vocabulary so a new level is immediately usable through `delegate_task`.
fn autonomy_values_for_schema() -> Vec<&'static str> {
    ark_common::Autonomy::ALL
        .iter()
        .map(|level| level.as_str())
        .collect()
}

#[cfg(test)]
mod schema_tests {

    #[test]
    fn the_delegate_schema_offers_every_autonomy_level() {
        let schema = super::schema_of("delegate_task").expect("delegate_task is a builtin");
        let enum_values: Vec<&str> = schema["properties"]["autonomy"]["enum"]
            .as_array()
            .expect("enum array")
            .iter()
            .map(|value| value.as_str().expect("string value"))
            .collect();
        assert_eq!(
            enum_values,
            ark_common::Autonomy::ALL
                .iter()
                .map(|level| level.as_str())
                .collect::<Vec<_>>()
        );
    }

    /// The tool catalogue is the first place a model can learn that a child run
    /// id is not a shell task id; the descriptions must say so, not only the
    /// runtime error.
    #[test]
    fn the_shell_task_and_child_run_id_namespaces_are_documented_in_the_schemas() {
        let output = super::bash_output();
        let kill = super::bash_kill();
        let delegate = super::delegate_task();
        assert!(
            output["properties"]["task_id"]["description"]
                .as_str()
                .is_some_and(|text| text.contains("delegate_task")),
            "{output}"
        );
        assert!(
            kill["properties"]["task_id"]["description"]
                .as_str()
                .is_some_and(|text| text.contains("delegate_task")),
            "{kill}"
        );
        assert!(
            delegate["properties"]["background"]["description"]
                .as_str()
                .is_some_and(
                    |text| text.contains("bash_output") && text.contains("completion notice")
                ),
            "{delegate}"
        );
    }
}
