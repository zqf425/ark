//! External MCP server connections: configuration, persistence and tool export.
//!
//! # What this module owns
//!
//! [`McpServerRegistry`] is the user-facing half of the MCP client direction. The
//! in-process [`crate::service::McpBus`] is unchanged: plugins still publish
//! tools locally and this crate is still the single egress. Here we add the
//! *other* direction, where the runtime is the client of servers the user
//! configured (design 7.6.1).
//!
//! ```text
//! <data_dir>/mcp-servers.json -> entries -> transport -> McpToolAdapter
//!                                   ^                          |
//!                                   |                          v
//!                            list()/upsert()           ark_ports::Tool
//! ```
//!
//! # Failure isolation
//!
//! Nothing here treats one server as fatal. [`McpServerRegistry::connect_all`]
//! tries each enabled server independently and records `last_error` on the view
//! when it fails, so a broken `command` or an unreachable endpoint cannot hide
//! the servers that do work. [`McpServerRegistry::test`] never panics either: a
//! spawn failure, a timeout and an HTTP error status all come back as
//! `ok: false` with a message the GUI can show verbatim.
//!
//! # Secrets
//!
//! v1 persists `env` / `headers` in the JSON file as-is and never echoes them:
//! [`ark_contract::McpServerView`] has no field for a value, so `list()` cannot
//! leak one. Moving the values into the OS keyring is a follow-up; see
//! [`store`] for the note kept next to the write path.

mod egress;
mod ownership;
mod session;
mod store;
mod tool;

#[cfg(test)]
mod tests;

use ark_common::{ArkError, Result};
use ark_contract::{McpServerEntry, McpServerListResponse, McpServerTestResponse, McpServerView};
use ark_http::{HttpBus, HttpPolicy, InMemoryDiagnosticSink};
use ark_ports::{Tool, ToolPublisher, ToolSource};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

pub use tool::McpToolAdapter;

use crate::domain::server_entry;
use session::{BusSlot, ClientContext, Connected, ServerSession};
use store::ServerStore;

/// Upper bound for `test()` and for one server during `connect_all()`.
pub(crate) const CONNECT_TIMEOUT_MS: u64 = 15_000;

/// Per-server connection state. Never persisted: a restart reconnects.
#[derive(Default)]
struct Runtime {
    discovery: Option<Arc<()>>,
    dedicated: Option<Weak<dyn Tool>>,
    session: Option<Arc<ServerSession>>,
    connected: bool,
    tool_count: u64,
    last_error: Option<String>,
}

/// Everything behind the lock. The guard is never held across an `.await`;
/// async steps clone what they need first.
#[derive(Default)]
struct State {
    /// Sorted by id, matching the order returned to the GUI.
    entries: Vec<McpServerEntry>,
    owners: BTreeMap<String, String>,
    /// Restored registrations are inert until the host verifies the plugin.
    pending: std::collections::BTreeSet<String>,
    /// Keyed by server id. A missing key means "never connected".
    runtime: BTreeMap<String, Runtime>,
}

/// Configured external MCP servers plus their live connections.
pub struct McpServerRegistry {
    store: ServerStore,
    client: ClientContext,
    state: Mutex<State>,
    publisher: std::sync::OnceLock<Arc<dyn ToolPublisher>>,
}

impl std::fmt::Debug for McpServerRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServerRegistry")
            .field("path", &self.store.path())
            .field("bus", &self.client.bus.is_ok())
            .finish_non_exhaustive()
    }
}

impl McpServerRegistry {
    /// Load a `McpServerRegistry` from a directory (`PathBuf`) using the host
    /// product version (`&'static str`) for handshakes and HTTP grants.
    /// A missing document is an empty configuration.
    pub fn new(data_dir: PathBuf, product_version: &'static str) -> Self {
        let registry = Self {
            store: ServerStore::new(&data_dir),
            client: ClientContext {
                bus: build_bus(),
                product_version,
            },
            state: Mutex::new(State::default()),
            publisher: std::sync::OnceLock::new(),
        };
        if let Ok(snapshot) = registry.store.load() {
            let mut state = registry.state.lock().unwrap_or_else(|e| e.into_inner());
            state.entries = snapshot.entries;
            state.pending = snapshot.owners.keys().cloned().collect();
            state.owners = snapshot.owners;
        }
        registry
    }

