use super::super::install_copy::copy_into_root;
use super::*;
use tempfile::TempDir;

const ID: &str = "ark.test.swap";

struct Fixture {
    _sandbox: TempDir,
    root: PathBuf,
    package: PathBuf,
    live: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let sandbox = tempfile::tempdir().unwrap();
        let root = sandbox.path().join("plugins");
        let package = sandbox.path().join("source");
        let live = root.join(ID);
        fs::create_dir(&root).unwrap();
        fs::create_dir(&package).unwrap();
        let fixture = Self {
            _sandbox: sandbox,
            root,
            package,
            live,
        };
        fixture.version("1.0.0");
        fixture
    }

    fn version(&self, version: &str) {
        let declaration = serde_json::json!({"id":ID,"version":version,"kind":"ui_page"});
        fs::write(self.package.join("plugin.json"), declaration.to_string()).unwrap();
    }

    fn install(&self) {
        publish(&self.root, ID, &self.package, false)
            .unwrap()
            .commit()
            .unwrap();
    }

    fn replace(&self) -> Swap {
        publish(&self.root, ID, &self.package, true).unwrap()
    }

    fn active(&self) -> String {
        read_one(&self.live).unwrap().declarations.version
    }
}

#[test]
fn replacement_prunes_old_assets_keeps_private_files_and_controls() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.package.join("assets")).unwrap();
    fs::write(fixture.package.join("assets/old.txt"), "obsolete").unwrap();
    fixture.install();
    let live = &fixture.live;
    fs::create_dir(live.join("memories")).unwrap();
    let retained = [
        ".disabled",
        "provision-state.json",
        "memories.index",
        "memories/mem_1.json",
        "preference.txt",
        "assets/custom.txt",
    ];
    for name in retained {
        fs::write(live.join(name), name).unwrap();
    }
    fs::remove_dir_all(fixture.package.join("assets")).unwrap();
    fixture.version("2.0.0");
    let preview = fixture.root.join(".ark-previews").join("verified");
    let source = copy_into_root(&fixture.package, &preview, ID).unwrap();
    publish(&fixture.root, ID, &source, true)
        .unwrap()
        .commit()
        .unwrap();
    assert!(recover(&fixture.root).unwrap().is_empty());
    assert_eq!(fixture.active(), "2.0.0");
    assert!(!live.join("assets/old.txt").exists());
    for name in retained {
        assert_eq!(fs::read_to_string(live.join(name)).unwrap(), name);
    }
}

#[test]
fn interrupted_install_upgrade_and_commit_are_recoverable() {
    let f = Fixture::new();
    let first = publish(&f.root, ID, &f.package, false).unwrap();
    std::mem::forget(first);
    assert!(recover(&f.root).unwrap().is_empty());
    assert!(!f.live.exists());
    f.install();
    f.version("2.0.0");
    let next = f.replace();
    assert_eq!(f.active(), "2.0.0");
    std::mem::forget(next);
    assert!(recover(&f.root).unwrap().is_empty());
    assert!(recover(&f.root).unwrap().is_empty());
    assert_eq!(f.active(), "1.0.0");
    f.replace().rollback().unwrap();
    drop(f.replace());
    assert_eq!(f.active(), "1.0.0");
    let published = f.replace();
    let slot = f.root.join(".ark-packages").join(ID);
    fs::rename(slot.join("pending"), slot.join("committed")).unwrap();
    std::mem::forget(published);
    assert!(recover(&f.root).unwrap().is_empty());
    assert_eq!(f.active(), "2.0.0");
}

