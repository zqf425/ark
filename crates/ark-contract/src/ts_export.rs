//! TypeScript generation for the wire contract (design §6.1 / §6.2).
//!
//! The renderer must not hand-maintain a second copy of these shapes: a single
//! field renamed on one side would silently blank a panel, and a new
//! `ArkErrorCode` would fall through the UI's `switch` with no compiler help.
//!
//! `ts-rs` derives are on the types themselves, so the Rust definition is the
//! only source. This module is the *executor*: it walks every root type and
//! writes the bindings into `web/src/generated/`.
//!
//! Run it with:
//!
//! ```text
//! cargo test -p ark-contract --lib ts_export
//! ```
//!
//! The contract verification scope checks the generated files against Git.

use ts_rs::TS;

use crate::event::{TurnAttachmentDelivery, TurnAttachmentOutcome};
use crate::item::{ItemKind, ToolPayload};
use crate::{
    ApplyResult, AttachmentAssociationRequest, AttachmentAssociationResponse,
    AttachmentDiagnostics, AttachmentEntry, AttachmentUploadRequest, AttachmentUploadResponse,
    BulkDeleteSkipped, BulkDeleteThreadsResponse, CapabilitiesResponse, ChildCompletionNotice,
    ChildRunActionResult, ChildRunAggregates, ChildRunEventsResponse, ChildRunListResponse,
    ChildRunSummary, CodeRunDetail, CodeRunRequest, CodeRunResponse, CodeRunSummary, ConfigPatch,
    ContextUsage, CreateImChannelRequest, CreateMemoryRequest, CreateScheduleRequest,
    CreateThreadRequest, EventKind, FeishuDomain, FieldPath, FilePreview, FolderPickResponse,
    GoalAction, GoalControlRequest, GoalRequest, GoalRun, GoalStatus, HealthResponse,
    HookAuditView, ImBinding, ImBindingListResponse, ImChannelId, ImChannelKind, ImChannelListItem,
    ImChannelListResponse, ImChannelPolicy, ImChannelRuntime, ImChannelState, ImChannelView,
    ImCredentials, ImCredentialsView, ImSettings, ImVerifyResponse, ImWeixinLoginStartResponse,
    ImWeixinLoginStatus, ImWeixinLoginWaitResponse, ItemStatus, LlmRound, LlmRoundError,
    LlmRoundsResponse, McpServerEntry, McpServerListResponse, McpServerTestResponse, McpServerView,
    McpTransportKind, MemoryDiagnosticsResponse, MemoryEntry, MemoryListResponse,
    OpenLogDirResponse, PanelEntry, PendingApprovalView, PendingUserInputView, PlanView,
    PluginAppContent, PluginAppReadRequest, PluginAppRunRequest, PluginAppSession, PluginAppSource,
    PluginAppTask, PluginAppView, PluginCenterAction, PluginCenterCatalog, PluginCenterConfirm,
    PluginCenterEntry, PluginCenterPreview, PluginCenterRequest, PluginDiagnosticView,
    PluginEnableRequest, PluginEntry, PluginHostReport, PluginInstallRequest, PluginProvisionView,
    PluginUninstallOptions, PluginUpgradeKind, PluginUpgradePreview, PluginUpgradeRequest,
    ProviderContextWindow, ProviderEntry, ProviderListResponse, ProviderModelCatalogConnection,
    ProviderModelCatalogRequest, ProviderModelCatalogResponse, ProviderModelInventoryItem,
    ProviderModelSummary, ProviderTestRequest, ProviderTestResponse, ProviderView,
    ResolveApprovalRequest, ResolveUserInputRequest, ResumeChildRequest, ReviewRequest,
    RewindRequest, RewindResponse, RunStatus, RuntimeConfigView, RuntimeEvent, RuntimeInfo,
    RuntimeToolEntry, RuntimeToolsReport, ScheduleKind, ScheduledRunRecord, ScheduledTask,
    ScheduledTaskListResponse, SessionResumeResponse, SkillDiagnostics, SkillLoadWarning,
    SkillSource, SkillSummary, SkillsSettings, SpeechModelSelection, SpeechProtocol,
    SpeechProvider, SteerChildRequest, SubagentSettings, SwitchWorkspaceRequest, TaskSchedule,
    TerminalEntriesResponse, TerminalEntry, ThreadDetail, ThreadExport, ThreadItem,
    ThreadListQuery, ThreadRuntimeSettings, ThreadRuntimeSnapshot, ThreadSkillsResponse,
    ThreadSummary, ThreadUsageResponse, TodoEntry, TodoStatus, TodosRequest, ToolStat,
    TraceErrorEntry, TraceRuntimeError, TraceSlowCall, TraceSpan, TraceSpanDetail,
    TraceSpanDetailKind, TraceSpanKind, TraceSpanUsage, TraceStatsResponse, TraceTimeline,
    TuningSettings, TurnRequest, TurnStat, TurnSummary, TurnUsage, UiCatalog,
    UpdateImChannelRequest, UpdateMemoryRequest, UpdateScheduleRequest, UpdateThreadRequest,
    UsageResponse, WorkspaceChange, WorkspaceChangesResponse, WorkspaceDescriptor, WorkspaceDiff,
    WorkspaceDiffFile, WorkspaceFilePreview, WorkspaceStatus, WorkspaceValidateResponse,
    WorkspaceView,
};
use ark_common::{
    ArkErrorCode, ArkErrorPayload, AttachmentId, Autonomy, ChildId, ItemId, ThreadId, TurnId, Usage,
};

