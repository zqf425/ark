//! Governed provision flow for directory plugins
//! (requirements/plugin-provisioning.md).
//!
//! A directory plugin may declare a `provision` section: how to detect its
//! tool, how to install it, and which external MCP server to register once
//! enabled. The plugin contributes declarations only — every step runs
//! host-side, spawning a bare binary name (no shell, no path), with a cleared
//! environment, bounded time and bounded output. Lifecycle state persists in
//! `<plugin_dir>/provision-state.json`; boot re-runs detection so a vanished
//! binary downgrades a stale `enabled` to `needs_install`.
//!
//! State machine: `disabled → (enable) → detect ok? → register → enabled`;
//! detect fail without consent stops at `needs_install` (the plugin stays
//! unusable); with consent the declared installer runs, and any failure lands
//! on `failed`. The user is the only source of the install consent flag.

use crate::domain::directory::{CommandDecl, ProvisionSection};
use ark_common::{ArkError, Result};
use ark_contract::{McpServerEntry, McpTransportKind, PluginEnableRequest, PluginProvisionView};
use ark_ports::McpServerService;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};
use tokio::sync::Mutex as AsyncMutex;

/// Detect step budget: a tool that cannot answer within ten seconds counts as
/// absent, so the UI can offer installation immediately.
pub const DETECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Install step budget: package managers can be slow on cold caches.
pub const INSTALL_TIMEOUT: Duration = Duration::from_secs(600);
/// Detail text cap, so a chatty installer cannot bloat state or UI.
const DETAIL_CAP: usize = 2000;
/// How long the output drains may keep running after the child is gone.
///
/// A grandchild that inherited the pipe can hold it open long after the command
/// we spawned exited, so joining the drain threads unconditionally could park a
/// blocking-pool thread past the declared timeout.
const DRAIN_GRACE: Duration = Duration::from_secs(2);
/// State file next to `plugin.json`, inside the plugin's own directory.
const STATE_FILE: &str = "provision-state.json";

/// Environment a provision command may see. Everything else is cleared so a
/// manifest cannot read the daemon's own secrets through the child.
///
/// `RUSTUP_HOME`/`CARGO_HOME`/`RUSTUP_TOOLCHAIN` are included because
/// `install.command` is allowlisted down to `cargo` (see `INSTALL_ALLOWLIST`),
/// and `cargo` on PATH is a rustup proxy that resolves its toolchain from those
/// variables and otherwise falls back to `%USERPROFILE%\.rustup`. Where the real
/// toolchain lives elsewhere, that fallback is an interrupted install and every
/// `cargo install` died with "missing manifest in toolchain 'stable-…'". They
/// are paths, never credentials.
const ENV_PASSTHROUGH: &[&str] = &[
    "PATH",
    "HOME",
    "USERPROFILE",
    "SYSTEMROOT",
    "WINDIR",
    "COMSPEC",
    "PATHEXT",
    "TEMP",
    "TMP",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMDATA",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "SYSTEMDRIVE",
    "NUMBER_OF_PROCESSORS",
    "PROCESSOR_ARCHITECTURE",
    "LANG",
    "LC_ALL",
    "RUSTUP_HOME",
    "CARGO_HOME",
    "RUSTUP_TOOLCHAIN",
];

/// Extensions tried when resolving a bare binary name.
///
/// Windows matters here: `npm`, `pnpm` and `yarn` ship as `.cmd` shims, and
/// `Command::new("npm")` only ever appends `.exe`.
#[cfg(windows)]
const PROGRAM_EXTENSIONS: &[&str] = &[".exe", ".cmd", ".bat"];
#[cfg(not(windows))]
const PROGRAM_EXTENSIONS: &[&str] = &[""];

/// Characters a batch shim's argument may never contain.
///
/// A `.cmd` has to run through `cmd.exe`, whose parser treats these as syntax.
/// The arguments come from an untrusted manifest, so anything that could escape
/// the argument boundary is refused instead of quoted.
const BATCH_ARG_FORBIDDEN: &[char] = &[
    '"', '\'', '%', '!', '^', '&', '|', '<', '>', '(', ')', '\n', '\r', '\t', '`', '$',
];

