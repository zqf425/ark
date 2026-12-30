//! ark-ports: every boundary the core depends on, expressed as a trait.
//!
//! Design §5.2 makes this crate the *only* dependency of `ark-agent`, so the
//! agent loop never learns about `reqwest`, SQLite, axum or a concrete provider.
//! Implementations live in `arkd`'s wiring module; nothing here performs I/O.

#![deny(clippy::all)]

pub mod attachment;
pub mod backend;
pub mod base;
pub mod bus;
pub mod event;
pub mod exec;
pub mod hook;
pub mod im;
pub mod model;
pub mod plugin_center;
pub mod schedule;
pub mod services;
pub mod store;
pub mod subagent;
pub mod tool;

pub use attachment::{AttachmentStore, AttachmentUpload};
pub use backend::{
    ArtifactRef, AuthContext, BackendProvider, BackendSession, CaseDetail, CaseDraft, CaseId,
    CaseQuery, CaseSummary, CaseVersionRef, ExecutionRef, ExecutionState, Page, PublishRequest,
    PublishResult, RemoteArtifactRef, RunOutcome, RunPlan,
};
pub use base::{
    AppAction, AppCode, AppPage, BaseServices, FolderDialogService, LogDirectoryOpener,
    McpServerService, MemoryService, PluginHostService, ProviderService, PublicSource,
    SkillService, WorkspaceService,
};
pub use bus::{
    HeaderMap, HttpCapability, McpCallResult, McpCapability, McpCatalog, McpToolSpec,
    OutboundRequest, OutboundResponse, PageHandle, PanelHandle, UiCapability,
};
pub use event::{EventSink, Subscription};
pub use exec::{CancelToken, NoticeEntry, NoticeQueue, SteerEntry, SteerQueue};
pub use hook::{
    truncate_utf8, HookBroker, HookScope, LlmCallFact, ModelRequestTuning, NoHooks,
    ToolPreCallVerdict, TurnOutcomeFact, HOOK_ABI, LLM_TAIL_BYTES, TOOL_ARGS_HEAD_BYTES,
};
pub use im::{
    binding_now, ImChannel, ImChannelRecord, ImInboxEntry, ImInboxId, ImStore, InboundMessage,
};
pub use model::{
    ModelChunk, ModelClient, ModelImage, ModelMessage, ModelRequest, ModelResponse, ModelRole,
    ToolCallRef,
};
pub use plugin_center::{CenterFile, PluginCenterService};
pub use schedule::ScheduleStore;
pub use services::{
    ConfigView, CredentialService, FileService, KvService, LogService, MetricService,
    NotifyService, TraceService,
};
pub use store::{
    latest_child_runs, ChildRunRecord, ItemSnapshot, ProjectionReplay, SessionStore,
    SubscribeTicket, ThreadMeta,
};
pub use subagent::{
    stop_reason, SubagentOutcome, SubagentPolicy, SubagentPolicySource, SubagentRegistry,
    SubagentRequest, SubagentRunner,
};
pub use tool::{
    SandboxDecision, SandboxPolicy, Tool, ToolArgs, ToolCatalog, ToolConcurrency, ToolContext,
    ToolOutput, ToolOutputRange, ToolOutputReader, ToolPublisher, ToolRegistryPort, ToolSource,
};
