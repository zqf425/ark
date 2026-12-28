//! Tool registry: registration, lookup, schema fingerprints (design §7.3).
//!
//! The registry computes each schema fingerprint **once** at registration and
//! caches it. A later `version()` bump is the signal that the prompt prefix is
//! stale, so the cache layer never has to guess whether the catalogue changed.

use ark_common::{ArkError, Result};
use ark_ports::{Tool, ToolArgs, ToolConcurrency, ToolContext, ToolOutput, ToolRegistryPort};
use ark_ports::{ToolCatalog, ToolPublisher, ToolSource};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};
use std::sync::{OnceLock, Weak};

use crate::domain::schema::fingerprint;

/// One registered tool plus its precomputed schema facts.
struct Entry {
    tool: Arc<dyn Tool>,
    schema: serde_json::Value,
    fingerprint: u64,
    group: Option<String>,
    /// How this tool may share a round, copied once at registration so the
    /// agent can snapshot the whole catalogue without touching the lock again.
    concurrency: ToolConcurrency,
}

#[derive(Default)]
struct State {
    entries: BTreeMap<String, Entry>,
    version: u64,
}

/// Registry of tools available to one runtime.
///
/// Names are unique: a second registration of the same name is a `Conflict`, not
/// a silent override, because a silent override would change which code runs
/// behind an unchanged schema.
pub struct ToolRegistry {
    state: RwLock<State>,
    dynamic: OnceLock<Arc<DynamicGroup>>,
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self {
            state: RwLock::new(State::default()),
            dynamic: OnceLock::new(),
        }
    }
}

