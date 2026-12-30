//! Platform capability ports: providers, skills, workspace, MCP servers.
//!
//! These four are *platform* services (design §7.5.4), so `ark-server` must be
//! able to serve them without depending on the crates that implement them. The
//! traits here are that seam: `arkd` wires the concrete stores, the HTTP layer
//! only ever sees these.
//!
//! Shapes are the wire DTOs from `ark-contract`, so a route is a straight
//! pass-through and cannot drift from what the GUI parses.

use ark_common::Result;
use ark_contract::{
    CreateMemoryRequest, McpServerEntry, McpServerListResponse, McpServerTestResponse,
    MemoryDiagnosticsResponse, MemoryEntry, MemoryListResponse, PluginEnableRequest,
    PluginHostReport, PluginProvisionView, ProviderContextWindow, ProviderEntry,
    ProviderListResponse, ProviderModelCatalogRequest, ProviderModelCatalogResponse,
    ProviderTestRequest, ProviderTestResponse, SkillDiagnostics, SkillTurnResolution,
    ThreadSkillsResponse, UpdateMemoryRequest, WorkspaceDiff, WorkspaceFilePreview,
    WorkspaceStatus, WorkspaceView,
};
use async_trait::async_trait;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::bus::UiCapability;
use crate::tool::Tool;

/// Model provider management (design §7.2 / §7.15).
#[async_trait]
pub trait ProviderService: Send + Sync {
    fn list(&self) -> ProviderListResponse;

    /// Full edit read, including the stored `api_key`. Only the settings edit
    /// form may call this; `list()` stays deliberately redacted.
    fn get(&self, id: &str) -> Result<ProviderEntry>;

    /// Read desktop speech settings, including the key, as an optional wire object.
    fn speech_provider(&self) -> Result<Option<ark_contract::SpeechProvider>>;

    /// Select an enabled provider's transcription model, or None for system dictation.
    /// Returns the refreshed, redacted provider list with both defaults.
    fn set_default_speech_model(
        &self,
        selection: Option<ark_contract::SpeechModelSelection>,
    ) -> Result<ProviderListResponse>;

    fn upsert(&self, entry: ProviderEntry, make_default: bool) -> Result<ProviderListResponse>;

    fn delete(&self, id: &str) -> Result<ProviderListResponse>;

    /// Name the default provider, optionally pinning one of its models.
    /// `model` must be the entry's stored model or an inventory row id.
    fn set_default(&self, id: &str, model: Option<&str>) -> Result<ProviderListResponse>;

    /// Real connectivity probe; `request.entry` tests an unsaved draft.
    async fn test(&self, request: ProviderTestRequest) -> ProviderTestResponse;

    /// Query a provider's model catalog for the settings picker.
    ///
    /// Parameter: `request` identifies a saved provider or carries an unsaved
    /// connection draft. Returns the normalized, explicitly reported model
    /// metadata, or a structured validation/transport error.
    async fn models(
        &self,
        request: ProviderModelCatalogRequest,
    ) -> Result<ProviderModelCatalogResponse>;

    /// Check an optional provider ID and return availability without exporting any credentials.
    fn endpoint_available(&self, id: Option<&str>) -> bool;

    /// Context limits of one *effective model* (design §7.2).
    ///
    /// Parameter: `id` selects the provider (`None` = the default); `model` is
    /// the session's override (`None` = the pinned default model, else the
    /// stored `model`). Returns the window and compaction threshold the turn's
    /// compaction actually derives, or `None` when the provider does not
    /// resolve to a usable config — the renderer then hides the meter.
    fn context_window_for(
        &self,
        id: Option<&str>,
        model: Option<&str>,
    ) -> Option<ProviderContextWindow>;
}

/// Skill discovery and activation (design §7.14).
pub trait SkillService: Send + Sync {
    fn list(&self) -> SkillDiagnostics;

    /// Re-scan every root and return the fresh diagnostics.
    fn reload(&self) -> SkillDiagnostics;

    fn thread_view(&self, extra_roots: &[PathBuf]) -> ThreadSkillsResponse;

