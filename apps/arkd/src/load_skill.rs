//! The model-facing `load_skill` tool belongs in the composition root: it uses
//! the concrete skill runtime without making `ark-tool` depend on `ark-skills`.

use std::sync::{Arc, LazyLock};

use ark_common::Result;
use ark_ports::{Tool, ToolArgs, ToolContext, ToolOutput};
use async_trait::async_trait;
use serde_json::{json, Value};

static LOAD_SKILL_SCHEMA: LazyLock<Value> = LazyLock::new(|| {
    json!({
        "type": "object",
        "description": "Load the full instructions for one available skill. \
    The result is prefixed with the skill's on-disk directory line.",
        "properties": {
            "skill_id": {
                "type": "string",
                "description": "The skill id from the skills catalog."
            }
        },
        "required": ["skill_id"],
        "additionalProperties": false
    })
});

/// Loads a discovered skill's instructions for the model.
pub struct LoadSkillTool {
    skills: Arc<ark_skills::SkillRuntime>,
}

impl LoadSkillTool {
    /// Create a tool backed by the process-wide skill snapshot.
    pub fn new(skills: Arc<ark_skills::SkillRuntime>) -> Self {
        Self { skills }
    }
}

#[async_trait]
impl Tool for LoadSkillTool {
    fn name(&self) -> &'static str {
        "load_skill"
    }

    fn schema(&self) -> &'static Value {
        &LOAD_SKILL_SCHEMA
    }

    async fn execute(&self, _ctx: &ToolContext, args: ToolArgs) -> Result<ToolOutput> {
        let Some(skill_id) = args
            .get_str("skill_id")
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            return Ok(ToolOutput::err(
                "load_skill requires a non-empty `skill_id`",
            ));
        };
        match self.skills.instruction(skill_id) {
            Some(body) => {
                // 正文可能引用 skill 自身目录内的脚本/资产；不带目录时模型只能
                // 全盘猜测路径，因此命中时在正文前显式告知包 root。
                let root = self
                    .skills
                    .summaries()
                    .iter()
                    .find(|summary| summary.id == skill_id)
                    .map(|summary| summary.root.clone());
                let text = match root {
                    Some(root) => format!("Skill directory: {root}\n\n{body}"),
                    None => body,
                };
                Ok(ToolOutput::ok(text))
            }
            None => {
                let available = self
                    .skills
                    .summaries()
                    .into_iter()
                    .map(|skill| skill.id)
                    .collect::<Vec<_>>();
                let listed = if available.is_empty() {
                    "(none)".to_string()
                } else {
                    available.join(", ")
                };
                Ok(ToolOutput::err(format!(
                    "skill `{skill_id}` is unavailable; available ids: {listed}"
                )))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ark_ports::{SandboxDecision, Tool, ToolArgs, ToolContext};
    use std::collections::BTreeMap;
    use std::fs;
    use std::sync::Arc;

    use super::LoadSkillTool;

    /// A fresh random skills root, removed when the guard drops.
    ///
    /// `tempfile` names it uniquely, so parallel tests never share a skill tree.
    struct TestDir(tempfile::TempDir);

    impl TestDir {
        fn new() -> Self {
            let dir = tempfile::Builder::new()
                .prefix("arkd-load-skill-")
                .tempdir()
                .expect("create test directory");
            Self(dir)
        }

        fn path(&self) -> &std::path::Path {
            self.0.path()
        }
    }

    fn runtime_with_skill() -> Arc<ark_skills::SkillRuntime> {
        let dir = TestDir::new();
        let skill = dir.path().join("inspect");
        fs::create_dir_all(&skill).unwrap();
        fs::write(
            skill.join("skill.json"),
            r#"{"id":"inspect","name":"Inspect"}"#,
        )
        .unwrap();
        fs::write(skill.join("SKILL.md"), "Read the repository first.").unwrap();
        let config = ark_skills::SkillsConfig {
            roots: vec![dir.path().to_path_buf()],
            workspace_dirs: Vec::new(),
            ..ark_skills::SkillsConfig::default()
        };
        Arc::new(ark_skills::SkillRuntime::fixed(
            config,
            dir.path().to_path_buf(),
        ))
    }

    /// A tool context whose workspace is `workspace`, so a test never points
    /// the tool at a directory another test is using.
    fn context(workspace: &std::path::Path) -> ToolContext {
        ToolContext {
            thread_id: ark_common::ThreadId::new(),
            turn_id: ark_common::TurnId::new(),
            workspace: workspace.to_path_buf(),
            sandbox: SandboxDecision::ReadOnly,
            env: BTreeMap::new(),
        }
    }

    #[tokio::test]
    async fn load_skill_returns_the_instruction_body_for_a_known_id() {
        let workspace = tempfile::tempdir().expect("temp dir is creatable");
        let runtime = runtime_with_skill();
        let tool = LoadSkillTool::new(Arc::clone(&runtime));

        let output = tool
            .execute(
                &context(workspace.path()),
                ToolArgs(serde_json::json!({ "skill_id": "inspect" })),
            )
            .await
            .unwrap();

        assert!(output.ok);
        // The directory line lets the model resolve `<SKILL_DIR>/...` style
        // references inside the body without guessing or scanning the disk.
        let root = runtime
            .summaries()
            .into_iter()
            .find(|summary| summary.id == "inspect")
            .map(|summary| summary.root)
            .expect("the loaded skill has a summary");
        assert!(
            output
                .content
                .starts_with(&format!("Skill directory: {root}\n\n")),
            "{}",
            output.content
        );
        assert!(output.content.contains("Read the repository first."));
    }

    #[tokio::test]
    async fn load_skill_lists_available_ids_when_the_requested_id_is_missing() {
        let workspace = tempfile::tempdir().expect("temp dir is creatable");
        let tool = LoadSkillTool::new(runtime_with_skill());

        let output = tool
            .execute(
                &context(workspace.path()),
                ToolArgs(serde_json::json!({ "skill_id": "missing" })),
            )
            .await
            .unwrap();

        assert!(!output.ok);
        assert!(output.content.contains("inspect"), "{}", output.content);
    }
}