impl std::fmt::Debug for ToolRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolRegistry")
            .field("names", &self.names())
            .field("version", &self.version())
            .finish()
    }
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register `tool`, failing when the name is already taken.
    pub fn register(&self, tool: Arc<dyn Tool>) -> Result<()> {
        let name = tool.name().to_string();
        let mut state = self.write()?;
        self.ensure_unsealed()?;
        if state.entries.contains_key(&name) {
            return Err(ArkError::conflict(format!(
                "tool `{name}` is already registered"
            )));
        }
        state.entries.insert(name, Entry::new(tool, None));
        state.version += 1;
        Ok(())
    }

    /// Register every tool, reporting the first conflict.
    pub fn register_all(&self, tools: Vec<Box<dyn Tool>>) -> Result<()> {
        for tool in tools {
            self.register(Arc::from(tool))?;
        }
        Ok(())
    }

    /// Replace the tools owned by one dynamic source.
    ///
    /// The replacement is atomic: callers may await while discovering remote
    /// tools, then acquire this short write lock only to publish the finished
    /// catalogue. Names owned by another source remain protected from a silent
    /// override. A schema/name change bumps the catalogue version; reconnecting
    /// an unchanged catalogue still swaps implementations so fresh sessions are
    /// used by subsequent calls.
    pub fn replace_group(&self, group: &str, tools: Vec<Arc<dyn Tool>>) -> Result<()> {
        let incoming = prepare_group(group, tools)?;
        let mut state = self.write()?;
        self.ensure_unsealed()?;
        state.replace(group.trim(), incoming)
    }

    /// Seal two builtin registries and return their single dynamic publisher.
    /// Two ToolRegistry references yield an Arc to ToolPublisher or an assembly error.
    pub fn share_dynamic(parent: &Self, child: &Self) -> Result<Arc<dyn ToolPublisher>> {
        if std::ptr::eq(parent, child) {
            return Err(ArkError::validation("tool registries must be distinct"));
        }
        let (a, b) = if (parent as *const Self) < (child as *const Self) {
            (parent, child)
        } else {
            (child, parent)
        };
        let first = a.write()?;
        let second = b.write()?;
        a.ensure_unsealed()?;
        b.ensure_unsealed()?;
        let group = Arc::new(DynamicGroup {
            protected: first
                .entries
                .keys()
                .chain(second.entries.keys())
                .cloned()
                .collect(),
            state: RwLock::new(State::default()),
        });
        // Holding both write guards prevents another attachment or late registration.
        let _ = a.dynamic.set(group.clone());
        let _ = b.dynamic.set(group.clone());
        Ok(group)
    }

    fn ensure_unsealed(&self) -> Result<()> {
        if self.dynamic.get().is_some() {
            return Err(ArkError::conflict("builtin tool registry is sealed"));
        }
        Ok(())
    }

    fn lookup<T>(&self, name: &str, read: impl FnOnce(&Entry) -> T) -> Option<T> {
        let local = self.read().ok()?;
        if let Some(entry) = local.entries.get(name) {
            return Some(read(entry));
        }
        let shared = self.dynamic.get()?.state.read().ok()?;
        shared.entries.get(name).map(read)
    }

    /// Capture the same identities that provided the schemas shown to the model.
    pub(super) fn capture(&self) -> Result<(ToolCatalog, ToolBindings)> {
        let local = self.read()?;
        let shared = self
            .dynamic
            .get()
            .map(|group| {
                group
                    .state
                    .read()
                    .map_err(|_| ArkError::internal("dynamic tool registry poisoned"))
            })
            .transpose()?;
        let mut entries: BTreeMap<_, _> = local.entries.iter().collect();
        let mut version = local.version;
        if let Some(shared) = shared.as_ref() {
            entries.extend(shared.entries.iter());
            version += shared.version;
        }
        let mut catalog = ToolCatalog {
            version,
            ..Default::default()
        };
        let mut bindings = BTreeMap::new();
        for (name, entry) in entries {
            catalog.names.push(name.clone());
            catalog.schemas.push(entry.schema.clone());
            catalog.concurrency.insert(name.clone(), entry.concurrency);
            bindings.insert(name.clone(), Arc::downgrade(&entry.tool));
        }
        Ok((catalog, bindings))
    }

    /// Look one tool up by name.
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.lookup(name, |entry| entry.tool.clone())
    }

    /// Whether a tool name is registered. Accepts a str and returns bool.
    pub fn contains(&self, name: &str) -> bool {
        self.lookup(name, |_| ()).is_some()
    }

    /// Execute one call against the registry.
    ///
    /// An unknown tool is a `NotFound` error rather than a panic or a synthetic
    /// success, so the model sees an honest answer.
    pub async fn execute(
        &self,
        name: &str,
        ctx: &ToolContext,
        args: ToolArgs,
    ) -> Result<ToolOutput> {
        let tool = self
            .get(name)
            .ok_or_else(|| ArkError::not_found(format!("tool `{name}` is not registered")))?;
        tool.execute(ctx, args).await
    }

    /// Cached fingerprint of one tool schema.
    pub fn fingerprint_of(&self, name: &str) -> Option<u64> {
        self.lookup(name, |entry| entry.fingerprint)
    }

    /// Return a u64 fingerprint of all model-visible descriptors in name order.
    pub fn catalog_fingerprint(&self) -> u64 {
        let joined: Vec<_> = self
            .schemas()
            .iter()
            .map(crate::domain::schema::canonical)
            .collect();
        crate::domain::schema::fingerprint_text(&joined.join("\u{1f}"))
    }

    /// Return a map of tool names to their per-turn concurrency declarations.
    pub fn concurrency_table(&self) -> BTreeMap<String, ToolConcurrency> {
        self.snapshot().concurrency
    }

    /// Read-only snapshot for the agent, which only needs names and schemas.
    pub fn port(self: &Arc<Self>) -> Arc<dyn ToolRegistryPort> {
        Arc::clone(self) as Arc<dyn ToolRegistryPort>
    }

    fn read(&self) -> Result<std::sync::RwLockReadGuard<'_, State>> {
        self.state
            .read()
            .map_err(|_| ArkError::internal("tool registry read lock poisoned"))
    }

    fn write(&self) -> Result<std::sync::RwLockWriteGuard<'_, State>> {
        self.state
            .write()
            .map_err(|_| ArkError::internal("tool registry write lock poisoned"))
    }
}

