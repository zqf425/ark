use super::*;
use ark_contract::{
    PluginUninstallOptions, PluginUpgradeKind, PluginUpgradePreview, PluginUpgradeRequest,
};
use ark_ports::PluginHostService;
use std::fs;

const ID: &str = "test.app";
const HOME: &str = "test.app.home";

fn package(f: &Fixture, version: &str, page: &str) -> PathBuf {
    let source = f.write_source(&APPLICATION.replace("1.0.0", version), version);
    fs::write(source.join("app.html"), page).unwrap();
    fs::write(source.join("prompt.md"), "Find sources").unwrap();
    source
}

fn confirm(view: &PluginUpgradePreview) -> PluginUpgradeRequest {
    PluginUpgradeRequest {
        ticket: view.ticket,
        confirm: view.kind,
        accept_permissions: true,
    }
}

#[tokio::test]
async fn version_comparison_confirmation_and_consistent_staged_assets() {
    let f = Fixture::new();
    f.host.install(&package(&f, "1.0.0", "v1")).await.unwrap();
    let old = f.host.app_page(HOME).unwrap();
    let next = package(&f, "1.1.0", "v2");
    let manifest = fs::read_to_string(next.join(MANIFEST_FILE))
        .unwrap()
        .replace(r#"["agent.run"]"#, r#"["agent.run","storage.private"]"#);
    fs::write(next.join(MANIFEST_FILE), manifest).unwrap();
    let preview = f.host.preview_upgrade(ID, &next).await.unwrap();
    assert_eq!(preview.kind, PluginUpgradeKind::Upgrade);
    assert_eq!(preview.added_permissions, ["storage.private"]);
    let mut request = confirm(&preview);
    request.accept_permissions = false;
    assert!(f.host.upgrade(ID, request).await.is_err());
    assert!(!old.revoked.is_cancelled());
    fs::write(next.join("app.html"), "changed after review").unwrap();
    let report = f.host.upgrade(ID, confirm(&preview)).await.unwrap();
    assert_eq!(report.plugins[0].version, "1.1.0");
    assert_eq!(&*f.host.app_page(HOME).unwrap().html, "v2");
    assert!(old.revoked.is_cancelled());
    assert!(f.host.upgrade(ID, confirm(&preview)).await.is_err());

    let again = f.host.preview_upgrade(ID, &next).await.unwrap();
    assert_eq!(again.kind, PluginUpgradeKind::Reinstall);
    f.host.upgrade(ID, confirm(&again)).await.unwrap();
    assert_eq!(
        &*f.host.app_page(HOME).unwrap().html,
        "changed after review"
    );
    let back = f
        .host
        .preview_upgrade(ID, &package(&f, "1.1.0-rc.2", "pre"))
        .await
        .unwrap();
    assert_eq!(back.kind, PluginUpgradeKind::Downgrade);
    assert_eq!(back.removed_permissions, ["storage.private"]);
    let mut request = confirm(&back);
    request.confirm = PluginUpgradeKind::Upgrade;
    assert!(f.host.upgrade(ID, request).await.is_err());
    assert_eq!(f.host.host_report().plugins[0].version, "1.1.0");
    f.host.upgrade(ID, confirm(&back)).await.unwrap();
    assert_eq!(&*f.host.app_page(HOME).unwrap().html, "pre");
}

#[tokio::test]
async fn bad_review_and_outdated_confirmations_cannot_replace_a_working_page() {
    let f = Fixture::new();
    f.host.install(&package(&f, "1.0.0", "v1")).await.unwrap();
    let root = f.root.path().join(ID);
    let original = f.host.app_page(HOME).unwrap();
    let next = package(&f, "2.0.0", "v2");
    let old = f.host.preview_upgrade(ID, &next).await.unwrap();
    let current = f.host.preview_upgrade(ID, &next).await.unwrap();
    assert!(f.host.upgrade(ID, confirm(&old)).await.is_err());
    fs::remove_file(next.join("app.html")).unwrap();
    assert!(f.host.preview_upgrade(ID, &next).await.is_err());
    assert!(f
        .host
        .preview_upgrade(ID, &f.write_source(BASE, "wrong"))
        .await
        .is_err());
    assert!(f.host.preview_upgrade(ID, &root).await.is_err());
    assert!(!original.revoked.is_cancelled());
    f.host.reload(ID).await.unwrap();
    let error = f.host.upgrade(ID, confirm(&current)).await.unwrap_err();
    assert_eq!(error.detail.as_deref(), Some("plugin_upgrade_stale"));
    assert_eq!(fs::read_to_string(root.join("app.html")).unwrap(), "v1");
}

#[tokio::test]
async fn conflicting_route_rolls_back_disk_page_and_authority() {
    let f = Fixture::new();
    f.host.install(&package(&f, "1.0.0", "v1")).await.unwrap();
    let other = APPLICATION
        .replace("test.app", "example.other")
        .replace("/apps/app", "/apps/other");
    let folder = f.write_source(&other, "other");
    fs::write(folder.join("app.html"), "unrelated").unwrap();
    fs::write(folder.join("prompt.md"), "test").unwrap();
    f.host.install(&folder).await.unwrap();
    let unrelated = f.host.app_page("example.other.home").unwrap();
    let old = f.host.app_page(HOME).unwrap();
    let candidate = package(&f, "2.0.0", "new");
    let manifest = APPLICATION
        .replace("1.0.0", "2.0.0")
        .replace("/apps/app", "/apps/other");
    fs::write(candidate.join(MANIFEST_FILE), manifest).unwrap();
    let preview = f.host.preview_upgrade(ID, &candidate).await.unwrap();
    let err = f.host.upgrade(ID, confirm(&preview)).await.unwrap_err();
    assert_eq!(err.detail.as_deref(), Some("plugin_upgrade_rolled_back"));
    assert!(!unrelated.revoked.is_cancelled());
    assert!(old.revoked.is_cancelled());
    assert_eq!(&*f.host.app_page(HOME).unwrap().html, "v1");
    assert_eq!(
        fs::read_to_string(f.root.path().join(ID).join("app.html")).unwrap(),
        "v1"
    );
    assert_eq!(f.host.report().loaded.len(), 2);
}

#[tokio::test]
async fn disabled_upgrade_preserves_state_and_uninstall_only_clears_when_requested() {
    let f = Fixture::new();
    let source = package(&f, "1.0.0", "old");
    f.host.install(&source).await.unwrap();
    let data = f.root.path().join(ID).join("private.json");
    fs::write(&data, "prefs").unwrap();
    f.host.deactivate(ID).await.unwrap();
    let next = package(&f, "2.0.0", "new");
    let preview = f.host.preview_upgrade(ID, &next).await.unwrap();
    assert!(preview.disabled);
    let report = f.host.upgrade(ID, confirm(&preview)).await.unwrap();
    assert_eq!(report.disabled, [ID]);
    assert!(f.host.app_page(HOME).is_none());
    f.host.activate(ID).await.unwrap();
    assert_eq!(&*f.host.app_page(HOME).unwrap().html, "new");
    assert_eq!(fs::read_to_string(&data).unwrap(), "prefs");
    f.host.uninstall(ID).await.unwrap();
    f.host.install(&source).await.unwrap();
    assert_eq!(fs::read_to_string(&data).unwrap(), "prefs");
    f.host
        .uninstall_with_options(ID, PluginUninstallOptions { delete_data: true })
        .await
        .unwrap();
    f.host.install(&next).await.unwrap();
    assert!(!data.exists());
}

#[tokio::test]
async fn dependency_incompatible_upgrade_does_not_interrupt_tools() {
    let f = Fixture::new();
    f.host.install(&f.write_source(BASE, "base")).await.unwrap();
    f.host
        .install(&f.write_source(DEPENDENT, "dep"))
        .await
        .unwrap();
    let new = f.write_source(&BASE.replace("1.0.0", "2.0.0"), "new");
    let err = f
        .host
        .preview_upgrade("ark.test.base", &new)
        .await
        .unwrap_err();
    assert_eq!(err.detail.as_deref(), Some("plugin_dependency_conflict"));
    assert_eq!(f.tool_names(), vec!["greet", "salute"]);
    let patch = f.write_source(&BASE.replace("1.0.0", "1.0.1"), "patch");
    let preview = f
        .host
        .preview_upgrade("ark.test.base", &patch)
        .await
        .unwrap();
    f.host
        .upgrade("ark.test.base", confirm(&preview))
        .await
        .unwrap();
    assert_eq!(f.tool_names(), vec!["greet", "salute"]);
}

#[tokio::test]
async fn modified_installed_permissions_cannot_bypass_confirmation() {
    let f = Fixture::new();
    f.host.install(&package(&f, "1.0.0", "old")).await.unwrap();
    let next = package(&f, "1.1.0", "new");
    let changed = APPLICATION.replace(r#"["agent.run"]"#, r#"["agent.run","storage.private"]"#);
    fs::write(f.root.path().join(ID).join(MANIFEST_FILE), &changed).unwrap();
    fs::write(next.join(MANIFEST_FILE), changed.replace("1.0.0", "1.1.0")).unwrap();
    let error = f.host.preview_upgrade(ID, &next).await.unwrap_err();
    assert_eq!(error.detail.as_deref(), Some("plugin_upgrade_stale"));
    assert_eq!(&*f.host.app_page(HOME).unwrap().html, "old");
}

#[tokio::test]
async fn disabled_upgrade_still_requires_compatible_dependencies() {
    let f = Fixture::new();
    f.host.install(&f.write_source(BASE, "base")).await.unwrap();
    f.host.deactivate("ark.test.base").await.unwrap();
    let broken = DEPENDENT
        .replace("ark.test.base", "missing.other")
        .replace("ark.test.dependent", "ark.test.base");
    let error = f
        .host
        .preview_upgrade("ark.test.base", &f.write_source(&broken, "bad"))
        .await
        .unwrap_err();
    assert_eq!(error.detail.as_deref(), Some("plugin_dependency_conflict"));
    assert_eq!(f.host.disabled_ids(), ["ark.test.base"]);
}

#[tokio::test]
async fn private_data_conflict_restores_the_previous_registration() {
    let f = Fixture::new();
    f.host.install(&package(&f, "1.0.0", "old")).await.unwrap();
    let private = f.root.path().join(ID).join("prefs.json");
    fs::write(&private, "mine").unwrap();
    let next = package(&f, "1.1.0", "new");
    fs::write(next.join("prefs.json"), "package").unwrap();
    let preview = f.host.preview_upgrade(ID, &next).await.unwrap();
    let error = f.host.upgrade(ID, confirm(&preview)).await.unwrap_err();
    assert_eq!(error.detail.as_deref(), Some("plugin_upgrade_rolled_back"));
    assert_eq!(fs::read_to_string(private).unwrap(), "mine");
    assert_eq!(&*f.host.app_page(HOME).unwrap().html, "old");
}