    fn resolve_for_turn(&self, prompt: &str) -> SkillTurnResolution;
}

/// Workspace inspection (design §7.9).
pub trait WorkspaceService: Send + Sync {
    /// Validate a candidate workspace path before it is stored.
    fn validate(&self, raw: &str) -> Result<PathBuf>;

    fn status(&self, path: &str) -> WorkspaceStatus;

    /// Bounded read-only preview of one file under `root`
    /// (requirements/workspace-file-preview.md). Containment against `root` is
    /// the implementor's duty.
    fn read_file(&self, root: &Path, path: &str) -> Result<WorkspaceFilePreview>;

    /// Snapshot of the process-owned active workspace.
    fn view(&self) -> WorkspaceView;

    /// Switch after the HTTP boundary has checked that no parent/child runs are
    /// active. Returns a conflict instead of cancelling work.
    fn switch(&self, path: &str, active_runs: usize) -> Result<WorkspaceView>;

    /// Return the bounded Git diff and generation from one active workspace lease.
    fn diff(&self) -> Result<WorkspaceDiff>;
}

/// External MCP server connections (design §7.6).
#[async_trait]
pub trait McpServerService: Send + Sync {
    fn list(&self) -> McpServerListResponse;

    async fn upsert(&self, entry: McpServerEntry) -> Result<McpServerListResponse>;

    async fn delete(&self, id: &str) -> Result<McpServerListResponse>;

    /// Register a server for the host-issued `plugin_id: &str` with configuration
    /// `entry: McpServerEntry`. Returns a redacted `Result<McpServerListResponse>`.
    /// Legacy adapters must never substitute an unrestricted settings upsert.
    async fn upsert_for_plugin(
        &self,
        _plugin_id: &str,
        _entry: McpServerEntry,
    ) -> Result<McpServerListResponse> {
        Err(
            ark_common::ArkError::conflict("plugin MCP registration is unavailable")
                .with_detail("mcp_server_ownership_unavailable"),
        )
    }

    /// Withdraw only `id: &str` owned by the host-issued `plugin_id: &str`.
    /// Returns a redacted `Result<McpServerListResponse>` or refuses an unscoped adapter.
    async fn delete_for_plugin(
        &self,
        _plugin_id: &str,
        _id: &str,
    ) -> Result<McpServerListResponse> {
        Err(
            ark_common::ArkError::conflict("plugin MCP withdrawal is unavailable")
                .with_detail("mcp_server_ownership_unavailable"),
        )
    }

    /// Handshake + `tools/list`, with a bounded timeout.
    async fn test(&self, id: &str) -> McpServerTestResponse;

    /// Connect every enabled server and return the tool adapters to register.
    /// A single failing server is reported through `list()`, never raised here.
    async fn connect_all(&self) -> Vec<Arc<dyn Tool>>;
}

/// Durable long-term user memory shared across sessions.
pub trait MemoryService: Send + Sync {
    fn list(&self) -> Result<MemoryListResponse>;

    fn create(&self, request: CreateMemoryRequest) -> Result<MemoryEntry>;

    fn update(&self, id: &str, request: UpdateMemoryRequest) -> Result<MemoryEntry>;

    fn delete(&self, id: &str) -> Result<()>;

    fn diagnostics(&self) -> Result<MemoryDiagnosticsResponse>;
}

/// Host-internal public response. Its effective URL is used for relative
/// references only and must not be serialized into the guest's progress.
pub struct PublicSource {
    pub final_url: String,
    pub content: String,
}

/// Trusted registration snapshot. Only the registering host can mint or revoke it.
/// Never serialize the prompts or the shared cancellation signal to a webview.
#[derive(Clone)]
pub struct AppPage {
    pub plugin_id: String,
    pub html: Arc<str>,
    pub permissions: Vec<String>,
    pub actions: std::collections::BTreeMap<String, AppAction>,
    /// Present only for a code.session page, which has no ordinary actions.
    pub code: Option<Arc<AppCode>>,
    pub revoked: crate::CancelToken,
}

