//! Service layer: host wiring, isolation handles, loader and registry.

mod apps;
pub mod builtin;
pub mod context;
pub mod directory;
pub mod hook_audit;
pub mod host;
pub mod isolation;
pub mod plugin;
pub mod provision;
pub mod registry;

pub use builtin::{BuiltinFactory, BuiltinPlugins};
pub use context::{HostHandles, PluginContext};
pub use directory::{
    scan, scan_with_disabled, DirectoryPlugin, ScannedPlugin, DISABLED_MARKER, MANIFEST_FILE,
};
pub use hook_audit::{HookAuditRecord, HookAuditSink, InMemoryHookAudit};
pub use host::{load_host, PluginHost};
pub use isolation::{
    ScopedConfig, ScopedCredentials, ScopedFiles, ScopedHttp, ScopedKv, ScopedLog, ScopedMcp,
    ScopedMetrics, ScopedNotify, ScopedTrace,
};
pub use plugin::{Plugin, Registration};
pub use provision::{CommandRunner, OsCommandRunner, ProvisionFlow, ProvisionSpec};
pub use registry::{
    LoadReport, MemoryPluginDiagnostics, PluginDiagnostic, PluginDiagnosticSink, PluginRegistry,
};
