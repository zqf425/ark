//! Adapters from the four platform stores to the `ark-ports` capability traits.
//!
//! `ark-server` must not depend on `ark-provider` / `ark-skills` /
//! `ark-workspace` / `ark-mcp` (design §5.2: the boundary talks to ports). This
//! module is the single place that knows both sides, so the wiring stays a
//! straight composition instead of a chain of `if service == ...` branches.
//!
//! Each adapter is deliberately mechanical: it forwards, converts a concrete
//! result into the contract shape, and nothing else. Any real rule lives in the
//! store behind it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ark_common::{ArkError, ArkErrorCode, Result};
use ark_contract::{
    CreateMemoryRequest, McpServerEntry, McpServerListResponse, McpServerTestResponse,
    MemoryDiagnosticsResponse, MemoryEntry, MemoryListResponse, ProviderContextWindow,
    ProviderEntry, ProviderListResponse, ProviderModelCatalogRequest, ProviderModelCatalogResponse,
    ProviderTestRequest, ProviderTestResponse, SkillDiagnostics, SkillTurnResolution,
    ThreadSkillsResponse, UpdateMemoryRequest, WorkspaceDiff, WorkspaceFilePreview,
    WorkspaceStatus, WorkspaceView,
};
use ark_ports::{
    FolderDialogService, LogDirectoryOpener, McpServerService, MemoryService, ModelEndpoint,
    ProviderService, SkillService, Tool, WorkspaceService,
};
use ark_tool::ToolRegistry;

// ---------------------------------------------------------------------------
// Long-term memory
// ---------------------------------------------------------------------------

/// Forwards to `ark-store::MemoryFileStore`.
pub struct MemoryAdapter {
    inner: Arc<ark_store::MemoryFileStore>,
}

impl MemoryAdapter {
    pub fn new(inner: Arc<ark_store::MemoryFileStore>) -> Self {
        Self { inner }
    }
}

impl MemoryService for MemoryAdapter {
    fn list(&self) -> Result<MemoryListResponse> {
        self.inner.list()
    }

    fn create(&self, request: CreateMemoryRequest) -> Result<MemoryEntry> {
        self.inner.create(request)
    }

    fn update(&self, id: &str, request: UpdateMemoryRequest) -> Result<MemoryEntry> {
        self.inner.update(id, request)
    }

    fn delete(&self, id: &str) -> Result<()> {
        self.inner.delete(id)
    }

    fn diagnostics(&self) -> Result<MemoryDiagnosticsResponse> {
        self.inner.diagnostics()
    }
}

// ---------------------------------------------------------------------------
// Providers
// ---------------------------------------------------------------------------

/// Forwards to `ark-provider::ProviderStore`.
pub struct ProviderAdapter {
    inner: Arc<ark_provider::ProviderStore>,
}

impl ProviderAdapter {
    pub fn new(inner: Arc<ark_provider::ProviderStore>) -> Self {
        Self { inner }
    }
}

#[async_trait::async_trait]
impl ProviderService for ProviderAdapter {
    fn list(&self) -> ProviderListResponse {
        self.inner.list()
    }

    fn get(&self, id: &str) -> Result<ProviderEntry> {
        self.inner.get(id)
    }

    fn speech_provider(&self) -> Result<Option<ark_contract::SpeechProvider>> {
        self.inner.speech_provider()
    }

    fn set_default_speech_model(
        &self,
        selection: Option<ark_contract::SpeechModelSelection>,
    ) -> Result<ProviderListResponse> {
        self.inner.set_default_speech_model(selection)
    }

    fn upsert(&self, entry: ProviderEntry, make_default: bool) -> Result<ProviderListResponse> {
        self.inner.upsert(entry, make_default)
    }

    fn delete(&self, id: &str) -> Result<ProviderListResponse> {
        self.inner.delete(id)
    }

