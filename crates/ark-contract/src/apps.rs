//! Isolated local application views, commands and replaceable progress snapshots.
use ark_common::RunId;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize, ts_rs::TS)]
pub struct PluginAppView {
    pub instance: RunId,
    pub plugin_id: String,
    pub html: String,
    pub permissions: Vec<String>,
    pub actions: Vec<String>,
}

#[derive(Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct PluginAppSession {
    pub instance: RunId,
}

#[derive(Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct PluginAppRunRequest {
    pub instance: RunId,
    pub action: String,
    #[ts(type = "unknown")]
    pub input: serde_json::Value,
}

#[derive(Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(optional_fields)]
pub struct PluginAppReadRequest {
    pub instance: RunId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_ref: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ts_rs::TS)]
pub struct PluginAppSource {
    pub source_ref: RunId,
    pub title: String,
    pub host: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct PluginAppTask {
    pub task_id: RunId,
    pub phase: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub sources: Vec<PluginAppSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, ts_rs::TS)]
pub struct PluginAppContent {
    pub content: String,
    pub links: Vec<PluginAppSource>,
}

/// Only this projection may cross the sandbox bridge.
#[derive(Clone, Debug, Serialize, Deserialize, ts_rs::TS)]
pub struct CodeRunSummary {
    pub id: RunId,
    pub ticket: String,
    pub stage: String,
    pub status: String,
    pub revision: u32,
    pub task_index: u32,
    pub task_count: u32,
    pub fixes: u32,
    pub max_fixes: u32,
    pub updated_at: String,
}

/// Host-only details, never returned to application JavaScript.
#[derive(Clone, Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct CodeRunDetail {
    pub summary: CodeRunSummary,
    pub thread_id: ark_common::ThreadId,
    pub workspace: String,
    pub intake: String,
    pub test_command: String,
    #[ts(type = "Record<string, string>")]
    pub documents: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub scope: Vec<String>,
    pub rebind: bool,
}

#[derive(Deserialize, Serialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct CodeRunResponse {
    pub runs: Vec<CodeRunSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<CodeRunDetail>,
}

/// Approvals refer to one exact host snapshot. No arbitrary thread or role selection.
#[derive(Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(optional_fields)]
pub struct CodeRunRequest {
    pub instance: RunId,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intake: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feedback: Option<String>,
}
