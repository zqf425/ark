//! Each role is an isolated, read-only child invocation of the existing reactor.
//! Model output never executes. The host validates change proposals separately.
use super::*;
use ark_agent::{
    DenyAllGates, MemoryWriter, Reactor, ReactorConfig, ToolCallRequest, ToolRunner, TurnEvents,
    TurnMachine,
};
use ark_common::TurnId;
use ark_ports::{ModelMessage, SandboxDecision, SandboxPolicy, ToolOutput};
use serde_json::json;
use std::path::PathBuf;

struct Reader {
    root: PathBuf,
    original: files::Snapshot,
    artifacts: BTreeMap<String, String>,
}

fn tools() -> Vec<serde_json::Value> {
    [
        ("list_files","List a directory by relative path. Use . for the project root."),
        ("read_file","Read one regular UTF-8 project file by relative path."),
        ("read_original","Read the original pre-implementation version of an approved file."),
        ("read_artifact","Read an available document of this ticket by name."),
    ].into_iter().map(|(name,description)|json!({
        "name":name,"description":description,
        "parameters":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}
    })).collect()
}

impl SandboxPolicy for Reader {
    fn decide(&self, name: &str, _: &ark_ports::ToolArgs) -> SandboxDecision {
        if matches!(
            name,
            "list_files" | "read_file" | "read_original" | "read_artifact"
        ) {
            SandboxDecision::ReadOnly
        } else {
            SandboxDecision::Deny
        }
    }
}

#[async_trait::async_trait]
impl ToolRunner for Reader {
    async fn execute(&self, call: &ToolCallRequest) -> Result<ToolOutput> {
        if call.sandbox != Some(SandboxDecision::ReadOnly) {
            return Ok(ToolOutput::err("read only"));
        }
        let path = call.arguments["path"].as_str().unwrap_or_default();
        let data = match call.tool.as_str() {
            "list_files" => files::list(&self.root, path).ok(),
            "read_file" => files::source(&self.root, path).ok().flatten(),
            "read_original" => self.original.get(path).cloned().flatten(),
            "read_artifact" => self.artifacts.get(path).cloned(),
            _ => None,
        };
        Ok(match data {
            Some(text) if text.len() as u64 <= files::FILE_LIMIT => ToolOutput::ok(text),
            Some(_) => ToolOutput::err("file too large for safe full-text processing"),
            None => ToolOutput::err("file not found or access denied"),
        })
    }
}

fn input(run: &Run) -> Result<String> {
    let detail = &run.detail;
    let summary = &detail.summary;
    let task = run.tasks.get(summary.task_index as usize);
    let current = match summary.stage.as_str() {
        "implement" => task.map(|t| t.paths.as_slice()).unwrap_or_default(),
        "fix" => &detail.scope,
        _ => &[],
    };
    let mut docs = BTreeMap::new();
    for name in [
        "spec.md",
        "context.md",
        "design.md",
        "tasks.json",
        "verify.md",
        "review.md",
    ] {
        if let Some(text) = detail.documents.get(name) {
            docs.insert(name, ark_common::truncate_utf8(text, 8000));
        }
    }
    Ok(serde_json::to_string(&json!({
        "role":summary.stage, "ticket":summary.ticket,"revision":summary.revision,
        "request":detail.intake,"feedback":run.feedback,
        "task":task,"allowedPaths":current,"testCommand":detail.test_command,
        "documents":docs, "artifacts":detail.documents.keys().collect::<Vec<_>>(),
        "instruction":"Perform only the assigned role. Read the current files before proposing changes. Use read_artifact for full documents. Respond in the user's language and the required format."
    }))?)
}

pub(super) async fn invoke(
    state: &AppState,
    code: &AppCode,
    run: &Run,
    cancel: CancelToken,
) -> Result<String> {
    let role = code
        .roles
        .get(&run.detail.summary.stage)
        .ok_or_else(|| ArkError::validation("missing code role"))?;
    let events = TurnEvents::new(run.detail.thread_id, TurnId::new());
    let mut agent = state
        .runner
        .plugin_agent(events.thread_id, events.turn_id, false)?;
    let model = agent
        .model
        .ok_or_else(|| ArkError::model("no model configured"))?;
    let reader = Arc::new(Reader {
        root: run.root(),
        original: run.original.clone(),
        artifacts: run.detail.documents.clone(),
    });
    agent.seed.messages = vec![ModelMessage::system(format!("{}\n\n{}", code.skill, role))];
    agent.seed.dynamic_tail.clear();
    agent.seed.tools = tools();
    agent.seed.max_tokens = Some(agent.seed.max_tokens.unwrap_or(8192).min(8192));
    agent.limits.max_rounds = agent.limits.max_rounds.min(16);
    agent.limits.max_tool_calls = agent.limits.max_tool_calls.min(36);
    agent.limits.max_tokens = agent.limits.max_tokens.min(160000);
    let mut reactor = Reactor::new(ReactorConfig {
        model,
        sandbox: reader.clone(),
        tools: reader,
        gates: Arc::new(DenyAllGates),
        writer: Arc::new(MemoryWriter::for_turn(events.clone())),
        events,
        cancel,
        seed: agent.seed,
        machine: TurnMachine::new(agent.limits),
        chunk_buffer: 32,
        concurrency: None,
        steer_attachment_resolver: None,
    });
    reactor.push_user(input(run)?);
    crate::service::plugin_agent::model_answer(&mut reactor).await
}
