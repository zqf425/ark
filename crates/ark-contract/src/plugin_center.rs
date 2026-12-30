//! Wire models for the official catalog and its reviewed, pinned packages.
use ark_common::RunId;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
pub struct PluginCenterCatalog {
    pub repository: String,
    pub revision: String,
    pub fetched_at: String,
    pub stale: bool,
    pub plugins: Vec<PluginCenterEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct PluginCenterEntry {
    pub id: String,
    pub name: String,
    pub author: String,
    pub version: String,
    pub description: String,
    pub category: String,
    pub min_ark_version: String,
    pub sha256: String,
    pub directory: String,
    pub tags: Vec<String>,
    pub permissions: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub screenshots: Vec<String>,
    pub has_changelog: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
    pub disabled: bool,
    pub compatible: bool,
    pub update_available: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum PluginCenterAction {
    Install,
    Upgrade,
    Reinstall,
    Downgrade,
}

#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct PluginCenterRequest {
    pub revision: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(optional_fields)]
pub struct PluginCenterPreview {
    pub plugin_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_version: Option<String>,
    pub target_version: String,
    pub kind: PluginCenterAction,
    pub added_permissions: Vec<String>,
    pub removed_permissions: Vec<String>,
    pub disabled: bool,
    pub ticket: RunId,
    pub revision: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct PluginCenterConfirm {
    pub ticket: RunId,
    pub confirm: PluginCenterAction,
    pub accept_permissions: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginCenterAssetQuery {
    pub revision: String,
    pub path: String,
}
