use super::*;
use ark_contract::{
    PluginCenterAction as Action, PluginCenterConfirm, PluginCenterEntry, PluginUpgradeKind,
    PluginUpgradeRequest,
};
use ark_ports::PluginHostService;
use std::io::{Cursor, Write};
use zip::{write::SimpleFileOptions, ZipWriter};

const ID: &str = "test.app";

fn package(manifest: &str) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, body) in [
        ("plugin.json", manifest),
        ("app.html", "<main>center page</main>"),
        ("prompt.md", "Find public sources"),
    ] {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn entry() -> PluginCenterEntry {
    serde_json::from_value(serde_json::json!({
        "id": ID, "name":"Example", "author":"test", "version":"1.0.0",
        "description":"Sample", "category":"sample", "min_ark_version":"0.0.1",
        "sha256":"0".repeat(64), "directory": ID, "tags": [], "permissions":["agent.run"],
        "screenshots":[], "has_changelog":false, "disabled":false, "compatible":true,
        "update_available":false
    }))
    .unwrap()
}

#[tokio::test]
async fn center_install_requires_real_grants_and_rejects_replays_and_local_tickets() {
    let f = Fixture::new();
    let host = &f.host;
    let preview = host
        .preview_center(entry(), "rev".into(), package(APPLICATION))
        .await
        .unwrap();
    assert_eq!(preview.kind, Action::Install);
    assert!(preview.current_version.is_none());
    assert!(preview
        .added_permissions
        .iter()
        .any(|s| s == "agent.tool:discover:web_search"));
    assert!(preview
        .added_permissions
        .iter()
        .any(|s| s == "capability:ui_page"));
    let mut request = PluginCenterConfirm {
        ticket: preview.ticket,
        confirm: Action::Install,
        accept_permissions: false,
    };
    assert!(host.confirm_center(ID, request.clone()).await.is_err());
    assert!(!f.root.path().join(ID).exists());
    request.accept_permissions = true;
    host.confirm_center(ID, request.clone()).await.unwrap();
    assert!(host.confirm_center(ID, request).await.is_err());
    let page = || host.app_page("test.app.home").unwrap();
    assert_eq!(&*page().html, "<main>center page</main>");
    let old = page();
    let source = f.write_source(APPLICATION, "local");
    std::fs::write(source.join("app.html"), "local").unwrap();
    std::fs::write(source.join("prompt.md"), "check").unwrap();
    let local = host.preview_upgrade(ID, &source).await.unwrap();
    assert!(host
        .confirm_center(
            ID,
            PluginCenterConfirm {
                ticket: local.ticket,
                confirm: Action::Reinstall,
                accept_permissions: true
            }
        )
        .await
        .is_err());
    let center = host
        .preview_center(entry(), "rev".into(), package(APPLICATION))
        .await
        .unwrap();
    assert_eq!(center.kind, Action::Reinstall);
    for ticket in [local.ticket, center.ticket] {
        assert!(host
            .upgrade(
                ID,
                PluginUpgradeRequest {
                    ticket,
                    confirm: PluginUpgradeKind::Reinstall,
                    accept_permissions: true
                }
            )
            .await
            .is_err());
    }
    assert!(!old.revoked.is_cancelled());
    host.confirm_center(
        ID,
        PluginCenterConfirm {
            ticket: center.ticket,
            confirm: Action::Reinstall,
            accept_permissions: false,
        },
    )
    .await
    .unwrap();
    assert!(old.revoked.is_cancelled());
}

#[tokio::test]
async fn center_checks_identity_grants_resource_declarations_and_compatibility() {
    let f = Fixture::new();
    for (original, changed) in [
        ("test.app", "another.id"),
        ("1.0.0", "2.0.0"),
        ("agent.run", "files.export"),
        ("app.html", "absent.html"),
        ("ui_page\"", "tool\""),
    ] {
        let raw = package(&APPLICATION.replace(original, changed));
        assert!(
            f.host.check_center_package(entry(), raw).await.is_err(),
            "{changed}"
        );
    }
    let mut incompatible = entry();
    incompatible.compatible = false;
    let raw = package(APPLICATION);
    let checked = f
        .host
        .check_center_package(incompatible.clone(), raw.clone())
        .await
        .unwrap();
    assert_eq!(checked, raw);
    assert!(f
        .host
        .preview_center(incompatible, "rev".into(), raw)
        .await
        .is_err());
    assert!(!f.root.path().join(ID).exists());
}

async fn install(f: &Fixture) {
    let preview = f
        .host
        .preview_center(entry(), "rev".into(), package(APPLICATION))
        .await
        .unwrap();
    f.host
        .confirm_center(
            ID,
            PluginCenterConfirm {
                ticket: preview.ticket,
                confirm: preview.kind,
                accept_permissions: true,
            },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn center_upgrade_preserves_disabled_state_and_rejects_stale_grants() {
    let f = Fixture::new();
    install(&f).await;
    let next = APPLICATION
        .replace("1.0.0", "2.0.0")
        .replace(r#"["agent.run"]"#, r#"["agent.run","storage.private"]"#);
    let mut catalog = entry();
    catalog.version = "2.0.0".into();
    catalog.permissions.push("storage.private".into());
    let preview = || {
        f.host
            .preview_center(catalog.clone(), "rev".into(), package(&next))
    };
    let first = preview().await.unwrap();
    assert_eq!(first.kind, Action::Upgrade);
    assert_eq!(first.added_permissions, ["storage.private"]);
    let mut confirm = PluginCenterConfirm {
        ticket: first.ticket,
        confirm: first.kind,
        accept_permissions: false,
    };
    assert!(f.host.confirm_center(ID, confirm.clone()).await.is_err());
    f.host.deactivate(ID).await.unwrap();
    confirm.accept_permissions = true;
    assert!(f.host.confirm_center(ID, confirm.clone()).await.is_err());
    let disabled = preview().await.unwrap();
    assert!(disabled.disabled);
    confirm.ticket = disabled.ticket;
    f.host.confirm_center(ID, confirm).await.unwrap();
    assert!(f.host.app_page("test.app.home").is_none());
    f.host.activate(ID).await.unwrap();
    let down = f
        .host
        .preview_center(entry(), "rev".into(), package(APPLICATION))
        .await
        .unwrap();
    assert_eq!(down.kind, Action::Downgrade);
    assert_eq!(down.current_version.as_deref(), Some("2.0.0"));
    assert_eq!(down.removed_permissions, ["storage.private"]);
    f.host
        .confirm_center(
            ID,
            PluginCenterConfirm {
                ticket: down.ticket,
                confirm: down.kind,
                accept_permissions: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(f.host.host_report().plugins[0].version, "1.0.0");
}

#[tokio::test]
async fn center_missing_dependency_blocks_install_and_is_rechecked_at_confirmation() {
    let f = Fixture::new();
    let app = APPLICATION.replacen('{', r#"{"requires":{"ark.test.base":"^1"},"#, 1);
    let preview = || f.host.preview_center(entry(), "rev".into(), package(&app));
    assert!(preview().await.is_err());
    f.host.install(&f.write_source(BASE, "base")).await.unwrap();
    let pending = preview().await.unwrap();
    f.host.uninstall("ark.test.base").await.unwrap();
    let confirm = PluginCenterConfirm {
        ticket: pending.ticket,
        confirm: pending.kind,
        accept_permissions: true,
    };
    assert!(f.host.confirm_center(ID, confirm).await.is_err());
    assert!(!f.root.path().join(ID).exists());
}
