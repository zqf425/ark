//! Static tool metadata (design §7.3, appendix C).
//!
//! The table is data, not a `match` in three places: the registry, the sandbox
//! policy and `GET /v1/runtime/tools` all read the same rows.

use ark_ports::SandboxDecision;

/// One builtin tool's static facts.
#[derive(Debug, Clone, Copy)]
pub struct ToolMeta {
    /// Wire name, e.g. `read`.
    pub name: &'static str,
    /// One-line description used in the JSON schema.
    pub description: &'static str,
    /// Decision applied when the policy has no stricter opinion.
    pub baseline: SandboxDecision,
}

/// The builtin catalogue, in canonical (alphabetical) order.
///
/// Order is part of the contract: the schema fingerprint and the prompt prefix
/// must be byte-identical between turns, so this array is the single source of
/// the ordering.
///
/// `delegate_task` is listed here even though it is not part of
/// [`crate::exec::tools::builtins`], because the sandbox policy and
/// `GET /v1/runtime/tools` read this table: an unlisted tool would silently be
/// treated as "unknown, so needs approval" and delegation would always ask.
pub const TOOL_METAS: [ToolMeta; 14] = [
    ToolMeta {
        name: "bash",
        description: "Run one POSIX shell command inside the workspace with a hard timeout (Git Bash on Windows)",
        baseline: SandboxDecision::NeedsApproval,
    },
    ToolMeta {
        name: "bash_kill",
        description: "Terminate one background shell task started with bash_session; idempotent. Takes a bash_session task id, not a delegate_task child run id",
        baseline: SandboxDecision::NeedsApproval,
    },
    ToolMeta {
        name: "bash_output",
        description: "Read new output of one background shell task and its running/finished state. Takes a bash_session run_in_background task id only: a delegate_task child run id is a different namespace and is rejected here",
        baseline: SandboxDecision::ReadOnly,
    },
    ToolMeta {
        name: "bash_session",
        description: "Run one POSIX shell command in the persistent session; a leading cd advances the session directory, and run_in_background detaches the command into a pollable task (Git Bash on Windows)",
        baseline: SandboxDecision::NeedsApproval,
    },
    ToolMeta {
        name: "delegate_task",
        description: "Delegate one bounded sub-task to a child run; background dispatch returns a child run id and delivers the final answer through a completion notice, while foreground dispatch waits for the answer. That child run id is not a shell task id: it cannot be polled with bash_output/bash_kill, only a bash_session run_in_background task id can",
        // Delegation itself writes nothing: the child's own tools carry their
        // own sandbox decisions, and the runtime enforces the concurrency budget.
        baseline: SandboxDecision::ReadOnly,
    },
    ToolMeta {
        name: "edit",
        description: "Replace an exact string in one file",
        baseline: SandboxDecision::WorkspaceWrite,
    },
    ToolMeta {
        name: "find",
        description: "Find files whose name matches a glob below a directory",
        baseline: SandboxDecision::ReadOnly,
    },
    ToolMeta {
        name: "grep",
        description: "Search file contents for a pattern",
        baseline: SandboxDecision::ReadOnly,
    },
    ToolMeta {
        name: "ls",
        description: "List one directory level",
        baseline: SandboxDecision::ReadOnly,
    },
    ToolMeta {
        name: "read",
        description: "Read a slice of one file",
        baseline: SandboxDecision::ReadOnly,
    },
    ToolMeta {
        name: "read_tool_output",
        description: "Read a bounded byte range from a previous tool result in this thread",
        baseline: SandboxDecision::ReadOnly,
    },
    ToolMeta {
        name: "request_user_input",
        description: "Ask the user a question and wait for their answer; the agent runtime intercepts this tool, it never executes",
        // The gate, not the sandbox, owns this tool: intercepting before the
        // dispatch plan keeps the approval and user-input semantics separate.
        baseline: SandboxDecision::ReadOnly,
    },
    ToolMeta {
        name: "web_fetch",
        description: "Fetch one public web page through the governed egress and return its text; text and JSON bodies only",
        // A fetch mutates nothing in the workspace; network access itself is
        // governed by the egress bus, not by the sandbox decision.
        baseline: SandboxDecision::ReadOnly,
    },
    ToolMeta {
        name: "write",
        description: "Write a whole file inside the workspace",
        baseline: SandboxDecision::WorkspaceWrite,
    },
];

/// Metadata for `name`, if it is a builtin.
pub fn meta_of(name: &str) -> Option<&'static ToolMeta> {
    TOOL_METAS.iter().find(|meta| meta.name == name)
}

/// Every name in canonical order.
pub fn names() -> Vec<String> {
    TOOL_METAS
        .iter()
        .map(|meta| meta.name.to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_is_sorted_for_a_stable_prefix() {
        let listed = names();
        let mut sorted = listed.clone();
        sorted.sort();
        assert_eq!(listed, sorted, "canonical order must be alphabetical");
    }

    #[test]
    fn every_builtin_has_metadata() {
        for name in names() {
            assert!(meta_of(&name).is_some());
        }
        assert!(meta_of("nope").is_none());
    }

    #[test]
    fn read_tools_stay_read_only() {
        for name in ["read", "ls", "find", "grep"] {
            assert_eq!(meta_of(name).unwrap().baseline, SandboxDecision::ReadOnly);
        }
    }
}
