use super::*;
use serde_json::{json, Value};

fn sample() -> Value {
    json!({
        "schema_version": 1,
        "revision": "b".repeat(40),
        "plugins": [{
            "id":"dev.demo", "name":"Demo","version":"1.1.0","author":"ark",
            "description":"Sample app","category":"Test","tags":["one"],
            "directory":"plugins/example","readme":"README.md","package":"package.zip",
            "screenshots":["screenshots/home.png"], "icon":"icon.png",
            "sha256":"a".repeat(64),"min_ark_version":"0.4.8","permissions":["agent.run"]
        }]
    })
}

#[test]
fn rejects_external_or_ambiguous_file_names_and_duplicate_ids() {
    for (field, bad) in [
        ("directory", json!("plugins/../data")),
        ("id", json!("../../private")),
        ("package", json!("https://example.org/file.zip")),
        ("sha256", json!("abc")),
        ("version", json!("invalid")),
        ("icon", json!("icon.svg")),
        ("screenshots", json!(["screenshots/../x.png"])),
        ("readme", json!("../README.md")),
    ] {
        let mut data = sample();
        data["plugins"][0][field] = bad;
        assert!(index::parse(&data.to_string()).is_err(), "{field}");
    }
    let mut duplicate = sample();
    let other = duplicate["plugins"][0].clone();
    duplicate["plugins"].as_array_mut().unwrap().push(other);
    assert!(index::parse(&duplicate.to_string()).is_err());
}

#[test]
fn pins_files_and_checks_archive_digest_even_on_disk() {
    assert!(valid_revision(&"1".repeat(40)));
    assert!(!valid_revision("main"));
    let entry = index::parse(&sample().to_string()).unwrap().1.remove(0);
    assert!(check_file(&entry, "package.zip", b"untrusted").is_err());
    assert!(check_file(&entry, "README.md", b"# demo").is_ok());
    assert!(check_file(&entry, "icon.png", b"<svg></svg>").is_err());
    assert!(check_file(&entry, "screenshots/other.png", b"png").is_err());
}

#[tokio::test]
async fn cached_index_requires_a_valid_binding_and_expires_after_six_hours() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let mut view = Snapshot {
        revision: "b".repeat(40),
        fetched_at: Utc::now(),
        data: sample().to_string(),
        entries: vec![],
    };
    assert!(!view.stale());
    view.fetched_at -= chrono::Duration::hours(6);
    cache::save_index(root.clone(), Arc::new(view.clone())).await;
    assert!(cache::load(root.clone()).await.unwrap().stale());
    view.revision = "c".repeat(40);
    cache::save_index(root.clone(), Arc::new(view)).await;
    assert!(cache::load(root.clone()).await.is_none());
    std::fs::write(root.join("catalog.json"), b"{").unwrap();
    assert!(cache::load(root).await.is_none());
}

#[tokio::test]
async fn valid_disk_cache_is_available_during_refresh_and_status_is_local() {
    use super::super::install_tests::Fixture;
    let f = Fixture::new();
    let root = tempfile::tempdir().unwrap();
    let host = f
        .host
        .with_plugin_center(root.path().into(), "0.4.7")
        .unwrap();
    let rev = "b".repeat(40);
    let cache = Snapshot {
        revision: rev.clone(),
        fetched_at: Utc::now(),
        data: sample().to_string(),
        entries: vec![],
    };
    cache::save_index(root.path().into(), Arc::new(cache)).await;
    let view = host.catalog(false).await.unwrap();
    assert_eq!(view.revision, rev);
    assert!(!view.plugins[0].compatible);
    let _guard = host.market().unwrap().refresh.lock().await;
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        host.entry("dev.demo", &rev),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(result.name, "Demo");
    assert_eq!(
        host.entry("dev.demo", "main")
            .await
            .unwrap_err()
            .detail
            .as_deref(),
        Some("plugin_center_stale")
    );
    assert!(host
        .file("dev.demo", &rev, CenterFile::Image("README.md".into()))
        .await
        .is_err());
    assert!(host
        .file("dev.demo", &rev, CenterFile::Changelog)
        .await
        .is_err());
}