impl ToolRegistryPort for ToolRegistry {
    fn snapshot(&self) -> ToolCatalog {
        self.capture()
            .map(|(catalog, _)| catalog)
            .unwrap_or_default()
    }

    fn names(&self) -> Vec<String> {
        let Ok(local) = self.read() else {
            return vec![];
        };
        let mut names: Vec<_> = local.entries.keys().cloned().collect();
        if let Some(group) = self.dynamic.get() {
            let Ok(dynamic) = group.state.read() else {
                return vec![];
            };
            names.extend(dynamic.entries.keys().cloned());
            names.sort_unstable();
        }
        names
    }

    fn schemas(&self) -> Vec<serde_json::Value> {
        self.snapshot().schemas
    }

    fn version(&self) -> u64 {
        let Ok(local) = self.read() else { return 0 };
        let Some(group) = self.dynamic.get() else {
            return local.version;
        };
        group
            .state
            .read()
            .map(|dynamic| local.version + dynamic.version)
            .unwrap_or_default()
    }

    fn concurrency(&self, name: &str) -> ToolConcurrency {
        self.lookup(name, |entry| entry.concurrency)
            .unwrap_or(ToolConcurrency::Exclusive)
    }
}

pub(super) type ToolBindings = BTreeMap<String, Weak<dyn Tool>>;

mod dynamic;
use dynamic::{prepare_group, DynamicGroup};

impl Entry {
    fn new(tool: Arc<dyn Tool>, group: Option<String>) -> Self {
        let mut schema = serde_json::json!({
            "name":tool.name(),
            "parameters":tool.schema(),
        });
        if let Some(description) = tool
            .description()
            .or_else(|| tool.schema().get("description")?.as_str())
        {
            schema["description"] = description.into();
        }
        let fingerprint = fingerprint(&schema);
        let concurrency = tool.concurrency();
        Self {
            tool,
            schema,
            fingerprint,
            group,
            concurrency,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::tools::builtins;
    use ark_common::{ThreadId, TurnId};
    use ark_ports::{SandboxDecision, Tool};
    use async_trait::async_trait;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    struct NamedTool {
        name: &'static str,
        schema: &'static serde_json::Value,
    }

    #[async_trait]
    impl Tool for NamedTool {
        fn name(&self) -> &'static str {
            self.name
        }

        fn schema(&self) -> &'static serde_json::Value {
            self.schema
        }

        async fn execute(&self, _ctx: &ToolContext, _args: ToolArgs) -> Result<ToolOutput> {
            Ok(ToolOutput::ok("ok"))
        }
    }

    fn named_tool(name: &'static str) -> Arc<dyn Tool> {
        Arc::new(NamedTool {
            name,
            schema: Box::leak(Box::new(serde_json::json!({ "type": "object" }))),
        })
    }

    #[test]
    fn shared_group_conflicts_and_revocation_do_not_affect_other_sources() {
        use ark_ports::ToolSource::{Plugin, Server};
        let parent = registry();
        let child = ToolRegistry::new();
        let group = ToolRegistry::share_dynamic(&parent, &child).unwrap();
        let first = named_tool("a.greet");
        let weak = Arc::downgrade(&first);
        group.publish(Plugin("a"), vec![first]).unwrap();
        group
            .publish(Server("b"), vec![named_tool("b.run")])
            .unwrap();
        let snapshot = parent.snapshot();
        assert!(snapshot.names.contains(&"a.greet".into()));
        assert!(child.contains("a.greet"));
        assert!(!child.contains("read"));
        let version = child.version();
        assert!(group
            .publish(Server("a"), vec![named_tool("a.greet")])
            .is_err());
        assert!(group
            .publish(Server("x"), vec![named_tool("delegate_task")])
            .is_err());
        assert_eq!(version, child.version());
        group.withdraw(Plugin("a"));
        assert!(weak.upgrade().is_none());
        assert!(!parent.contains("a.greet"));
        assert!(!child.contains("a.greet"));
        assert!(parent.contains("b.run") && child.contains("b.run"));
        assert!(parent.contains("read"));
        assert_eq!(version + 1, child.version());
    }