/// Directory the bindings are written to, relative to this crate.
pub const OUT_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/src/generated");

/// Register a wire root once. Type checking resolves each identifier, and
/// the same order determines both ts-rs exports and the public barrel.
macro_rules! wire_roots {
    ($($root:ident),+ $(,)?) => {
        const ROOT_NAMES: &[&str] = &[$(stringify!($root)),+];
        fn export_roots(dir: &std::path::Path) -> Result<(), ts_rs::ExportError> {
            $($root::export_all_to(dir)?;)+
            Ok(())
        }
    };
}

wire_roots! {
    Autonomy,
    ThreadId,
    TurnId,
    ItemId,
    ChildId,
    AttachmentId,
    Usage,
    ContextUsage,
    ArkErrorCode,
    ArkErrorPayload,
    ThreadSummary,
    ThreadListQuery,
    ThreadUsageResponse,
    TurnUsage,
    LlmRound,
    LlmRoundError,
    LlmRoundsResponse,
    TraceStatsResponse,
    TurnStat,
    ToolStat,
    TraceSlowCall,
    TraceErrorEntry,
    TraceRuntimeError,
    TraceTimeline,
    TraceSpan,
    TraceSpanUsage,
    TraceSpanDetail,
    TraceSpanDetailKind,
    TraceSpanKind,
    SessionResumeResponse,
    ReviewRequest,
    ThreadExport,
    CreateThreadRequest,
    BulkDeleteThreadsResponse,
    BulkDeleteSkipped,
    UpdateThreadRequest,
    ThreadDetail,
    ThreadRuntimeSnapshot,
    PendingApprovalView,
    PendingUserInputView,
    ThreadRuntimeSettings,
    TurnRequest,
    RewindRequest,
    RewindResponse,
    TurnSummary,
    ResolveApprovalRequest,
    ResolveUserInputRequest,
    PlanView,
    GoalAction,
    GoalControlRequest,
    GoalRun,
    GoalStatus,
    GoalRequest,
    TodosRequest,
    TodoEntry,
    TodoStatus,
    WorkspaceChangesResponse,
    WorkspaceChange,
    WorkspaceDescriptor,
    WorkspaceView,
    WorkspaceFilePreview,
    SwitchWorkspaceRequest,
    WorkspaceDiffFile,
    WorkspaceDiff,
    FilePreview,
    TerminalEntriesResponse,
    TerminalEntry,
    UsageResponse,
    HealthResponse,
    RuntimeInfo,
    RuntimeToolEntry,
    RuntimeToolsReport,
    CapabilitiesResponse,
    UiCatalog,
    PanelEntry,
    MemoryEntry,
    CreateMemoryRequest,
    UpdateMemoryRequest,
    MemoryListResponse,
    MemoryDiagnosticsResponse,
    AttachmentEntry,
    AttachmentUploadRequest,
    AttachmentUploadResponse,
    AttachmentAssociationRequest,
    AttachmentAssociationResponse,
    AttachmentDiagnostics,
    ItemKind,
    ItemStatus,
    ToolPayload,
    TurnAttachmentDelivery,
    TurnAttachmentOutcome,
    ThreadItem,
    ChildCompletionNotice,
    EventKind,
    RuntimeEvent,
    ChildRunSummary,
    ChildRunAggregates,
    ChildRunListResponse,
    ChildRunActionResult,
    ChildRunEventsResponse,
    SteerChildRequest,
    ResumeChildRequest,
    RuntimeConfigView,
    ConfigPatch,
    ApplyResult,
    SubagentSettings,
    SkillsSettings,
    TuningSettings,
    ProviderEntry,
    SpeechModelSelection,
    SpeechProtocol,
    SpeechProvider,
    ProviderView,
    ProviderListResponse,
    ProviderContextWindow,
    ProviderModelCatalogConnection,
    ProviderModelCatalogRequest,
    ProviderModelInventoryItem,
    ProviderModelSummary,
    ProviderModelCatalogResponse,
    ProviderTestRequest,
    ProviderTestResponse,
    WorkspaceStatus,
    WorkspaceValidateResponse,
    FolderPickResponse,
    OpenLogDirResponse,
    McpTransportKind,
    McpServerEntry,
    McpServerView,
    McpServerListResponse,
    McpServerTestResponse,
    PluginEntry,
    PluginDiagnosticView,
    PluginProvisionView,
    PluginEnableRequest,
    PluginHostReport,
    PluginInstallRequest,
    PluginCenterAction,
    PluginCenterCatalog,
    PluginCenterConfirm,
    PluginCenterEntry,
    PluginCenterPreview,
    PluginCenterRequest,
    PluginUninstallOptions,
    PluginUpgradeKind,
    PluginUpgradePreview,
    PluginUpgradeRequest,
    PluginAppView,
    CodeRunDetail,
    CodeRunRequest,
    CodeRunResponse,
    CodeRunSummary,
    PluginAppSession,
    PluginAppRunRequest,
    PluginAppReadRequest,
    PluginAppSource,
    PluginAppTask,
    PluginAppContent,
    SkillSummary,
    SkillSource,
    SkillLoadWarning,
    SkillDiagnostics,
    ThreadSkillsResponse,
    FieldPath,
    HookAuditView,
    ScheduleKind,
    RunStatus,
    TaskSchedule,
    ScheduledRunRecord,
    ScheduledTask,
    ScheduledTaskListResponse,
    CreateScheduleRequest,
    UpdateScheduleRequest,
    ImSettings,
    ImChannelKind,
    FeishuDomain,
    ImChannelId,
    ImCredentials,
    ImCredentialsView,
    ImChannelPolicy,
    CreateImChannelRequest,
    UpdateImChannelRequest,
    ImChannelView,
    ImChannelState,
    ImChannelRuntime,
    ImChannelListItem,
    ImChannelListResponse,
    ImVerifyResponse,
    ImWeixinLoginStatus,
    ImWeixinLoginStartResponse,
    ImWeixinLoginWaitResponse,
    ImBinding,
    ImBindingListResponse,
}

