//! Host-registered in-process plugin implementations.
//!
//! A directory plugin is declarative: it can only publish `static` payloads and
//! governed `http` actions, so a capability that needs state or local storage
//! cannot be expressed in `plugin.json`. This registry is the bridge: the
//! composition root registers the implementations it compiled in, and a plugin
//! directory whose id matches one of them is served by that implementation
//! instead of the declarative loader.
//!
//! The plugin still ships nothing executable. The host decides which ids have an
//! implementation, and the on-disk manifest must declare exactly what the
//! implementation declares (see `PluginHost`'s verification), so a directory
//! cannot quietly widen a builtin's capabilities.

use crate::domain::{validate_plugin_id, PluginManifest};
use crate::service::plugin::Plugin;
use ark_common::{ArkError, Result};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Builds one fresh plugin object.
///
/// A factory rather than a shared instance: a reload must not inherit state
/// from the registration it replaces.
pub type BuiltinFactory = Arc<dyn Fn() -> Result<Arc<dyn Plugin>> + Send + Sync>;

/// The implementations the composition root compiled in, by plugin id.
#[derive(Clone, Default)]
pub struct BuiltinPlugins {
    factories: BTreeMap<String, BuiltinFactory>,
}

impl std::fmt::Debug for BuiltinPlugins {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BuiltinPlugins")
            .field("ids", &self.factories.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl BuiltinPlugins {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register one implementation. A duplicate id is a wiring bug, not a
    /// silently last-wins override.
    pub fn register(
        &mut self,
        plugin_id: impl Into<String>,
        factory: BuiltinFactory,
    ) -> Result<()> {
        let plugin_id = plugin_id.into();
        validate_plugin_id(&plugin_id)?;
        if self.factories.insert(plugin_id.clone(), factory).is_some() {
            return Err(ArkError::conflict(format!(
                "builtin plugin {plugin_id} is registered twice"
            ))
            .with_detail("plugin_builtin_duplicate"));
        }
        Ok(())
    }

    pub fn get(&self, plugin_id: &str) -> Option<&BuiltinFactory> {
        self.factories.get(plugin_id)
    }

    pub fn contains(&self, plugin_id: &str) -> bool {
        self.factories.contains_key(plugin_id)
    }

    pub fn ids(&self) -> Vec<String> {
        self.factories.keys().cloned().collect()
    }
}

/// Why a directory may not stand in for a builtin.
pub fn verify_declaration(declared: &PluginManifest, builtin: &PluginManifest) -> Result<()> {
    let mismatch = |what: &str| {
        Err(ArkError::validation(format!(
            "plugin {} declares a different {what} than the builtin implementation it names",
            declared.id
        ))
        .with_detail("plugin_builtin_mismatch"))
    };
    if declared.version != builtin.version {
        return mismatch("version");
    }
    if declared.kind != builtin.kind {
        return mismatch("kind");
    }
    if declared.capabilities != builtin.capabilities {
        return mismatch("capability list");
    }
    if declared.requires != builtin.requires {
        return mismatch("requires");
    }
    if declared.http != builtin.http {
        return mismatch("http allowlist");
    }
    if declared.mcp != builtin.mcp {
        return mismatch("mcp declaration");
    }
    if declared.hooks != builtin.hooks {
        return mismatch("hooks section");
    }
    Ok(())
}
