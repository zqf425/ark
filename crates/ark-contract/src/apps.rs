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
