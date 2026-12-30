//! Compare host-enforced authority. Never return prompt or HTTP bodies, command
//! arguments, request headers, credentials or full target URLs in a permission list.
use crate::domain::directory::{DirectoryManifest, ToolAction};
use std::collections::BTreeSet;

pub(super) fn changes(
    old: &DirectoryManifest,
    new: &DirectoryManifest,
) -> (Vec<String>, Vec<String>) {
    let (before, after) = (grants(old), grants(new));
    let mut added: Vec<_> = after.difference(&before).cloned().collect();
    let removed = before.difference(&after).cloned().collect();
    if new.provision.is_some() && old.provision != new.provision {
        added.push("provision.commands".into());
    }
    for tool in &new.tools {
        if matches!(tool.action, ToolAction::Http { .. })
            && old
                .tools
                .iter()
                .any(|prior| prior.name == tool.name && prior.action != tool.action)
        {
            added.push(format!("http.request:{}", tool.name));
        }
    }
    (added, removed)
}

pub(in crate::service::host) fn grants(manifest: &DirectoryManifest) -> BTreeSet<String> {
    let mut grants: BTreeSet<String> = manifest.permissions.iter().cloned().collect();
    for cap in &manifest.capabilities {
        if let Ok(serde_json::Value::String(name)) = serde_json::to_value(cap) {
            grants.insert(format!("capability:{name}"));
        }
    }
    for (label, items) in [
        ("http.allow", &manifest.http.allow),
        ("mcp.consume", &manifest.mcp.consume),
        ("mcp.expose", &manifest.mcp.expose),
    ] {
        grants.extend(items.iter().map(|item| format!("{label}:{item}")));
    }
    if let Some(agent) = &manifest.agent {
        for action in &agent.actions {
            grants.insert(format!("agent.action:{}", action.id));
            for tool in &action.tools {
                grants.insert(format!("agent.tool:{}:{tool}", action.id));
            }
        }
    }
    for tool in &manifest.tools {
        if let ToolAction::Http { credential, .. } = &tool.action {
            grants.insert(format!("http.tool:{}", tool.name));
            if credential.is_some() {
                grants.insert(format!("http.credential:{}", tool.name));
            }
        }
    }
    if let Some(spec) = &manifest.provision {
        let mcp = &spec.mcp_server;
        grants.insert(format!("provision.server:{}", mcp.id));
        if mcp.allow_tools.is_empty() {
            grants.insert("provision.tools:*".into());
        }
        for tool in &mcp.allow_tools {
            grants.insert(format!("provision.tools:{tool}"));
        }
    }
    grants
}