#[test]
fn recovery_restores_between_live_renames_and_finishes_an_archived_uninstall() {
    let f = Fixture::new();
    f.install();
    fs::write(f.live.join("private"), "keep").unwrap();
    let slot = Slot::new(&f.root, ID).unwrap();
    f.version("2.0.0");
    slot.prepare(true, |stage| {
        slot.stage_package(stage, &f.package, ID, true)
    })
    .unwrap();
    transfer(&f.live, &slot.journal.join("pending/old")).unwrap();
    assert!(recover(&f.root).unwrap().is_empty());
    assert_eq!(f.active(), "1.0.0");
    slot.prepare(true, |stage| {
        fs::create_dir(stage.join("keep"))?;
        fs::copy(f.live.join("private"), stage.join("keep/private"))?;
        Ok(())
    })
    .unwrap();
    let mut swap = Swap::begin(slot, true, false).unwrap();
    swap.decide().unwrap();
    drop(swap);
    assert!(recover(&f.root).unwrap().is_empty());
    assert!(!f.live.exists());
    f.install();
    assert_eq!(fs::read_to_string(f.live.join("private")).unwrap(), "keep");
    assert_eq!(f.active(), "2.0.0");
}

#[test]
fn commit_and_rollback_do_not_discard_an_unrelated_directory() {
    let f = Fixture::new();
    f.install();
    f.version("2.0.0");
    let swap = f.replace();
    let moved = f.root.join("external");
    fs::rename(&f.live, &moved).unwrap();
    fs::create_dir(&f.live).unwrap();
    fs::write(f.live.join("different"), "unrelated").unwrap();
    assert_eq!(
        swap.commit().unwrap_err().detail.as_deref(),
        Some("plugin_recovery_failed")
    );
    assert_eq!(
        recover(&f.root).unwrap()[ID].detail.as_deref(),
        Some("plugin_recovery_failed")
    );
    assert_eq!(
        fs::read_to_string(f.live.join("different")).unwrap(),
        "unrelated"
    );
    fs::rename(&f.live, f.root.join("other")).unwrap();
    fs::rename(&moved, &f.live).unwrap();
    assert!(recover(&f.root).unwrap().is_empty());
    assert_eq!(f.active(), "1.0.0");
}

#[test]
fn commit_failure_puts_the_original_back() {
    let f = Fixture::new();
    f.install();
    f.version("2.0.0");
    let next = f.replace();
    let occupied = f.root.join(".ark-packages").join(ID).join("committed");
    fs::write(&occupied, "occupied").unwrap();
    assert!(next.commit().is_err());
    assert_eq!(f.active(), "1.0.0");
    assert_eq!(fs::read_to_string(occupied).unwrap(), "occupied");
}

#[test]
fn uninstall_retention_survives_cancelled_reinstall_without_restoring_consent() {
    let f = Fixture::new();
    f.install();
    for key in [
        "memories.index",
        "private.txt",
        ".disabled",
        "provision-state.json",
    ] {
        fs::write(f.live.join(key), key).unwrap();
    }
    uninstall(&f.root, ID, false).unwrap();
    assert!(!f.live.exists());
    let next = publish(&f.root, ID, &f.package, false).unwrap();
    std::mem::forget(next);
    assert!(recover(&f.root).unwrap().is_empty());
    assert!(!f.live.exists());
    f.install();
    assert!(f.live.join("memories.index").is_file());
    assert!(f.live.join("private.txt").is_file());
    assert!(!f.live.join(".disabled").exists());
    assert!(!f.live.join("provision-state.json").exists());
    uninstall(&f.root, ID, true).unwrap();
    f.install();
    assert!(!f.live.join("memories.index").exists());
    assert!(!f.live.join("private.txt").exists());
}

#[test]
fn legacy_copy_preserves_unknown_data_and_rejects_overwrite() {
    let f = Fixture::new();
    copy_into_root(&f.package, &f.root, ID).unwrap();
    fs::create_dir(f.live.join("ui")).unwrap();
    fs::write(f.live.join("ui/old.html"), "old layout").unwrap();
    fs::write(f.live.join("unknown"), "private").unwrap();
    f.version("2.0.0");
    fs::write(f.package.join("unknown"), "untrusted").unwrap();
    assert!(publish(&f.root, ID, &f.package, true).is_err());
    assert_eq!(f.active(), "1.0.0");
    fs::write(f.package.join("unknown"), "private").unwrap();
    f.replace().commit().unwrap();
    assert_eq!(
        fs::read_to_string(f.live.join("ui/old.html")).unwrap(),
        "old layout"
    );
    fs::remove_file(f.package.join("unknown")).unwrap();
    f.replace().commit().unwrap();
    assert_eq!(
        fs::read_to_string(f.live.join("unknown")).unwrap(),
        "private"
    );
}