    #[tokio::test]
    async fn a_bound_turn_cannot_dispatch_a_same_name_replacement() {
        let registry = Arc::new(registry());
        let child = ToolRegistry::new();
        let publisher = ToolRegistry::share_dynamic(&registry, &child).unwrap();
        let source = ark_ports::ToolSource::Server("mock");
        publisher
            .publish(source, vec![named_tool("mock.echo")])
            .unwrap();
        let runner = crate::RegistryToolRunner::new(
            registry,
            Arc::new(crate::BuiltinSandboxPolicy::new(crate::Autonomy::Strict)),
            PathBuf::new(),
        );
        let (old, catalog) = runner.for_turn().unwrap();
        let execute = |runner: Arc<crate::RegistryToolRunner>| async move {
            runner
                .run_decided(
                    PathBuf::new(),
                    ThreadId::new(),
                    TurnId::new(),
                    "mock.echo",
                    serde_json::json!({}),
                    SandboxDecision::ReadOnly,
                )
                .await
                .unwrap()
                .ok
        };
        assert!(execute(old.clone()).await);
        publisher
            .publish(source, vec![named_tool("mock.echo")])
            .unwrap();
        assert!(!execute(old).await);
        let (new, next) = runner.for_turn().unwrap();
        assert_eq!(catalog.version, next.version);
        assert!(execute(new).await);
    }