    fn set_default(&self, id: &str, model: Option<&str>) -> Result<ProviderListResponse> {
        self.inner.set_default(id, model)
    }

    async fn test(&self, request: ProviderTestRequest) -> ProviderTestResponse {
        self.inner.test(request).await
    }

    async fn models(
        &self,
        request: ProviderModelCatalogRequest,
    ) -> Result<ProviderModelCatalogResponse> {
        self.inner.models(request).await
    }

    fn resolve_endpoint(&self, id: Option<&str>) -> Option<ModelEndpoint> {
        let config = self.inner.resolve(id)?;
        Some(ModelEndpoint {
            provider_id: config.provider_id,
            model: config.model,
            base_url: config.base_url,
            api_key: config.api_key,
            endpoint_format: config.endpoint_format.as_str().to_string(),
            custom_endpoint: config.custom_endpoint,
            max_tokens: config.max_tokens,
            temperature: config.temperature,
            reasoning_effort: config.reasoning_effort,
        })
    }

    fn context_window_for(
        &self,
        id: Option<&str>,
        model: Option<&str>,
    ) -> Option<ProviderContextWindow> {
        self.inner.context_window_for(id, model)
    }
}

// ---------------------------------------------------------------------------
// Skills
// ---------------------------------------------------------------------------

/// Forwards to `ark-skills::SkillRuntime`.
pub struct SkillAdapter {
    inner: Arc<ark_skills::SkillRuntime>,
}

impl SkillAdapter {
    pub fn new(inner: Arc<ark_skills::SkillRuntime>) -> Self {
        Self { inner }
    }
}

impl SkillService for SkillAdapter {
    fn list(&self) -> SkillDiagnostics {
        self.inner.list()
    }

    fn reload(&self) -> SkillDiagnostics {
        self.inner.reload()
    }

    fn thread_view(&self, extra_roots: &[PathBuf]) -> ThreadSkillsResponse {
        self.inner.thread_view(extra_roots)
    }

    fn resolve_for_turn(&self, prompt: &str) -> SkillTurnResolution {
        self.inner.resolve_for_turn(prompt)
    }
}

// ---------------------------------------------------------------------------
// Workspace
// ---------------------------------------------------------------------------

/// Forwards to `ark-workspace::WorkspaceInspector`.
pub struct WorkspaceAdapter {
    inner: Arc<ark_workspace::WorkspaceInspector>,
    roots: Arc<crate::workspace::WorkspaceRoots>,
}

impl WorkspaceAdapter {
    pub fn new(
        inner: Arc<ark_workspace::WorkspaceInspector>,
        roots: Arc<crate::workspace::WorkspaceRoots>,
    ) -> Self {
        Self { inner, roots }
    }
}

impl WorkspaceService for WorkspaceAdapter {
    fn validate(&self, raw: &str) -> Result<PathBuf> {
        self.inner.validate(raw)
    }

    fn status(&self, path: &str) -> WorkspaceStatus {
        self.inner.status(path)
    }

    fn read_file(&self, root: &std::path::Path, path: &str) -> Result<WorkspaceFilePreview> {
        self.inner.read_file(root, path)
    }

    fn view(&self) -> WorkspaceView {
        self.roots.view()
    }

    fn switch(&self, path: &str, active_runs: usize) -> Result<WorkspaceView> {
        let validated = self.inner.validate(path)?;
        self.roots
            .switch(&validated.display().to_string(), active_runs)
    }

    fn diff(&self) -> Result<WorkspaceDiff> {
        self.inner.diff(&self.roots.lease().canonical_root)
    }
}

// ---------------------------------------------------------------------------
// MCP servers
// ---------------------------------------------------------------------------