    /// Path of the persistence file (useful for diagnostics and tests).
    pub fn data_path(&self) -> &std::path::Path {
        self.store.path()
    }

    /// Current configuration and connection state. Never contains `env` or
    /// header values: [`McpServerView`] has no field for them.
    pub fn list(&self) -> McpServerListResponse {
        match self.state.lock() {
            Ok(state) => views(&state),
            Err(_) => McpServerListResponse::default(),
        }
    }

    /// Insert or replace one server.
    ///
    /// Re-using an existing id is an update, not an error. The document is
    /// written before memory changes, so a failed write cannot leave the
    /// in-memory list ahead of the file. A replaced entry loses its session,
    /// because the old transport was built from the old configuration.
    pub fn upsert(&self, entry: McpServerEntry) -> Result<McpServerListResponse> {
        self.upsert_as(None, entry)
    }

    fn upsert_as(
        &self,
        owner: Option<&str>,
        entry: McpServerEntry,
    ) -> Result<McpServerListResponse> {
        let mut entry = server_entry::normalize(entry)?;
        let mut state = self.lock()?;
        let mut next = state.entries.clone();
        match next.iter_mut().find(|existing| existing.id == entry.id) {
            Some(slot) => {
                state.require_owner(&entry.id, owner)?;
                // The read model never exposes env/header values. An edit that
                // omits them must keep the stored secrets rather than erase
                // credentials the form intentionally could not prefill.
                if owner.is_none() && entry.env.is_empty() {
                    entry.env = slot.env.clone();
                }
                if owner.is_none() && entry.headers.is_empty() {
                    entry.headers = slot.headers.clone();
                }
                *slot = entry.clone();
            }
            None => next.push(entry.clone()),
        }
        next.sort_by(|a, b| a.id.cmp(&b.id));
        ensure_distinct_egress(&next)?;
        let mut owners = state.owners.clone();
        if let Some(plugin_id) = owner {
            owners.insert(entry.id.clone(), plugin_id.to_owned());
        }
        self.store.save(&state, &next, &owners)?;
        state.entries = next;
        self.withdraw(&entry.id);
        state.owners = owners;
        state.pending.remove(&entry.id);
        state.runtime.remove(&entry.id);
        Ok(views(&state))
    }

    /// Remove one server. An unknown id is a `NotFound` error, not a silent
    /// success: the GUI needs to tell "already gone" from "never existed".
    pub fn delete(&self, id: &str) -> Result<McpServerListResponse> {
        self.delete_as(None, id)
    }

    fn delete_as(&self, owner: Option<&str>, id: &str) -> Result<McpServerListResponse> {
        let id = id.trim();
        let mut state = self.lock()?;
        if !state.entries.iter().any(|entry| entry.id == id) {
            if owner.is_some() {
                // Retrying after a successful removal but a failed publication.
                return Ok(views(&state));
            }
            return Err(
                ArkError::not_found(format!("mcp server {id} is not configured"))
                    .with_detail("mcp_server_not_found"),
            );
        }
        state.require_owner(id, owner)?;
        let next: Vec<McpServerEntry> = state
            .entries
            .iter()
            .filter(|entry| entry.id != id)
            .cloned()
            .collect();
        let mut owners = state.owners.clone();
        owners.remove(id);
        if let Err(err) = self.store.save(&state, &next, &owners) {
            // Retain ownership for retry but never reconnect after an authorized
            // revocation. Unrelated servers and rejected claimants cannot enter here.
            if owner.is_some() {
                state.pending.insert(id.to_owned());
                self.withdraw(id);
                state.runtime.remove(id);
            }
            return Err(err);
        }
        state.entries = next;
        self.withdraw(id);
        state.owners = owners;
        state.pending.remove(id);
        state.runtime.remove(id);
        Ok(views(&state))
    }