#[test]
fn legacy_ownership_covers_declared_files_but_not_their_siblings() {
    let f = Fixture::new();
    let old = serde_json::json!({
        "id":ID, "version":"1.0.0", "kind":"ui_page", "capabilities":["ui_page"],
        "permissions":["agent.run"],
        "ui":{"pages":[{"id":"ark.test.swap.home","route":"/apps/test","title":"Test",
            "bundle":"./ui/old.html"}]},
        "agent":{"actions":[{"id":"run","prompt":"prompts/old.md"}]},
        "tools":[{"name":"message","action":{"kind":"static","content":"ui/prefs.json"}}]
    });
    fs::write(f.package.join(MANIFEST_FILE), old.to_string()).unwrap();
    copy_into_root(&f.package, &f.root, ID).unwrap();
    for dir in ["ui", "prompts"] {
        fs::create_dir(f.live.join(dir)).unwrap();
    }
    for file in [
        "ui/old.html",
        "ui/prefs.json",
        "prompts/old.md",
        "prompts/custom.md",
    ] {
        fs::write(f.live.join(file), file).unwrap();
    }
    f.version("2.0.0");
    fs::create_dir(f.package.join("ui")).unwrap();
    fs::write(f.package.join("ui/prefs.json"), "replacement").unwrap();
    assert_eq!(
        publish(&f.root, ID, &f.package, true)
            .unwrap_err()
            .detail
            .as_deref(),
        Some("plugin_private_data_conflict")
    );
    assert_eq!(f.active(), "1.0.0");
    fs::remove_file(f.package.join("ui/prefs.json")).unwrap();
    f.replace().commit().unwrap();
    assert!(!f.live.join("ui/old.html").exists());
    assert!(!f.live.join("prompts/old.md").exists());
    for file in ["ui/prefs.json", "prompts/custom.md"] {
        assert_eq!(fs::read_to_string(f.live.join(file)).unwrap(), file);
    }
}

#[test]
fn reserved_paths_id_mismatch_and_unbounded_copy_never_replace_live() {
    let f = Fixture::new();
    f.install();
    for name in [
        "memories",
        "MEMORIES.INDEX",
        "provision-state.json",
        ".disabled",
        INVENTORY,
    ] {
        fs::write(f.package.join(name), "bad").unwrap();
        assert!(publish(&f.root, ID, &f.package, true).is_err());
        fs::remove_file(f.package.join(name)).unwrap();
    }
    assert!(publish(&f.root, "other", &f.package, false).is_err());
    assert!(publish(&f.root, "../bad", &f.package, false).is_err());
    assert!(publish(&f.root, ID, &f.package, false).is_err());
    assert!(copy_into_root(&f.root, &f.root.join("inside"), ID).is_err());
    let huge = File::create(f.package.join("huge")).unwrap();
    huge.set_len(128 * 1024 * 1024 + 1).unwrap();
    assert!(publish(&f.root, ID, &f.package, true).is_err());
    assert_eq!(f.active(), "1.0.0");
}

#[cfg(unix)]
#[test]
fn links_in_packages_or_in_the_journal_are_never_followed() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    symlink(&f.root, f.package.join("escape")).unwrap();
    assert!(publish(&f.root, ID, &f.package, false).is_err());
    fs::remove_file(f.package.join("escape")).unwrap();
    let journal = f.root.join(".ark-packages").join(ID);
    fs::create_dir_all(&journal).unwrap();
    symlink(&f.package, journal.join("pending")).unwrap();
    assert!(recover(&f.root).unwrap().contains_key(ID));
    assert!(f.package.join("plugin.json").exists());
}