/// One plugin's provision declarations, resolved against its directory.
#[derive(Debug, Clone)]
pub struct ProvisionSpec {
    pub plugin_id: String,
    pub plugin_dir: PathBuf,
    pub section: ProvisionSection,
}

/// Persisted lifecycle state. Wire spellings match `PluginProvisionView.state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProvisionState {
    Disabled,
    NeedsInstall,
    Enabled,
    Failed,
}

impl ProvisionState {
    pub fn as_str(self) -> &'static str {
        match self {
            ProvisionState::Disabled => "disabled",
            ProvisionState::NeedsInstall => "needs_install",
            ProvisionState::Enabled => "enabled",
            ProvisionState::Failed => "failed",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        Some(match raw {
            "disabled" => ProvisionState::Disabled,
            "needs_install" => ProvisionState::NeedsInstall,
            "enabled" => ProvisionState::Enabled,
            "failed" => ProvisionState::Failed,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StoredState {
    state: ProvisionState,
    detail: String,
}

impl Default for StoredState {
    fn default() -> Self {
        Self {
            state: ProvisionState::Disabled,
            detail: String::new(),
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct WireState {
    state: String,
    #[serde(default)]
    detail: String,
}

impl StoredState {
    fn load(plugin_dir: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(plugin_dir.join(STATE_FILE)) else {
            return Self::default();
        };
        match serde_json::from_str::<WireState>(&raw) {
            Ok(wire) => match ProvisionState::parse(&wire.state) {
                Some(state) => Self {
                    state,
                    detail: wire.detail,
                },
                None => Self::default(),
            },
            Err(_) => Self::default(),
        }
    }

    fn save(&self, plugin_dir: &Path) -> Result<()> {
        let wire = WireState {
            state: self.state.as_str().to_string(),
            detail: self.detail.clone(),
        };
        let json = serde_json::to_string(&wire)
            .map_err(|err| ArkError::internal(format!("cannot encode provision state: {err}")))?;
        // Publish through a rename: a truncated write would otherwise leave a
        // state file that parses as "disabled" and silently forgets consent.
        let temp = plugin_dir.join(format!("{STATE_FILE}.tmp"));
        std::fs::write(&temp, json).map_err(|err| {
            ArkError::store(format!("cannot write {}: {err}", temp.display()))
                .with_detail("plugin_provision_state_unwritable")
        })?;
        std::fs::rename(&temp, plugin_dir.join(STATE_FILE)).map_err(|err| {
            ArkError::store(format!("cannot publish provision state: {err}"))
                .with_detail("plugin_provision_state_unwritable")
        })
    }
}

/// Outcome of one governed command run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutcome {
    pub success: bool,
    pub detail: String,
}

/// The only way the host executes a provision command. Test seam for the flow.
pub trait CommandRunner: Send + Sync {
    fn run(&self, command: &str, args: &[String], timeout: Duration) -> RunOutcome;
}

fn drain(mut pipe: impl Read, cap: usize) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                // Keep draining past the cap so the pipe never blocks the child;
                // only the first `cap` bytes are retained.
                if buf.len() < cap {
                    let end = (buf.len() + n).min(cap);
                    buf.extend_from_slice(&chunk[..end - buf.len()]);
                }
            }
        }
    }
    buf
}

fn cap_text(text: String) -> String {
    text.chars().take(DETAIL_CAP).collect()
}

/// How a resolved command has to be launched.
enum Launch {
    /// An executable the OS spawns directly.
    Direct(PathBuf),
    /// A Windows batch shim, which only `cmd.exe` can run.
    Batch(PathBuf),
}

/// Production runner: bare binary resolved through `PATH`, no shell for
/// executables, cleared environment, output drained on helper threads (a full
/// pipe would deadlock the wait loop), process tree killed at the deadline.
pub struct OsCommandRunner;

impl CommandRunner for OsCommandRunner {
    fn run(&self, command: &str, args: &[String], timeout: Duration) -> RunOutcome {
        let launch = match resolve_program(command) {
            Ok(launch) => launch,
            Err(detail) => {
                return RunOutcome {
                    success: false,
                    detail: cap_text(detail),
                }
            }
        };
        let mut child = match spawn(&launch, args) {
            Ok(child) => child,
            Err(detail) => {
                return RunOutcome {
                    success: false,
                    detail: cap_text(format!("spawn {command}: {detail}")),
                }
            }
        };
        let (stdout_rx, stderr_rx) = drain_pipes(&mut child);

        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if Instant::now() >= deadline => {
                    kill_tree(&mut child);
                    break None;
                }
                Ok(None) => thread::sleep(Duration::from_millis(50)),
                Err(err) => {
                    // Leaving the child running here would leak a process and
                    // its pipes for the rest of the daemon's life.
                    kill_tree(&mut child);
                    return RunOutcome {
                        success: false,
                        detail: cap_text(format!("wait {command}: {err}")),
                    };
                }
            }
        };
        // Bounded: a grandchild that inherited the pipe can keep it open long
        // after the command we spawned is gone.
        let stdout = stdout_rx.recv_timeout(DRAIN_GRACE).unwrap_or_default();
        let stderr = stderr_rx.recv_timeout(DRAIN_GRACE).unwrap_or_default();

        match status {
            None => RunOutcome {
                success: false,
                detail: cap_text(format!("{command} timed out after {timeout:?}")),
            },
            Some(status) if status.success() => RunOutcome {
                success: true,
                detail: cap_text(String::from_utf8_lossy(&stdout).trim().to_string()),
            },
            Some(status) => {
                let mut detail = String::from_utf8_lossy(&stderr).trim().to_string();
                if detail.is_empty() {
                    detail = String::from_utf8_lossy(&stdout).trim().to_string();
                }
                RunOutcome {
                    success: false,
                    detail: cap_text(format!("{command} exited with {status}: {detail}")),
                }
            }
        }
    }
}