    /// Probe one server and report its tools.
    ///
    /// A live session is reused so a test cannot replace the connection the
    /// registered adapters still hold. A server that is not connected is probed
    /// with a temporary session that is closed before return: `test` must not
    /// leave a second child process or publish tools. Disabled servers may
    /// still be tested: the user is validating a configuration before turning
    /// it on.
    pub async fn test(&self, id: &str) -> McpServerTestResponse {
        let entry = match self.entry(id) {
            Some(entry) => entry,
            None => return missing(id),
        };
        let started = Instant::now();
        if let Some(session) = self.live_session(id) {
            // Waiting for the session gate is not part of the probe budget: a
            // long model tool call can hold that lock for up to 60s. Hold the
            // gate across reopen + tools/list so another request cannot slip in.
            let Ok(_gate) = tokio::time::timeout(
                Duration::from_millis(CONNECT_TIMEOUT_MS),
                session.lock_gate(),
            )
            .await
            else {
                return test_err(
                    format!("mcp server {} is busy with another request", entry.id),
                    elapsed_ms(started),
                );
            };
            let outcome = tokio::time::timeout(
                Duration::from_millis(CONNECT_TIMEOUT_MS),
                session.list_tools_holding_gate(),
            )
            .await;
            let latency_ms = elapsed_ms(started);
            return match outcome {
                Ok(Ok(tools)) => test_ok(&entry, tools, latency_ms),
                Ok(Err(err)) => test_err(describe(&err), latency_ms),
                Err(_) => test_err(
                    format!("mcp server {} test timed out", entry.id),
                    latency_ms,
                ),
            };
        }
        let outcome = connect_entry(&entry, &self.client).await;
        let latency_ms = elapsed_ms(started);
        match outcome {
            Ok(connected) => {
                let tools = connected.tools.clone();
                let _ = connected.session.close().await;
                test_ok(&entry, tools, latency_ms)
            }
            Err(err) => {
                let message = describe(&err);
                if let Ok(mut state) = self.lock() {
                    if state.entries.contains(&entry) {
                        let runtime = state.runtime.entry(entry.id.clone()).or_default();
                        if runtime.session.is_none() && runtime.discovery.is_none() {
                            runtime.last_error = Some(message.clone());
                        }
                    }
                }
                test_err(message, latency_ms)
            }
        }
    }

    fn live_session(&self, id: &str) -> Option<Arc<ServerSession>> {
        self.state.lock().ok().and_then(|state| {
            state
                .runtime
                .get(id)
                .and_then(|runtime| runtime.session.clone())
        })
    }

    /// Attach one ToolPublisher during assembly. Returns a conflict on repeated registration.
    pub fn attach_tool_publisher(&self, publisher: Arc<dyn ToolPublisher>) -> Result<()> {
        self.publisher
            .set(publisher)
            .map_err(|_| ArkError::conflict("MCP publisher already attached"))
    }

    fn withdraw(&self, id: &str) {
        if let Some(publisher) = self.publisher.get() {
            publisher.withdraw(ToolSource::Server(id));
        }
    }

    /// Discover one configured server by str id and return its live tool adapters.
    /// A replaced or removed entry cannot commit a late result, even if re-added unchanged.
    pub async fn synchronize(&self, id: &str) -> Result<Vec<Arc<dyn Tool>>> {
        let ticket = Arc::new(());
        let entry = {
            let mut state = self.lock()?;
            let Some(entry) = state
                .entries
                .iter()
                .find(|v| v.id == id && v.enabled && !state.pending.contains(id))
                .cloned()
            else {
                return Ok(Vec::new());
            };
            state.runtime.entry(id.to_owned()).or_default().discovery = Some(ticket.clone());
            entry
        };
        let outcome = connect_entry(&entry, &self.client).await.map(|connected| {
            let tools = export(&entry, &connected);
            (connected, tools)
        });
        self.complete_discovery(id, &ticket, outcome)
    }