/// Immutable, host-only instructions for a user-authorized Code session.
/// The digest binds the manifest, page and exact skill/role text loaded together.
#[derive(Clone)]
pub struct AppCode {
    pub skill: Arc<str>,
    pub roles: std::collections::BTreeMap<String, Arc<str>>,
    pub max_fixes: u32,
    pub run_directory: String,
    pub version: String,
    pub digest: String,
}

#[derive(Clone)]
pub struct AppAction {
    pub prompt: Arc<str>,
    pub search: bool,
}

/// The local plugin host (design §7.7).
///
/// `ark-server` must answer `GET /v1/runtime/plugins` without linking the crate
/// that loads plugins. Directory lifecycle and provision operations stay on the same host.
#[async_trait]
pub trait PluginHostService: Send + Sync {
    /// Return the optional host catalog service handle, with no input.
    fn plugin_center(&self) -> Option<&dyn crate::PluginCenterService> {
        None
    }

    /// Resolve a page ID (&str) to its live registration (Option<AppPage>).
    fn app_page(&self, _page: &str) -> Option<AppPage> {
        None
    }

    /// Read one approved public source (owner and URL as &str) as bounded UTF-8 text.
    async fn read_public_source(&self, _plugin_id: &str, _url: &str) -> Result<PublicSource> {
        Err(ark_common::ArkError::validation(
            "public source access unavailable",
        ))
    }

    /// Every plugin the host currently serves, plus startup and egress
    /// diagnostics. Contributions are read from the buses that own them, so a
    /// page or tool appears only while it is actually resolvable.
    fn report(&self) -> PluginHostReport;

    /// Provision state of one plugin. Validation error when the plugin exists
    /// but declares no `provision` section.
    fn provision_status(&self, plugin_id: &str) -> Result<PluginProvisionView>;

    /// Run the enable flow: detect, optionally install (only with the user
    /// consent flag), then register the declared MCP server. Every step is
    /// host-governed; the plugin contributes declarations only.
    async fn enable(
        &self,
        plugin_id: &str,
        request: PluginEnableRequest,
    ) -> Result<PluginProvisionView>;

    /// Install a plugin directory that already exists on this machine.
    ///
    /// No integrity check: the source is trusted because a user chose it
    /// (requirements/plugin-installation.md §5). The manifest is still validated
    /// and the directory name must equal its id.
    ///
    /// Async because the copy and the rescan are blocking filesystem work that
    /// must not run on a runtime worker, and because a successful install can
    /// re-plan the topology and revalidate provision state.
    async fn install(&self, source_path: &std::path::Path) -> Result<PluginHostReport>;

    /// Inspect an installed ID (&str) and local source (&Path), returning a reviewed package.
    async fn preview_upgrade(
        &self,
        plugin_id: &str,
        source: &Path,
    ) -> Result<ark_contract::PluginUpgradePreview>;

    /// Confirm a plugin ID (&str) and PluginUpgradeRequest, returning the new host report.
    async fn upgrade(
        &self,
        plugin_id: &str,
        request: ark_contract::PluginUpgradeRequest,
    ) -> Result<PluginHostReport>;

    /// Uninstall by ID (&str) and PluginUninstallOptions, returning the new host report.
    async fn uninstall_with_options(
        &self,
        plugin_id: &str,
        options: ark_contract::PluginUninstallOptions,
    ) -> Result<PluginHostReport>;

    /// Remove a plugin and delete its directory.
    ///
    /// Also withdraws whatever the plugin's provision flow registered outside
    /// the plugin root, so an uninstall cannot leave a live external server.
    async fn uninstall(&self, plugin_id: &str) -> Result<PluginHostReport> {
        self.uninstall_with_options(plugin_id, Default::default())
            .await
    }

    /// Re-read one plugin directory and register it again.
    async fn reload(&self, plugin_id: &str) -> Result<PluginHostReport>;

    /// Suspend a plugin without deleting it.
    async fn deactivate(&self, plugin_id: &str) -> Result<PluginHostReport>;