/// Find `command` on `PATH`, honouring the platform's executable extensions.
///
/// `Command::new("npm")` resolves only `npm.exe` on Windows, while the package
/// managers this flow allowlists ship as `.cmd` shims; resolving here is what
/// makes a governed install work on the platform the runtime ships on.
fn resolve_program(command: &str) -> std::result::Result<Launch, String> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    for directory in std::env::split_paths(&path) {
        for extension in PROGRAM_EXTENSIONS {
            let candidate = directory.join(format!("{command}{extension}"));
            if !candidate.is_file() {
                continue;
            }
            #[cfg(windows)]
            if extension.eq_ignore_ascii_case(".cmd") || extension.eq_ignore_ascii_case(".bat") {
                return Ok(Launch::Batch(candidate));
            }
            return Ok(Launch::Direct(candidate));
        }
    }
    Err(format!("{command} was not found on PATH"))
}

/// Spawn one resolved command with a cleared, allowlisted environment.
fn spawn(launch: &Launch, args: &[String]) -> std::result::Result<Child, String> {
    let mut process = match launch {
        Launch::Direct(path) => {
            let mut process = Command::new(path);
            process.args(args);
            process
        }
        Launch::Batch(path) => {
            for arg in args {
                if arg.chars().any(|c| BATCH_ARG_FORBIDDEN.contains(&c)) {
                    return Err(format!(
                        "argument {arg:?} is not allowed for a batch installer"
                    ));
                }
            }
            let mut process = Command::new("cmd.exe");
            process.arg("/d").arg("/c").arg(path).args(args);
            process
        }
    };
    process.env_clear();
    for name in ENV_PASSTHROUGH {
        if let Some(value) = std::env::var_os(name) {
            process.env(name, value);
        }
    }
    process.stdin(Stdio::null());
    process.stdout(Stdio::piped());
    process.stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        // Own process group, so the deadline can take the whole tree down.
        process.process_group(0);
    }
    process.spawn().map_err(|err| err.to_string())
}

/// Drain both pipes on helper threads, reporting through channels so the caller
/// can stop waiting.
fn drain_pipes(child: &mut Child) -> (mpsc::Receiver<Vec<u8>>, mpsc::Receiver<Vec<u8>>) {
    let (stdout_tx, stdout_rx) = mpsc::channel();
    let (stderr_tx, stderr_rx) = mpsc::channel();
    if let Some(pipe) = child.stdout.take() {
        thread::spawn(move || {
            let _ = stdout_tx.send(drain(pipe, DETAIL_CAP));
        });
    }
    if let Some(pipe) = child.stderr.take() {
        thread::spawn(move || {
            let _ = stderr_tx.send(drain(pipe, DETAIL_CAP));
        });
    }
    (stdout_rx, stderr_rx)
}

