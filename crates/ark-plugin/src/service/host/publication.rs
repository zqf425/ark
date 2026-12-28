//! Publish only complete registrations. Errors roll back the candidate while
//! the host still owns the registration, before an HTTP reader can observe it.

use super::{PluginDiagnostic, PluginDiagnosticSink, PluginHost, PluginManifest};
use ark_common::{ArkError, Result};
use ark_mcp::PluginTool;
use ark_ports::{Tool, ToolPublisher, ToolSource};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

#[derive(Default)]
pub(super) struct Publication {
    sink: OnceLock<Arc<dyn ToolPublisher>>,
    blocked: Mutex<BTreeSet<String>>,
}

impl Publication {
    pub(super) fn withdraw(&self, id: &str) {
        if let Some(sink) = self.sink.get() {
            sink.withdraw(ToolSource::Plugin(id));
        }
        self.blocked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
    }

    pub(super) fn check_reload(&self, id: &str) -> Result<()> {
        if self
            .blocked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(id)
        {
            return Err(ArkError::conflict(format!(
                "plugin {id} publication is blocked; resynchronize before reload"
            )));
        }
        Ok(())
    }
}

impl PluginHost {
    /// Attach the host ToolPublisher and publish boot registrations, returning Result<()>.
    pub fn attach_tool_publisher(&self, sink: Arc<dyn ToolPublisher>) -> Result<()> {
        let registry = self.lock();
        self.publication
            .sink
            .set(sink)
            .map_err(|_| ArkError::conflict("plugin publisher already attached"))?;
        for id in registry.loaded_ids() {
            if let Some(manifest) = registry.manifest(&id) {
                self.publish_registration(manifest)?;
            }
        }
        Ok(())
    }

    pub(super) fn publish_registration(&self, manifest: &PluginManifest) -> Result<()> {
        let Some(sink) = self.publication.sink.get() else {
            return Ok(());
        };
        let id = &manifest.id;
        let source = ToolSource::Plugin(id);
        let bus = self
            .mcp
            .as_ref()
            .ok_or_else(|| ArkError::internal("plugin MCP bus missing"))?;
        let result = bus
            .catalog()
            .tools
            .into_iter()
            .filter(|spec| spec.plugin_id == *id)
            .map(|spec| {
                PluginTool::new(bus.clone(), id, &spec.tool, spec.schema)
                    .map(|tool| Arc::new(tool) as Arc<dyn Tool>)
            })
            .collect::<Result<Vec<_>>>()
            .and_then(|tools| {
                // Only transient service failures merit one bounded retry.
                match sink.publish(source, tools.clone()) {
                    Err(error) if error.code == ark_common::ArkErrorCode::RuntimeUnavailable => {
                        sink.publish(source, tools)
                    }
                    result => result,
                }
            });
        let mut blocked = self
            .publication
            .blocked
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Err(err) = &result {
            sink.withdraw(source);
            blocked.insert(id.clone());
            self.diagnostics.record(PluginDiagnostic::new(
                "plugin_load_failed",
                id,
                &manifest.version.to_string(),
                format!("tool publication failed: {}", err.message),
            ));
        } else {
            blocked.remove(id);
        }
        result
    }
}