/// Write every binding, then the barrel the renderer imports.
fn generate(dir: &std::path::Path) -> Result<usize, ts_rs::ExportError> {
    std::fs::create_dir_all(dir)
        .map_err(|_| ts_rs::ExportError::CannotBeExported("cannot create the output directory"))?;
    export_roots(dir)?;
    let files = std::fs::read_dir(dir)
        .map(|entries| entries.flatten().count())
        .unwrap_or(0);
    std::fs::write(dir.join("index.ts"), barrel())
        .map_err(|_| ts_rs::ExportError::CannotBeExported("cannot write the generated barrel"))?;
    Ok(files)
}

/// Barrel that re-exports every generated type from one module path.
///
/// Written by the generator so adding a type cannot leave the renderer without
/// an import path.
fn barrel() -> String {
    let mut out = String::from(
        "// @generated by `cargo test -p ark-contract --lib ts_export`.\n\
         // Do not edit: change the Rust type and re-run the generator.\n",
    );
    for name in ROOT_NAMES {
        out.push_str(&format!("export type {{ {name} }} from \"./{name}\";\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A dependency-free scratch directory, removed on drop. The generator
    /// already writes into the repository; isolating one `export_roots` run
    /// must not add a third-party dev dependency to the contract crate.
    struct ScratchDir(std::path::PathBuf);

    impl ScratchDir {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "ark-contract-export-roots-{}-{id}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).expect("create scratch export dir");
            Self(path)
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Read the root names the generated barrel re-exports.
    fn barrel_names(index: &str) -> BTreeSet<String> {
        index
            .lines()
            .filter_map(|line| {
                let name = line.strip_prefix("export type { ")?;
                Some(name.split(" }").next()?.to_string())
            })
            .collect()
    }

    #[test]
    fn only_public_tool_and_channel_views_are_roots() {
        let names = barrel_names(&barrel());
        assert!(names.contains("RuntimeToolsReport"));
        assert!(names.contains("RuntimeToolEntry"));
        assert!(names.contains("ImChannelView"));
        assert!(!names.contains("ImChannel"));
    }

    /// Regenerate the bindings, then assert what was written.
    ///
    /// Deliberately the only test that writes into the repository: the output is
    /// checked in so the renderer can typecheck without a Rust toolchain, and CI
    /// re-runs this and fails on a diff.
    ///
    /// Generation and its invariants live in **one** test on purpose. Splitting
    /// them made the read-only test race the writer: `cargo test` runs tests in
    /// parallel, so it could observe a half-written directory.
    #[test]
    fn regenerate_typescript_bindings() {
        let registered: BTreeSet<String> = ROOT_NAMES.iter().map(|name| name.to_string()).collect();
        assert_eq!(
            registered.len(),
            ROOT_NAMES.len(),
            "ROOT_NAMES has duplicates"
        );
        // Re-run `export_roots` into an isolated directory and assert that
        // every root produced its .ts file. Dependency-only files are allowed;
        // every ROOT_NAMES entry must be among the generated files.
        let scratch = ScratchDir::new();
        export_roots(scratch.path()).expect("roots export into scratch dir");
        let generated: BTreeSet<String> = std::fs::read_dir(scratch.path())
            .expect("scratch dir is readable")
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                name.strip_suffix(".ts").map(str::to_string)
            })
            .collect();
        let missing: Vec<&str> = ROOT_NAMES
            .iter()
            .copied()
            .filter(|name| !generated.contains(*name))
            .collect();
        assert!(
            missing.is_empty(),
            "ROOT_NAMES without a generated .ts file: {missing:?}"
        );

        let dir = std::path::Path::new(OUT_DIR);
        let files = generate(dir).expect("bindings must be generatable");
        assert!(
            files > ROOT_NAMES.len(),
            "expected root files plus dependency types and index.ts, wrote {files}"
        );
        let index = std::fs::read_to_string(dir.join("index.ts"))
            .expect("the barrel must exist after generation");
        assert_eq!(
            barrel_names(&index),
            registered,
            "index.ts must re-export every ROOT_NAMES entry and nothing else"
        );

        // Every name in the barrel must have a file behind it, or the renderer
        // would fail to resolve an import the generator itself emitted.
        for name in ROOT_NAMES {
            assert!(
                dir.join(format!("{name}.ts")).is_file(),
                "`{name}` is listed in the barrel but was never generated"
            );
        }

        // Ids stay strings: the renderer treats them as opaque, and a struct
        // shape here would leak the UUID newtype into the wire contract.
        let thread_id = std::fs::read_to_string(dir.join("ThreadId.ts")).unwrap();
        assert!(thread_id.contains("type ThreadId = string"), "{thread_id}");
        let thread = std::fs::read_to_string(dir.join("ThreadSummary.ts")).unwrap();
        assert!(thread.contains("thread_id: ThreadId"), "{thread}");

        let providers = std::fs::read_to_string(dir.join("ProviderListResponse.ts")).unwrap();
        assert!(
            providers.contains("default_speech_model?: SpeechModelSelection"),
            "{providers}"
        );
        for file in ["ProviderEntry.ts", "ProviderView.ts"] {
            let row = std::fs::read_to_string(dir.join(file)).unwrap();
            assert!(row.contains("speech_models?: Array<string>"), "{row}");
        }
        let edit = std::fs::read_to_string(dir.join("ProviderEntry.ts")).unwrap();
        assert!(edit.contains("speech_protocol?: SpeechProtocol"), "{edit}");
        let speech = std::fs::read_to_string(dir.join("SpeechProvider.ts")).unwrap();
        assert!(speech.contains("protocol?: SpeechProtocol"), "{speech}");
        assert!(speech.contains("headers?:"), "{speech}");
        assert!(speech.contains("api_key: string | null"), "{speech}");

        let resume = std::fs::read_to_string(dir.join("ResumeChildRequest.ts")).unwrap();
        assert!(resume.contains("text: string"), "{resume}");

        // Counters are `number`, never `bigint`: the wire format is JSON, and a
        // `bigint` would be unrepresentable in `JSON.parse`.
        let usage = std::fs::read_to_string(dir.join("Usage.ts")).unwrap();
        assert!(!usage.contains("bigint"), "{usage}");
        assert!(usage.contains("prompt_tokens: number"), "{usage}");

        // The event union must keep its `kind` discriminator.
        let event = std::fs::read_to_string(dir.join("RuntimeEvent.ts")).unwrap();
        assert!(event.contains("export type RuntimeEvent"), "{event}");
        assert!(event.contains("\"kind\""), "{event}");
    }
}