/// Kill the command and everything it started.
///
/// `Child::kill` only reaches the direct child: a package manager leaves its
/// own children running, holding the pipes this runner is draining.
fn kill_tree(child: &mut Child) {
    let pid = child.id();
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(unix)]
    {
        // The child leads its own process group, so the negative pid names the
        // whole tree.
        let _ = Command::new("kill")
            .args(["-KILL", &format!("-{pid}")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// The enable flow for every plugin that declares a `provision` section.
/// Host-owned: a plugin can never reach this struct.
pub struct ProvisionFlow {
    specs: Mutex<BTreeMap<String, ProvisionSpec>>,
    states: Mutex<BTreeMap<String, StoredState>>,
    runner: Arc<dyn CommandRunner>,
    /// Serialises enable and teardown. Two clicks must not run the declared
    /// installer twice, nor race the persisted state.
    gate: AsyncMutex<()>,
    /// Attached by the composition root after the MCP registry exists.
    /// `OnceLock`: set exactly once, never mutated afterwards.
    mcp_servers: OnceLock<Arc<dyn McpServerService>>,
}

impl ProvisionFlow {
    /// Build the flow from load-time specs, seeding persisted state.
    ///
    /// Detection is deliberately *not* run here: this is the startup path, and
    /// one slow probe per plugin would delay boot by their sum. [`Self::revalidate`]
    /// does it afterwards, off the startup path.
    pub fn load(specs: Vec<ProvisionSpec>, runner: Arc<dyn CommandRunner>) -> Self {
        let flow = Self {
            specs: Mutex::new(BTreeMap::new()),
            states: Mutex::new(BTreeMap::new()),
            runner,
            gate: AsyncMutex::new(()),
            mcp_servers: OnceLock::new(),
        };
        flow.sync(specs);
        flow
    }

    /// Replace the declaration set with what the host currently serves.
    ///
    /// A plugin that disappeared takes its state with it; one that appeared
    /// keeps whatever its state file says, so a reinstall does not lose consent.
    pub fn sync(&self, specs: Vec<ProvisionSpec>) {
        let mut current = self.lock_specs();
        let mut states = self.lock_states();
        let wanted: BTreeSet<String> = specs.iter().map(|spec| spec.plugin_id.clone()).collect();
        current.retain(|id, _| wanted.contains(id));
        states.retain(|id, _| wanted.contains(id));
        for spec in specs {
            if !states.contains_key(&spec.plugin_id) {
                states.insert(spec.plugin_id.clone(), StoredState::load(&spec.plugin_dir));
            }
            current.insert(spec.plugin_id.clone(), spec);
        }
    }

    /// Re-run detection for every plugin that believes it is enabled, so a
    /// vanished binary downgrades instead of staying a stale success.
    pub async fn revalidate(&self) {
        let specs: Vec<ProvisionSpec> = self.lock_specs().values().cloned().collect();
        for spec in specs {
            let state = self
                .lock_states()
                .get(&spec.plugin_id)
                .cloned()
                .unwrap_or_default();
            if state.state != ProvisionState::Enabled {
                continue;
            }
            let outcome = self
                .run_blocking(&spec.section.detect, DETECT_TIMEOUT)
                .await;
            if outcome.success {
                continue;
            }
            let next = StoredState {
                state: ProvisionState::NeedsInstall,
                detail: format!("binary missing: {}", outcome.detail),
            };
            self.persist(&spec, &next);
        }
    }

    /// Withdraw everything one plugin registered outside its own directory.
    ///
    /// Without this an uninstall would leave the declared external MCP server
    /// registered, and its tools would keep answering for a plugin that is gone.
    pub async fn teardown(&self, plugin_id: &str) -> Result<()> {
        let _guard = self.gate.lock().await;
        let Some(spec) = self.spec_of(plugin_id) else {
            return Ok(());
        };
        let state = self
            .lock_states()
            .get(plugin_id)
            .cloned()
            .unwrap_or_default();
        if state.state == ProvisionState::Enabled {
            if let Some(service) = self.mcp_servers.get() {
                service
                    .delete(&spec.section.mcp_server.id)
                    .await
                    .map_err(|err| {
                        ArkError::store(format!(
                            "cannot withdraw mcp server {}: {}",
                            spec.section.mcp_server.id, err.message
                        ))
                        .with_detail("plugin_mcp_server_withdraw_failed")
                    })?;
            }
        }
        self.lock_specs().remove(plugin_id);
        self.lock_states().remove(plugin_id);
        Ok(())
    }

    /// Attach the registry the declared MCP server is registered into.
    pub fn attach_mcp_servers(&self, service: Arc<dyn McpServerService>) {
        let _ = self.mcp_servers.set(service);
    }

    /// Wire view of one plugin's provision state, or `None` when the plugin
    /// declares no section.
    pub fn status(&self, plugin_id: &str) -> Option<PluginProvisionView> {
        let spec = self.spec_of(plugin_id)?;
        let state = self
            .lock_states()
            .get(plugin_id)
            .cloned()
            .unwrap_or_default();
        Some(self.view(&spec, state))
    }

    /// Ids that currently declare a provision section.
    pub fn ids(&self) -> Vec<String> {
        self.lock_specs().keys().cloned().collect()
    }

    /// Run the enable flow end to end. Every step is host-governed; the only
    /// input from outside is the user's install consent flag.
    pub async fn enable(
        &self,
        plugin_id: &str,
        request: PluginEnableRequest,
    ) -> Result<PluginProvisionView> {
        // One flow at a time: the declared installer must not run twice because
        // the user double-clicked, and the persisted state must not interleave.
        let _guard = self.gate.lock().await;
        let spec = self.spec_of(plugin_id).ok_or_else(|| {
            ArkError::validation(format!("plugin {plugin_id} declares no provision section"))
        })?;
        let spec = &spec;

        // 1) Presence check.
        let detect = self
            .run_blocking(&spec.section.detect, DETECT_TIMEOUT)
            .await;
        if detect.success {
            return self.register(spec).await;
        }

        // 2) Missing tool without consent: the plugin stays unusable.
        if !request.install {
            let state = StoredState {
                state: ProvisionState::NeedsInstall,
                detail: detect.detail,
            };
            self.persist(spec, &state);
            return Ok(self.view(spec, state));
        }

        // 3) Install behind the user's consent.
        let install = self
            .run_blocking(&spec.section.install, INSTALL_TIMEOUT)
            .await;
        if !install.success {
            let state = StoredState {
                state: ProvisionState::Failed,
                detail: format!("install failed: {}", install.detail),
            };
            self.persist(spec, &state);
            return Ok(self.view(spec, state));
        }

        // 4) Re-detect after installation.
        let detect = self
            .run_blocking(&spec.section.detect, DETECT_TIMEOUT)
            .await;
        if !detect.success {
            let state = StoredState {
                state: ProvisionState::Failed,
                detail: format!("installed but detect failed: {}", detect.detail),
            };
            self.persist(spec, &state);
            return Ok(self.view(spec, state));
        }

        // 5) Register the declared MCP server.
        self.register(spec).await
    }

    /// Upsert the declared external MCP server; success enables the plugin.
    async fn register(&self, spec: &ProvisionSpec) -> Result<PluginProvisionView> {
        let Some(service) = self.mcp_servers.get() else {
            let state = StoredState {
                state: ProvisionState::Failed,
                detail: "mcp server registry is not attached in this build".to_string(),
            };
            self.persist(spec, &state);
            return Ok(self.view(spec, state));
        };
        let entry = McpServerEntry {
            id: spec.section.mcp_server.id.clone(),
            transport: McpTransportKind::Stdio,
            enabled: true,
            command: Some(spec.section.mcp_server.command.clone()),
            args: spec.section.mcp_server.args.clone(),
            env: Default::default(),
            url: None,
            headers: Default::default(),
            allow_tools: spec.section.mcp_server.allow_tools.clone(),
        };
        match service.upsert(entry).await {
            Ok(_) => {
                let state = StoredState {
                    state: ProvisionState::Enabled,
                    detail: String::new(),
                };
                self.persist(spec, &state);
                Ok(self.view(spec, state))
            }
            Err(err) => {
                let state = StoredState {
                    state: ProvisionState::Failed,
                    detail: format!("mcp registration failed: {}", err.message),
                };
                self.persist(spec, &state);
                Ok(self.view(spec, state))
            }
        }
    }

    /// Blocking subprocess work stays off the async workers.
    async fn run_blocking(&self, cmd: &CommandDecl, timeout: Duration) -> RunOutcome {
        let runner = Arc::clone(&self.runner);
        let command = cmd.command.clone();
        let args = cmd.args.clone();
        tokio::task::spawn_blocking(move || runner.run(&command, &args, timeout))
            .await
            .unwrap_or_else(|err| RunOutcome {
                success: false,
                detail: cap_text(format!("runner join: {err}")),
            })
    }

    fn persist(&self, spec: &ProvisionSpec, state: &StoredState) {
        self.lock_states()
            .insert(spec.plugin_id.clone(), state.clone());
        if let Err(err) = state.save(&spec.plugin_dir) {
            // The in-memory state is what the next call reads, so keep it and
            // say why the file on disk disagrees instead of dropping the write.
            if let Some(stored) = self.lock_states().get_mut(&spec.plugin_id) {
                stored.detail = format!("{} (state not persisted: {})", stored.detail, err.message);
            }
        }
    }

    fn view(&self, spec: &ProvisionSpec, state: StoredState) -> PluginProvisionView {
        PluginProvisionView {
            plugin_id: spec.plugin_id.clone(),
            state: state.state.as_str().to_string(),
            detail: state.detail,
            install_command: format!(
                "{} {}",
                spec.section.install.command,
                spec.section.install.args.join(" ")
            ),
            mcp_server_id: spec.section.mcp_server.id.clone(),
        }
    }

    fn spec_of(&self, plugin_id: &str) -> Option<ProvisionSpec> {
        self.lock_specs().get(plugin_id).cloned()
    }

    fn lock_specs(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, ProvisionSpec>> {
        self.specs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_states(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, StoredState>> {
        self.states.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_contract::{McpServerListResponse, McpServerTestResponse};
    use async_trait::async_trait;
    use std::collections::VecDeque;

    /// Detect results pop per run so one runner can script detect-fail then
    /// detect-ok around a successful install.
    struct FakeRunner {
        detect_results: Mutex<VecDeque<bool>>,
        install_ok: bool,
    }

    impl CommandRunner for FakeRunner {
        fn run(&self, command: &str, _args: &[String], _timeout: Duration) -> RunOutcome {
            if command == "npm" {
                return RunOutcome {
                    success: self.install_ok,
                    detail: if self.install_ok {
                        String::new()
                    } else {
                        "network unreachable".to_string()
                    },
                };
            }
            let ok = self
                .detect_results
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front()
                .unwrap_or(true);
            RunOutcome {
                success: ok,
                detail: if ok {
                    String::new()
                } else {
                    "detect-cmd not found".to_string()
                },
            }
        }
    }

    struct FakeMcp {
        upserts: Mutex<Vec<McpServerEntry>>,
        deletes: Mutex<Vec<String>>,
    }

    impl FakeMcp {
        fn new() -> Self {
            Self {
                upserts: Mutex::new(Vec::new()),
                deletes: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl McpServerService for FakeMcp {
        fn list(&self) -> McpServerListResponse {
            McpServerListResponse {
                servers: Vec::new(),
            }
        }

        async fn upsert(&self, entry: McpServerEntry) -> Result<McpServerListResponse> {
            self.upserts
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(entry);
            Ok(McpServerListResponse {
                servers: Vec::new(),
            })
        }

        async fn delete(&self, id: &str) -> Result<McpServerListResponse> {
            self.deletes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(id.to_string());
            Ok(McpServerListResponse {
                servers: Vec::new(),
            })
        }

        async fn test(&self, _id: &str) -> McpServerTestResponse {
            McpServerTestResponse::default()
        }

        async fn connect_all(&self) -> Vec<Arc<dyn ark_ports::Tool>> {
            Vec::new()
        }
    }

    fn spec(dir: &Path) -> ProvisionSpec {
        ProvisionSpec {
            plugin_id: "ark.plugins.test".to_string(),
            plugin_dir: dir.to_path_buf(),
            section: ProvisionSection {
                detect: CommandDecl {
                    command: "detect-cmd".to_string(),
                    args: vec!["status".to_string()],
                },
                install: CommandDecl {
                    command: "npm".to_string(),
                    args: vec![
                        "install".to_string(),
                        "-g".to_string(),
                        "agent-desktop".to_string(),
                    ],
                },
                mcp_server: crate::domain::directory::McpServerProvision {
                    id: "test-tool".to_string(),
                    command: "detect-cmd".to_string(),
                    args: vec!["mcp".to_string()],
                    allow_tools: vec![],
                },
            },
        }
    }

    fn flow(
        dir: &Path,
        detect_results: Vec<bool>,
        install_ok: bool,
        mcp: Arc<FakeMcp>,
    ) -> ProvisionFlow {
        let flow = ProvisionFlow::load(
            vec![spec(dir)],
            Arc::new(FakeRunner {
                detect_results: Mutex::new(detect_results.into()),
                install_ok,
            }),
        );
        flow.attach_mcp_servers(mcp as Arc<dyn McpServerService>);
        flow
    }

    #[tokio::test]
    async fn detect_ok_registers_mcp_without_install() {
        let dir = tempfile::tempdir().unwrap();
        let mcp = Arc::new(FakeMcp::new());
        let flow = flow(dir.path(), vec![true], false, Arc::clone(&mcp));

        let view = flow
            .enable("ark.plugins.test", PluginEnableRequest { install: false })
            .await
            .unwrap();

        assert_eq!(view.state, "enabled");
        assert_eq!(view.mcp_server_id, "test-tool");
        let upserts = mcp.upserts.lock().unwrap();
        assert_eq!(upserts.len(), 1);
        assert_eq!(upserts[0].id, "test-tool");
        assert_eq!(upserts[0].transport, McpTransportKind::Stdio);
        assert_eq!(upserts[0].command.as_deref(), Some("detect-cmd"));
    }

    #[tokio::test]
    async fn detect_fail_without_consent_stays_unusable() {
        let dir = tempfile::tempdir().unwrap();
        let mcp = Arc::new(FakeMcp::new());
        let flow = flow(dir.path(), vec![false], false, Arc::clone(&mcp));

        let view = flow
            .enable("ark.plugins.test", PluginEnableRequest { install: false })
            .await
            .unwrap();

        assert_eq!(view.state, "needs_install");
        assert!(view
            .install_command
            .contains("npm install -g agent-desktop"));
        assert!(mcp.upserts.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn consent_installs_then_enables() {
        let dir = tempfile::tempdir().unwrap();
        let mcp = Arc::new(FakeMcp::new());
        // detect fails, install succeeds, re-detect succeeds.
        let flow = flow(dir.path(), vec![false, true], true, Arc::clone(&mcp));

        let view = flow
            .enable("ark.plugins.test", PluginEnableRequest { install: true })
            .await
            .unwrap();

        assert_eq!(view.state, "enabled");
        assert_eq!(mcp.upserts.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn install_failure_leaves_the_plugin_unusable() {
        let dir = tempfile::tempdir().unwrap();
        let mcp = Arc::new(FakeMcp::new());
        let flow = flow(dir.path(), vec![false, false], false, Arc::clone(&mcp));

        let view = flow
            .enable("ark.plugins.test", PluginEnableRequest { install: true })
            .await
            .unwrap();

        assert_eq!(view.state, "failed");
        assert!(view.detail.contains("install failed"));
        assert!(mcp.upserts.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn state_persists_across_reload_and_revalidation_downgrades() {
        let dir = tempfile::tempdir().unwrap();
        let mcp = Arc::new(FakeMcp::new());
        let boot = flow(dir.path(), vec![true], false, Arc::clone(&mcp));
        let view = boot
            .enable("ark.plugins.test", PluginEnableRequest { install: false })
            .await
            .unwrap();
        assert_eq!(view.state, "enabled");

        // A fresh flow reads the state file; loading must not probe, so the
        // state survives without consuming a detect result.
        let reloaded = flow(dir.path(), vec![true], false, Arc::clone(&mcp));
        assert_eq!(
            reloaded.status("ark.plugins.test").unwrap().state,
            "enabled"
        );

        // The binary is gone: revalidation downgrades the stale success.
        let degraded = flow(dir.path(), vec![false], false, Arc::clone(&mcp));
        degraded.revalidate().await;
        assert_eq!(
            degraded.status("ark.plugins.test").unwrap().state,
            "needs_install"
        );
    }

    #[tokio::test]
    async fn teardown_withdraws_the_registered_server_and_the_spec() {
        let dir = tempfile::tempdir().unwrap();
        let mcp = Arc::new(FakeMcp::new());
        let flow = flow(dir.path(), vec![true], false, Arc::clone(&mcp));
        flow.enable("ark.plugins.test", PluginEnableRequest { install: false })
            .await
            .unwrap();
        assert_eq!(mcp.upserts.lock().unwrap().len(), 1);

        flow.teardown("ark.plugins.test").await.unwrap();

        assert_eq!(
            mcp.deletes.lock().unwrap().as_slice(),
            ["test-tool".to_string()],
            "an uninstalled plugin must not leave its external server registered"
        );
        assert!(flow.status("ark.plugins.test").is_none());
        assert!(flow.ids().is_empty());
    }

    #[tokio::test]
    async fn sync_forgets_a_plugin_that_is_no_longer_served() {
        let dir = tempfile::tempdir().unwrap();
        let mcp = Arc::new(FakeMcp::new());
        let flow = flow(dir.path(), vec![true], false, Arc::clone(&mcp));
        assert_eq!(flow.ids(), vec!["ark.plugins.test".to_string()]);

        flow.sync(Vec::new());

        assert!(flow.ids().is_empty());
        assert!(flow.status("ark.plugins.test").is_none());
    }

    #[tokio::test]
    async fn a_plugin_that_appears_later_is_enableable() {
        let dir = tempfile::tempdir().unwrap();
        let mcp = Arc::new(FakeMcp::new());
        let flow = ProvisionFlow::load(
            Vec::new(),
            Arc::new(FakeRunner {
                detect_results: Mutex::new(vec![true].into()),
                install_ok: false,
            }),
        );
        flow.attach_mcp_servers(Arc::clone(&mcp) as Arc<dyn McpServerService>);
        assert!(flow.status("ark.plugins.test").is_none());

        flow.sync(vec![spec(dir.path())]);

        let view = flow
            .enable("ark.plugins.test", PluginEnableRequest { install: false })
            .await
            .unwrap();
        assert_eq!(view.state, "enabled");
    }

    #[test]
    fn unknown_plugin_id_is_a_validation_error() {
        let dir = tempfile::tempdir().unwrap();
        let mcp = Arc::new(FakeMcp::new());
        let flow = flow(dir.path(), vec![true], false, Arc::clone(&mcp));
        let err = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(flow.enable("other.plugin", PluginEnableRequest { install: false }))
            .unwrap_err();
        assert!(err.message.contains("declares no provision section"));
    }

    #[test]
    fn section_validation_rejects_paths_and_unknown_installers() {
        let mut section = spec(Path::new("/tmp")).section;
        section.detect.command = "/usr/bin/agent-desktop".to_string();
        assert!(section.validate().is_err());

        section = spec(Path::new("/tmp")).section;
        section.install.command = "curl".to_string();
        assert!(section.validate().is_err());

        section = spec(Path::new("/tmp")).section;
        section.mcp_server.id = "has space".to_string();
        assert!(section.validate().is_err());

        section = spec(Path::new("/tmp")).section;
        assert!(section.validate().is_ok());
    }

    /// `install.command` is allowlisted down to `cargo`, and `cargo` on PATH is
    /// a rustup proxy: without these three it falls back to
    /// `%USERPROFILE%\.rustup`, which on a machine whose toolchain lives
    /// elsewhere is an interrupted install. The env is cleared before spawning,
    /// so dropping them from the allowlist breaks `cargo install` outright.
    #[test]
    fn the_environment_allowlist_keeps_the_rustup_toolchain_resolvers() {
        for name in ["RUSTUP_HOME", "CARGO_HOME", "RUSTUP_TOOLCHAIN"] {
            assert!(
                ENV_PASSTHROUGH.contains(&name),
                "{name} must survive env_clear for cargo installs to resolve a toolchain"
            );
        }
    }
}
