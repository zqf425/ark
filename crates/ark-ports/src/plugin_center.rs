//! Host-only plugin distribution. No service handle is exposed to app code.
use ark_common::Result;
use ark_contract::{
    PluginCenterCatalog, PluginCenterConfirm, PluginCenterEntry, PluginCenterPreview,
    PluginHostReport,
};
use async_trait::async_trait;

pub enum CenterFile {
    Readme,
    Changelog,
    Image(String),
    Package,
}

#[async_trait]
pub trait PluginCenterService: Send + Sync {
    /// Return Result<PluginCenterCatalog> for a refresh flag (bool).
    async fn catalog(&self, refresh: bool) -> Result<PluginCenterCatalog>;

    /// Look up id and index revision (&str), returning Result<PluginCenterEntry>.
    async fn entry(&self, id: &str, revision: &str) -> Result<PluginCenterEntry>;

    /// Read a catalog-owned CenterFile at id and revision (&str) as Result<Vec<u8>>.
    async fn file(&self, id: &str, revision: &str, file: CenterFile) -> Result<Vec<u8>>;

    /// Review the package by id and revision (&str) as Result<PluginCenterPreview>.
    async fn preview(&self, id: &str, revision: &str) -> Result<PluginCenterPreview>;

    /// Apply a PluginCenterConfirm to id (&str), returning Result<PluginHostReport>.
    async fn confirm(&self, id: &str, request: PluginCenterConfirm) -> Result<PluginHostReport>;
}