    fn complete_discovery(
        &self,
        id: &str,
        ticket: &Arc<()>,
        outcome: Result<(Connected, Vec<Arc<dyn Tool>>)>,
    ) -> Result<Vec<Arc<dyn Tool>>> {
        let mut state = self.lock()?;
        let Some(runtime) = state.runtime.get_mut(id) else {
            return Ok(Vec::new());
        };
        if !runtime
            .discovery
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, ticket))
        {
            return Ok(Vec::new());
        }
        runtime.discovery = None;
        let (connected, tools) = match outcome {
            Ok(found) => found,
            Err(err) => {
                self.withdraw(id);
                *runtime = Runtime {
                    last_error: Some(describe(&err)),
                    ..Default::default()
                };
                return Ok(Vec::new());
            }
        };
        if let Some(publisher) = self.publisher.get() {
            if let Err(error) = publisher.publish(ToolSource::Server(id), tools.clone()) {
                self.withdraw(id);
                *runtime = Runtime {
                    last_error: Some(format!("tool publication: {}", error.message)),
                    ..Default::default()
                };
                return Err(error);
            }
        }
        runtime.dedicated = match tools.as_slice() {
            [only] => Some(Arc::downgrade(only)),
            _ => None,
        };
        runtime.session = Some(connected.session);
        runtime.connected = true;
        runtime.tool_count = tools.len() as u64;
        runtime.last_error = None;
        Ok(tools)
    }

    /// Resolve a user-managed single-tool grant by server and tool (&str).
    /// Returns Result<Option<Weak<dyn Tool>>>. Absence permits another backend.
    /// A configured but unusable grant fails closed to prevent silent rerouting.
    pub fn dedicated_tool(&self, server: &str, tool: &str) -> Result<Option<Weak<dyn Tool>>> {
        let state = self.lock()?;
        let Some(entry) = state.entries.iter().find(|entry| entry.id == server) else {
            return Ok(None);
        };
        state.require_owner(server, None)?;
        if !entry.enabled || entry.allow_tools != [tool] {
            return Err(ArkError::validation(
                "dedicated MCP tool requires an explicit single-tool grant",
            ));
        }
        let selected = state
            .runtime
            .get(server)
            .and_then(|runtime| runtime.dedicated.as_ref())
            .and_then(Weak::upgrade)
            .filter(|selected| selected.name() == qualified(server, tool))
            .ok_or_else(|| ArkError::not_found("dedicated MCP tool unavailable"))?;
        Ok(Some(Arc::downgrade(&selected)))
    }

    /// Discover all enabled servers. Returns healthy tool adapters, isolating failed sources.
    pub async fn connect_all(&self) -> Vec<Arc<dyn Tool>> {
        let mut adapters = Vec::new();
        for entry in self.enabled_entries() {
            if let Ok(tools) = self.synchronize(&entry.id).await {
                adapters.extend(tools);
            }
        }
        adapters
    }

    fn entry(&self, id: &str) -> Option<McpServerEntry> {
        let id = id.trim();
        let state = self.state.lock().ok()?;
        state
            .entries
            .iter()
            .find(|entry| entry.id == id && !state.pending.contains(id))
            .cloned()
    }

    fn enabled_entries(&self) -> Vec<McpServerEntry> {
        self.state
            .lock()
            .map(|state| {
                state
                    .entries
                    .iter()
                    .filter(|entry| entry.enabled && !state.pending.contains(&entry.id))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    fn lock(&self) -> Result<MutexGuard<'_, State>> {
        self.state
            .lock()
            .map_err(|_| ArkError::internal("mcp server registry poisoned"))
    }
}

/// Connect with the shared timeout and keep the session for tool execution.
async fn connect_entry(entry: &McpServerEntry, client: &ClientContext) -> Result<Connected> {
    let attempt = session::connect(entry, client);
    match tokio::time::timeout(Duration::from_millis(CONNECT_TIMEOUT_MS), attempt).await {
        Ok(result) => result,
        Err(_) => Err(ArkError::new(
            ark_common::ArkErrorCode::RuntimeUnavailable,
            format!(
                "mcp server {} did not answer within {CONNECT_TIMEOUT_MS}ms",
                entry.id
            ),
        )
        .with_detail("mcp_connect_timeout")),
    }
}

/// Build adapters, honouring `allow_tools` (empty = everything).
fn export(entry: &McpServerEntry, connected: &Connected) -> Vec<Arc<dyn Tool>> {
    connected
        .tools
        .iter()
        .filter(|tool| allowed(entry, &tool.name))
        .map(|tool| {
            Arc::new(
                McpToolAdapter::new(
                    &entry.id,
                    &tool.name,
                    Some(tool.input_schema.clone()),
                    connected.session.clone(),
                )
                .with_description(tool.description.clone()),
            ) as Arc<dyn Tool>
        })
        .collect()
}

fn allowed(entry: &McpServerEntry, tool: &str) -> bool {
    entry.allow_tools.is_empty() || entry.allow_tools.iter().any(|item| item == tool)
}

/// `<server>.<tool>`, the name the model uses and the GUI lists.
fn qualified(server: &str, tool: &str) -> String {
    format!("{server}.{tool}")
}

fn views(state: &State) -> McpServerListResponse {
    McpServerListResponse {
        servers: state
            .entries
            .iter()
            .map(|entry| view_of(entry, state.runtime.get(&entry.id)))
            .collect(),
    }
}

fn view_of(entry: &McpServerEntry, runtime: Option<&Runtime>) -> McpServerView {
    McpServerView {
        id: entry.id.clone(),
        transport: entry.transport,
        enabled: entry.enabled,
        command: entry.command.clone(),
        args: entry.args.clone(),
        url: entry.url.clone(),
        allow_tools: entry.allow_tools.clone(),
        has_env: !entry.env.is_empty(),
        has_headers: !entry.headers.is_empty(),
        connected: runtime.map(|state| state.connected).unwrap_or(false),
        tool_count: runtime.map(|state| state.tool_count).unwrap_or(0),
        last_error: runtime.and_then(|state| state.last_error.clone()),
    }
}

fn missing(id: &str) -> McpServerTestResponse {
    McpServerTestResponse {
        ok: false,
        tools: Vec::new(),
        latency_ms: 0,
        message: format!("mcp server {} is not configured", id.trim()),
    }
}

fn test_ok(
    entry: &McpServerEntry,
    tools: Vec<crate::domain::jsonrpc::ToolDescriptor>,
    latency_ms: u64,
) -> McpServerTestResponse {
    let tools: Vec<String> = tools
        .iter()
        .filter(|tool| allowed(entry, &tool.name))
        .map(|tool| qualified(&entry.id, &tool.name))
        .collect();
    McpServerTestResponse {
        message: format!(
            "connected to {} and found {} tool(s)",
            entry.id,
            tools.len()
        ),
        ok: true,
        tools,
        latency_ms,
    }
}

fn test_err(message: String, latency_ms: u64) -> McpServerTestResponse {
    McpServerTestResponse {
        ok: false,
        tools: Vec::new(),
        latency_ms,
        message,
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
}

/// Two entries must not share one HTTP egress grant.
///
/// The grant is derived from the server id and lives in one namespace, so ids
/// that differ only by case would silently overwrite each other's allowlist.
fn ensure_distinct_egress(entries: &[McpServerEntry]) -> Result<()> {
    let mut seen: BTreeMap<String, &str> = BTreeMap::new();
    for entry in entries {
        let derived = egress::egress_plugin_id(&entry.id);
        if let Some(existing) = seen.get(&derived) {
            if *existing != entry.id {
                return Err(ArkError::conflict(format!(
                    "mcp server ids {existing:?} and {:?} only differ by case; rename one of them",
                    entry.id
                ))
                .with_detail("mcp_server_id_conflict"));
            }
        }
        seen.insert(derived, entry.id.as_str());
    }
    Ok(())
}

/// Turn an internal error into a message aimed at the user.
///
/// `detail` discriminates the cases the GUI cares about - spawn failure,
/// timeout, HTTP status - without exposing a Rust backtrace.
fn describe(err: &ArkError) -> String {
    match err.detail.as_deref() {
        Some("mcp_transport_spawn_failed") => {
            format!("failed to start the server: {}", err.message)
        }
        Some("mcp_connect_timeout") => err.message.clone(),
        Some("mcp_transport_status") => format!("server rejected the request: {}", err.message),
        Some("mcp_egress_unavailable") => format!("http egress unavailable: {}", err.message),
        Some("invalid_command") | Some("invalid_url") => err.message.clone(),
        _ => err.message.clone(),
    }
}

/// One HTTP egress for every remote server.
///
/// `allow_insecure_http` is on because a user may configure a server on
/// `localhost`; the per-server allowlist still limits each entry to its own
/// host, so this is not a general downgrade.
fn build_bus() -> BusSlot {
    let policy = HttpPolicy {
        allow_insecure_http: true,
        ..HttpPolicy::default()
    };
    HttpBus::new(
        policy,
        Arc::new(ark_http::CredentialVault::new()),
        Arc::new(InMemoryDiagnosticSink::new(256)),
    )
    .map(Arc::new)
    .map_err(|err| format!("cannot build mcp http egress: {}", err.message))
}