/// Forwards to `ark-mcp::McpServerRegistry`.
pub struct McpServerAdapter {
    inner: Arc<ark_mcp::McpServerRegistry>,
    tools: Arc<ToolRegistry>,
    /// Live view of the plugin tools. `replace_group` takes the whole `mcp`
    /// group, so every re-discovery must re-merge them or an MCP config change
    /// would evict plugin tools until restart.
    plugin_tools: Arc<dyn Fn() -> Vec<Arc<dyn Tool>> + Send + Sync>,
    /// The child registry, when the runtime has one. Kept in sync with the
    /// parent group so a delegated task still sees the merged MCP tools after
    /// a config-driven re-discovery; `None` in unit tests.
    child_tools: Option<Arc<ToolRegistry>>,
}

impl McpServerAdapter {
    pub fn new(
        inner: Arc<ark_mcp::McpServerRegistry>,
        tools: Arc<ToolRegistry>,
        plugin_tools: Arc<dyn Fn() -> Vec<Arc<dyn Tool>> + Send + Sync>,
    ) -> Self {
        Self {
            inner,
            tools,
            plugin_tools,
            child_tools: None,
        }
    }

    /// Keep the child registry riding the same `mcp` group as the parent.
    ///
    /// Called once at assembly; after it, every `synchronize_tools` pushes the
    /// merged group into both registries, so an MCP config change cannot leave
    /// children with a stale or emptied tool set.
    pub fn with_child_tools(mut self, child_tools: Arc<ToolRegistry>) -> Self {
        self.child_tools = Some(child_tools);
        self
    }

