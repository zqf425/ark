//! Load bounded immutable assets only at registration. A reload creates a new
//! identity even if the page names and package version do not change.
use crate::domain::{resolve_within_root, DirectoryManifest};
use ark_common::{ArkError, Result};
use ark_ports::{AppAction, AppPage, CancelToken};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

const PERMISSIONS: &[&str] = &[
    "agent.run",
    "network.readPublicSources",
    "storage.private",
    "files.export",
    "clipboard.write",
];

pub(super) fn load(root: &Path, manifest: &DirectoryManifest) -> Result<BTreeMap<String, AppPage>> {
    let mut pages = BTreeMap::new();
    if manifest
        .permissions
        .iter()
        .any(|p| !PERMISSIONS.contains(&p.as_str()))
    {
        return Err(ArkError::validation("unknown application permission"));
    }
    let actions = actions(root, manifest)?;
    let mut total = 0;
    for page in &manifest.ui.pages {
        if !page.route.starts_with("/apps/") {
            continue;
        }
        let bundle = page.bundle.as_deref().unwrap_or_default();
        if !page.id.starts_with(&format!("{}.", manifest.id))
            || !valid_name(&page.id)
            || !valid_name(&page.route[6..])
            || !bundle.ends_with(".html")
            || bundle.contains('\\')
            || pages.len() >= 8
        {
            return Err(ArkError::validation("invalid application page declaration"));
        }
        let html = asset(root, bundle, 2 * 1024 * 1024)?;
        total += html.len();
        if total > 4 * 1024 * 1024 {
            return Err(ArkError::validation("application page budget exceeded"));
        }
        pages.insert(
            page.id.clone(),
            AppPage {
                plugin_id: manifest.id.clone(),
                html,
                actions: actions.clone(),
                permissions: manifest.permissions.clone(),
                revoked: CancelToken::new(),
            },
        );
    }
    if pages.is_empty() && (!manifest.permissions.is_empty() || manifest.agent.is_some()) {
        return Err(ArkError::validation("application requires an /apps/ page"));
    }
    Ok(pages)
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 160
        && !name.contains("..")
        && name != "."
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

fn actions(root: &Path, manifest: &DirectoryManifest) -> Result<BTreeMap<String, AppAction>> {
    let mut actions = BTreeMap::new();
    let Some(agent) = &manifest.agent else {
        return Ok(actions);
    };
    if !manifest.permissions.iter().any(|p| p == "agent.run")
        || agent.actions.is_empty()
        || agent.actions.len() > 16
    {
        return Err(ArkError::validation(
            "invalid application actions or missing agent.run",
        ));
    }
    for action in &agent.actions {
        if !valid_name(&action.id)
            || actions.contains_key(&action.id)
            || action.tools.len() > 1
            || action.tools.iter().any(|tool| tool != "web_search")
            || !action.prompt.ends_with(".md")
        {
            return Err(ArkError::validation("invalid application action"));
        }
        actions.insert(
            action.id.clone(),
            AppAction {
                prompt: asset(root, &action.prompt, 8 * 1024 - 64)?,
                search: !action.tools.is_empty(),
            },
        );
    }
    Ok(actions)
}

fn asset(root: &Path, relative: &str, cap: usize) -> Result<Arc<str>> {
    let path = resolve_within_root(root, relative)?;
    let invalid = || ArkError::validation("invalid, missing or oversized application asset");
    if !path.is_file() {
        return Err(invalid());
    }
    let file = std::fs::File::open(path).map_err(|_| invalid())?;
    let mut data = String::new();
    file.take(cap as u64 + 1)
        .read_to_string(&mut data)
        .map_err(|_| invalid())?;
    if data.len() > cap || data.trim().is_empty() {
        return Err(invalid());
    }
    Ok(data.into())
}
