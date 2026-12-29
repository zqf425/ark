//! Wire protocol for a reviewed local package and its single-use confirmation.
use ark_common::RunId;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum PluginUpgradeKind {
    Upgrade,
    Reinstall,
    Downgrade,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct PluginUpgradePreview {
    pub plugin_id: String,
    pub current_version: String,
    pub target_version: String,
    pub kind: PluginUpgradeKind,
    pub added_permissions: Vec<String>,
    pub removed_permissions: Vec<String>,
    pub disabled: bool,
    pub ticket: RunId,
}

#[derive(Clone, Debug, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct PluginUpgradeRequest {
    pub ticket: RunId,
    pub confirm: PluginUpgradeKind,
    pub accept_permissions: bool,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct PluginUninstallOptions {
    #[serde(default)]
    pub delete_data: bool,
}