    #[test]
    fn readers_never_pair_names_and_schemas_from_different_generations() {
        let registry = registry();
        let child = ToolRegistry::new();
        let publisher = ToolRegistry::share_dynamic(&registry, &child).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for i in 0..400 {
                    let name = if i % 2 == 0 { "mock.a" } else { "mock.b" };
                    publisher
                        .publish(
                            ark_ports::ToolSource::Server("mock"),
                            vec![named_tool(name)],
                        )
                        .unwrap();
                }
            });
            for _ in 0..400 {
                let all = child.snapshot();
                assert_eq!(all.names.len(), all.schemas.len());
                assert_eq!(all.names.len(), all.concurrency.len());
                for (name, schema) in all.names.iter().zip(&all.schemas) {
                    assert_eq!(*name, schema["name"]);
                    assert!(all.concurrency.contains_key(name));
                }
            }
        });
    }

    fn registry() -> ToolRegistry {
        let registry = ToolRegistry::new();
        registry.register_all(builtins()).unwrap();
        registry
    }

    fn ctx() -> ToolContext {
        ToolContext {
            thread_id: ThreadId::new(),
            turn_id: TurnId::new(),
            workspace: std::env::temp_dir(),
            sandbox: SandboxDecision::ReadOnly,
            env: BTreeMap::<String, String>::new(),
        }
    }

    #[test]
    fn builtins_register_in_canonical_order() {
        let registry = registry();
        assert_eq!(
            registry.names(),
            vec![
                "bash",
                "edit",
                "find",
                "grep",
                "ls",
                "read",
                "request_user_input",
                "write",
            ]
        );
        assert_eq!(registry.version(), 8);
    }

    #[test]
    fn duplicate_registration_conflicts() {
        let registry = ToolRegistry::new();
        registry.register_all(builtins()).unwrap();
        let err = registry.register_all(builtins()).unwrap_err();
        assert!(err.message.contains("already registered"));
        assert_eq!(registry.version(), 8, "a failed register does not bump");
    }

    #[test]
    fn schemas_are_stable_and_fingerprinted() {
        let registry = registry();
        let first = registry.catalog_fingerprint();
        assert_eq!(first, registry.catalog_fingerprint());
        assert!(registry.fingerprint_of("read").is_some());
        assert_eq!(registry.fingerprint_of("nope"), None);
    }

    #[test]
    fn schemas_carry_the_tool_name() {
        let registry = registry();
        let schemas = registry.schemas();
        let names: Vec<String> = schemas
            .iter()
            .filter_map(|schema| schema["name"].as_str().map(str::to_string))
            .collect();
        assert_eq!(names.len(), 8);
        assert!(names.contains(&"read".to_string()));
    }

    #[test]
    fn schemas_use_the_uniform_function_shape() {
        let registry = registry();
        let bash = registry
            .schemas()
            .into_iter()
            .find(|schema| schema["name"] == "bash")
            .expect("bash schema");
        // Function shape: the raw JSON Schema lives under `parameters`, never
        // bare at the top level.
        assert_eq!(bash["parameters"]["type"], "object");
        assert!(bash["parameters"]["properties"]["command"].is_object());
        assert!(bash["parameters"]["required"].is_array());
        assert!(
            bash.get("type").is_none(),
            "schema must not leak to top level"
        );
        assert!(bash.get("properties").is_none());
        // `description` is only emitted when the tool schema declares one. Both keys
        // now exist, and their content is the contract: a tool that only reads
        // must name its class, and a tool that can write must not promise
        // blanket parallelism.
        let description = bash
            .get("description")
            .and_then(|value| value.as_str())
            .expect("bash declares a description");
        assert!(
            !description.contains("Parallel-safe"),
            "bash is process-isolated only; claiming parallel safety invites \
             concurrent writes: {description}"
        );
        assert!(
            description.contains("Read-only"),
            "bash must name the read-only case that is safe to batch: {description}"
        );
        let write = registry
            .schemas()
            .into_iter()
            .find(|schema| schema["name"] == "write")
            .expect("write schema");
        assert!(write["description"].is_string());
        assert!(
            !write["description"]
                .as_str()
                .unwrap_or_default()
                .contains("Parallel-safe"),
            "write is Exclusive and must not claim parallel safety"
        );
    }

    #[test]
    fn replacing_a_group_refreshes_catalog_without_duplicates_and_bumps_version() {
        let registry = ToolRegistry::new();
        registry.register(named_tool("read")).unwrap();
        let initial_version = registry.version();

        registry
            .replace_group("mcp", vec![named_tool("probe.ping")])
            .unwrap();
        assert_eq!(registry.names(), vec!["probe.ping", "read"]);
        assert_eq!(registry.version(), initial_version + 1);

        registry
            .replace_group("mcp", vec![named_tool("probe.ping")])
            .unwrap();
        assert_eq!(registry.names(), vec!["probe.ping", "read"]);
        assert_eq!(registry.version(), initial_version + 1);

        registry.replace_group("mcp", Vec::new()).unwrap();
        assert_eq!(registry.names(), vec!["read"]);
        assert_eq!(registry.version(), initial_version + 2);
    }

    #[tokio::test]
    async fn unknown_tool_is_not_found() {
        let registry = registry();
        let err = registry
            .execute("nope", &ctx(), ToolArgs::default())
            .await
            .unwrap_err();
        assert_eq!(err.code, ark_common::ArkErrorCode::NotFound);
    }

    #[tokio::test]
    async fn registered_tool_runs_through_the_registry() {
        let registry = registry();
        let dir = crate::exec::testsupport::temp_workspace("registry-exec");
        std::fs::write(dir.join("a.txt"), "body\n").unwrap();
        let mut context = ctx();
        context.workspace = PathBuf::from(&dir);
        let out = registry
            .execute(
                "read",
                &context,
                ToolArgs(serde_json::json!({ "path": "a.txt" })),
            )
            .await
            .unwrap();
        assert!(out.ok);
        assert!(out.content.contains("body"));
    }

    #[test]
    fn port_view_exposes_the_same_catalogue() {
        let registry = Arc::new(registry());
        let port = registry.port();
        assert_eq!(port.names().len(), 8);
        assert_eq!(port.version(), 8);
        assert_eq!(port.schemas().len(), 8);
    }
}