    /// Re-discover and republish the merged group into both registries.
    ///
    /// The two `replace_group` calls are not one transaction: between them the
    /// parent table can be new while the child table is still old. That window
    /// is harmless today because the child's stale set is exactly the
    /// pre-change state, and the second call can only fail when the group-name
    /// protection is broken (mcp tools are always dot-qualified, builtins never
    /// are) — in which case failing loudly is the right outcome. If a future
    /// change ever allows builtin-qualified names into the group, revisit this
    /// ordering before trusting it.
    async fn synchronize_tools(&self) -> Result<()> {
        let mut connected = self.inner.connect_all().await;
        connected.extend((self.plugin_tools)());
        self.tools.replace_group("mcp", connected.clone())?;
        if let Some(child_tools) = &self.child_tools {
            child_tools.replace_group("mcp", connected)?;
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl McpServerService for McpServerAdapter {
    fn list(&self) -> McpServerListResponse {
        self.inner.list()
    }

    async fn upsert(&self, entry: McpServerEntry) -> Result<McpServerListResponse> {
        let response = self.inner.upsert(entry)?;
        self.synchronize_tools().await?;
        Ok(response)
    }

    async fn delete(&self, id: &str) -> Result<McpServerListResponse> {
        let response = self.inner.delete(id)?;
        self.synchronize_tools().await?;
        Ok(response)
    }

    async fn test(&self, id: &str) -> McpServerTestResponse {
        self.inner.test(id).await
    }

    async fn connect_all(&self) -> Vec<Arc<dyn Tool>> {
        self.inner.connect_all().await
    }
}

// ---------------------------------------------------------------------------
// Native folder dialog
// ---------------------------------------------------------------------------

/// Opens the host platform's native folder chooser.
///
/// macOS delegates to `osascript choose folder`: `rfd` can only hop to the
/// AppKit main thread while `NSApplication` is inside `run()`, and arkd's main
/// thread runs the tokio runtime, so an `rfd` dialog panics ("NonWindowed
/// environment"). `osascript` renders the same native chooser from any
/// background process. Other platforms keep `rfd`, which owns its own per-thread
/// COM/GTK setup. Both paths block until the dialog closes — the contract
/// `FolderDialogService` documents — and the HTTP boundary runs them in
/// `spawn_blocking`. No title or start directory is pinned so the dialog
/// behaves like the OS default.
pub struct NativeFolderDialog;

impl FolderDialogService for NativeFolderDialog {
    #[cfg(target_os = "macos")]
    fn pick_folder(&self) -> Option<PathBuf> {
        let output = std::process::Command::new("osascript")
            .arg("-e")
            .arg("POSIX path of (choose folder)")
            .output();
        match output {
            Ok(output) if output.status.success() => {
                let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if path.is_empty() {
                    None
                } else {
                    Some(PathBuf::from(path))
                }
            }
            // Exit -128 is the user cancelling the dialog. The port has no
            // error channel, so environment failures (osascript missing,
            // automation permission denied) are folded into `None` as well —
            // the warn log is what keeps them diagnosable.
            Ok(output) if output.status.code() == Some(-128) => None,
            Ok(output) => {
                tracing::warn!(
                    code = ?output.status.code(),
                    stderr = %String::from_utf8_lossy(&output.stderr),
                    "folder chooser failed; treating as cancelled"
                );
                None
            }
            Err(error) => {
                tracing::warn!(%error, "failed to launch folder chooser; treating as cancelled");
                None
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn pick_folder(&self) -> Option<PathBuf> {
        rfd::FileDialog::new().pick_folder()
    }
}

// ---------------------------------------------------------------------------
// Runtime log directory opener
// ---------------------------------------------------------------------------

/// Reveals the configured runtime log directory in the host file manager.
pub struct NativeLogDirOpener {
    dir: PathBuf,
}

impl NativeLogDirOpener {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn open_log_dir_with(
        &self,
        launch: impl FnOnce(&Path) -> std::io::Result<()>,
    ) -> Result<PathBuf> {
        std::fs::create_dir_all(&self.dir).map_err(|error| {
            ArkError::new(
                ArkErrorCode::InternalError,
                format!(
                    "failed to create log directory {}: {error}",
                    self.dir.display()
                ),
            )
        })?;
        launch(&self.dir).map_err(|error| {
            ArkError::new(
                ArkErrorCode::InternalError,
                format!(
                    "failed to open log directory {}: {error}",
                    self.dir.display()
                ),
            )
        })?;
        Ok(self.dir.clone())
    }
}

impl LogDirectoryOpener for NativeLogDirOpener {
    fn open_log_dir(&self) -> Result<PathBuf> {
        self.open_log_dir_with(|dir| open::that(dir))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_dir_opener_creates_missing_directory_and_returns_it() {
        let temp = tempfile::tempdir().expect("temp dir");
        let log_dir = temp.path().join("nested").join("logs");
        let opener = NativeLogDirOpener::new(log_dir.clone());
        let mut opened = None;

        let returned = opener
            .open_log_dir_with(|dir| {
                opened = Some(dir.to_path_buf());
                Ok(())
            })
            .expect("open succeeds");

        assert!(log_dir.is_dir());
        assert_eq!(returned, log_dir);
        assert_eq!(opened.as_deref(), Some(log_dir.as_path()));
    }

    #[test]
    fn log_dir_opener_maps_open_failure_to_internal_error() {
        let temp = tempfile::tempdir().expect("temp dir");
        let log_dir = temp.path().join("logs");
        let opener = NativeLogDirOpener::new(log_dir);

        let error = opener
            .open_log_dir_with(|_| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "no file manager",
                ))
            })
            .expect_err("open failure");

        assert_eq!(error.code, ArkErrorCode::InternalError);
        assert!(error.message.contains("failed to open log directory"));
        assert!(error.message.contains("no file manager"));
    }

    #[test]
    fn log_dir_opener_maps_create_dir_failure_to_internal_error() {
        let temp = tempfile::tempdir().expect("temp dir");
        let blocker = temp.path().join("not-a-dir");
        std::fs::write(&blocker, b"file").expect("write blocker file");
        let log_dir = blocker.join("logs");
        let opener = NativeLogDirOpener::new(log_dir);

        let error = opener
            .open_log_dir_with(|_| Ok(()))
            .expect_err("create_dir_all over a file must fail");

        assert_eq!(error.code, ArkErrorCode::InternalError);
        assert!(error.message.contains("failed to create log directory"));
    }
}