    /// Re-enable a suspended plugin.
    async fn activate(&self, plugin_id: &str) -> Result<PluginHostReport>;
}

/// Native folder chooser for local UI flows (workspace switch, thread runtime
/// override).
///
/// Blocking on purpose: a native dialog is modal, so the HTTP boundary must
/// wrap the call in `spawn_blocking`. `None` means the user cancelled. The
/// returned path is a real existing directory the user picked; workspace
/// validation stays with `WorkspaceService`. The port is `None` in headless or
/// remote builds — those must answer `runtime_unavailable` instead of popping
/// a dialog on a machine nobody is looking at.
pub trait FolderDialogService: Send + Sync {
    fn pick_folder(&self) -> Option<PathBuf>;
}

/// Opens the runtime log directory in the host's file manager.
///
/// Blocking on purpose: launching a file manager performs filesystem and OS
/// work, so the HTTP boundary must wrap the call in `spawn_blocking`. Returns
/// the directory actually opened, or `ArkError` when directory creation or
/// launching the file manager fails.
pub trait LogDirectoryOpener: Send + Sync {
    fn open_log_dir(&self) -> Result<PathBuf>;
}

/// The platform services, as one injectable bundle.
///
/// A field is `Option` so a minimal build (or a test) can serve only some of
/// them; the route then answers a structured "not available" instead of
/// pretending the feature exists.
#[derive(Clone, Default)]
pub struct BaseServices {
    pub providers: Option<Arc<dyn ProviderService>>,
    pub skills: Option<Arc<dyn SkillService>>,
    pub workspace: Option<Arc<dyn WorkspaceService>>,
    pub mcp: Option<Arc<dyn McpServerService>>,
    pub memory: Option<Arc<dyn MemoryService>>,
    /// The UI catalog. Absent in a build without a UI bus, which makes
    /// `GET /v1/runtime/capabilities` report no pages instead of inventing them.
    pub ui: Option<Arc<dyn UiCapability>>,
    /// The local plugin host. Absent in a build that loads no plugins, which
    /// makes `GET /v1/runtime/plugins` report an unavailable service rather
    /// than an empty, indistinguishable plugin list.
    pub plugins: Option<Arc<dyn PluginHostService>>,
    /// Native folder dialog. Absent in headless/remote builds, which makes
    /// `POST /v1/workspace/pick` report `runtime_unavailable` rather than
    /// opening a dialog where nobody can click it.
    pub folder_dialog: Option<Arc<dyn FolderDialogService>>,
    /// Runtime log directory opener. Absent in builds without host file-manager
    /// access, which makes `POST /v1/runtime/log-dir/open` report
    /// `runtime_unavailable`.
    pub log_dir_opener: Option<Arc<dyn LogDirectoryOpener>>,
}

impl BaseServices {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_providers(mut self, service: Arc<dyn ProviderService>) -> Self {
        self.providers = Some(service);
        self
    }

    pub fn with_skills(mut self, service: Arc<dyn SkillService>) -> Self {
        self.skills = Some(service);
        self
    }

    pub fn with_workspace(mut self, service: Arc<dyn WorkspaceService>) -> Self {
        self.workspace = Some(service);
        self
    }

    pub fn with_mcp(mut self, service: Arc<dyn McpServerService>) -> Self {
        self.mcp = Some(service);
        self
    }

    pub fn with_memory(mut self, service: Arc<dyn MemoryService>) -> Self {
        self.memory = Some(service);
        self
    }

    pub fn with_ui(mut self, service: Arc<dyn UiCapability>) -> Self {
        self.ui = Some(service);
        self
    }

    pub fn with_plugins(mut self, service: Arc<dyn PluginHostService>) -> Self {
        self.plugins = Some(service);
        self
    }

    pub fn with_folder_dialog(mut self, service: Arc<dyn FolderDialogService>) -> Self {
        self.folder_dialog = Some(service);
        self
    }

    pub fn with_log_dir_opener(mut self, opener: Arc<dyn LogDirectoryOpener>) -> Self {
        self.log_dir_opener = Some(opener);
        self
    }
}
