//! Load bounded immutable assets only at registration. A reload creates a new
//! identity even if the page names and package version do not change.
use crate::domain::code::{CodeSection, PERMISSION};
use crate::domain::{resolve_within_root, DirectoryManifest};
use ark_common::{ArkError, Result};
use ark_ports::{AppAction, AppCode, AppPage, CancelToken};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

const PERMISSIONS: &[&str] = &[
    "agent.run",
    PERMISSION,
    "network.readPublicSources",
    "storage.private",
    "files.export",
    "clipboard.write",
];

pub(super) fn load(
    root: &Path,
    manifest: &DirectoryManifest,
    manifest_sha256: &[u8; 32],
) -> Result<BTreeMap<String, AppPage>> {
    manifest.validate_code()?;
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
                code: manifest
                    .code
                    .as_ref()
                    .map(|code| {
                        code_snapshot(root, code, &manifest.version, manifest_sha256, &html)
                    })
                    .transpose()?,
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

fn code_snapshot(
    root: &Path,
    code: &CodeSection,
    version: &str,
    manifest_sha256: &[u8; 32],
    html: &str,
) -> Result<Arc<AppCode>> {
    let mut digest = Sha256::new();
    digest.update(b"ark.code.session.v1\0");
    digest.update(manifest_sha256);
    // Length-prefix each asset so redistributing bytes between roles invalidates approvals.
    let mut bind = |text: &str| {
        digest.update((text.len() as u64).to_be_bytes());
        digest.update(text.as_bytes());
    };
    bind(html);
    let mut instruction = |path: &str| -> Result<Arc<str>> {
        let text = asset(root, path, 8192)?;
        if text.contains('\0') {
            return Err(ArkError::validation("invalid code instruction"));
        }
        bind(&text);
        Ok(text)
    };
    let skill = instruction(&code.skill)?;
    let mut roles = BTreeMap::new();
    for (role, path) in code.roles.entries() {
        roles.insert(role.to_owned(), instruction(path)?);
    }
    Ok(Arc::new(AppCode {
        skill,
        roles,
        max_fixes: code.max_fixes,
        run_directory: code.run_directory.clone(),
        version: version.to_owned(),
        digest: format!("{:x}", digest.finalize()),
    }))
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
