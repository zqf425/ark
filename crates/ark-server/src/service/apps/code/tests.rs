use super::*;
use tempfile::tempdir;

#[test]
fn code_paths_are_exact_portable_and_protected() {
    for bad in [
        "",
        "../secret",
        "a/../b",
        ".git/config",
        "a/.env",
        "a\\b",
        "test:ads",
        "AUX.txt",
        "foo.",
        "/path",
        "apps/*",
        "a//b",
        "id_rsa",
        "temp/.ci/a",
    ] {
        assert!(files::check_name(bad).is_err(), "{bad}");
    }
    assert!(files::check_name("src/合法文件.rs").is_ok());
}

#[test]
fn stale_workspace_and_oversized_input_are_not_accepted() {
    let dir = tempdir().unwrap();
    let root = &dir.path().canonicalize().unwrap();
    std::fs::write(root.join("code.rs"), "old").unwrap();
    let snapshot = files::capture(root, &["code.rs".into(), "another.rs".into()]).unwrap();
    std::fs::write(root.join("code.rs"), "user change").unwrap();
    assert!(files::compare(root, &snapshot).is_err());
    assert!(valid_text(Some(" ".into()), 4).is_err());
    assert!(valid_text(Some("hello".into()), 4).is_err());
    assert!(valid_text(Some("hello".into()), 5).is_ok());
}

#[test]
fn malformed_plans_cannot_unlock_implementation() {
    let ok =
        r#"{"design":"ok","tasks":[{"id":"T1","title":"a","paths":["a.js"],"depends_on":[]}]}"#;
    assert!(workflow::plan(ok).is_ok());
    for text in [
        ok.replace("a.js", "../a"),
        ok.replace("[]", r#"["T1"]"#),
        ok.replace("a.js", ".git/hooks/post-commit"),
        ok.replace("T1", "../T2"),
        ok.replace("a.js", "AUX"),
        ok.replace("a.js", "*.js"),
    ] {
        assert!(workflow::plan(&text).is_err(), "{text}");
    }
}

fn fixture(root: &Path) -> (Run, AppCode) {
    let code = AppCode {
        version: "1.0.0".into(),
        digest: "release".into(),
        run_directory: ".task/runs".into(),
        max_fixes: 3,
        skill: "test".into(),
        roles: BTreeMap::new(),
    };
    let run = Run::new(
        Intake {
            workspace: root.canonicalize().unwrap(),
            text: "rename".into(),
            ticket: "TEST".into(),
            command: "echo test".into(),
        },
        "example.test".into(),
        &code,
        ark_common::ThreadId::new(),
    );
    run.export().unwrap();
    (run, code)
}

fn decision(run: &Run, action: &str) -> CodeRunRequest {
    serde_json::from_value(serde_json::json!({
        "action":action,"id":run.detail.summary.id,"revision":run.detail.summary.revision,"instance":RunId::new()
    })).unwrap()
}

fn approve_plan(run: &mut Run, code: &AppCode) {
    run.accept("spec".into()).unwrap();
    run.export().unwrap();
    run.decide(decision(run, "approve"), code).unwrap();
    run.accept("analysis".into()).unwrap();
    run.accept(r#"{"design":"plan","tasks":[{"id":"T1","title":"edit","paths":["app.txt"],"depends_on":[]}]}"#.into()).unwrap();
    run.export().unwrap();
    run.decide(decision(run, "approve"), code).unwrap();
}

#[test]
fn revisions_and_manual_edits_never_approve_a_different_document() {
    let dir = tempdir().unwrap();
    let (mut run, code) = fixture(dir.path());
    run.accept("spec".into()).unwrap();
    let req = decision(&run, "approve");
    run.persist(&dir.path().join("state")).unwrap();
    assert!(run.decide(req, &code).is_err());
    // The mirror was missing at recovery. The host recreates it from its own record.
    run.check_inputs().unwrap();
    let spec = run.mirror_path("spec.md").unwrap();
    std::fs::write(&spec, "tampered").unwrap();
    assert!(run.decide(decision(&run, "approve"), &code).is_err());
    assert_eq!(std::fs::read_to_string(spec).unwrap(), "tampered");
}

#[test]
fn upgrade_requires_consent_and_restarts_from_spec() {
    let dir = tempdir().unwrap();
    let (mut run, mut code) = fixture(dir.path());
    approve_plan(&mut run, &code);
    run.detail.summary.status = "paused".into();
    code.digest = "new".into();
    assert!(run.decide(decision(&run, "approve"), &code).is_err());
    run.decide(decision(&run, "resume"), &code).unwrap();
    assert_eq!(run.detail.summary.stage, "spec");
    assert_eq!(run.spec_revision, None);
    assert_eq!(run.design_revision, None);
    assert!(run.tasks.is_empty());
    assert!(!run.detail.documents.contains_key("design.md"));
}

#[test]
fn a_pending_batch_is_reconciled_without_overwriting_intervening_edits() {
    let dir = tempdir().unwrap();
    let (mut run, code) = fixture(dir.path());
    approve_plan(&mut run, &code);
    let proposal =
        r#"{"status":"DONE","report":"changed","changes":[{"path":"app.txt","content":"new"}]}"#;
    assert!(run
        .accept(proposal.replace("app.txt", "unapproved.txt"))
        .is_err());
    assert!(run.pending.is_empty());
    run.accept(proposal.into()).unwrap();
    assert!(files::apply(&mut run, || Err(ArkError::conflict("revoked"))).is_err());
    let path = dir.path().join("app.txt");
    assert!(!path.exists());
    std::fs::write(&path, "user").unwrap();
    assert!(files::apply(&mut run, || Ok(())).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "user");
    std::fs::write(&path, "new").unwrap();
    files::apply(&mut run, || Ok(())).unwrap();
    assert_eq!(run.detail.summary.stage, "verify");
    assert!(files::changes(&run.original, &run.expected).contains("+new"));
}

#[test]
fn interrupted_test_cannot_be_replayed_by_normal_resume() {
    let dir = tempdir().unwrap();
    let (mut run, code) = fixture(dir.path());
    approve_plan(&mut run, &code);
    run.go("verify", "running");
    run.test_started = Some(8);
    run.persist(dir.path()).unwrap();
    let mut run = Run::read(dir.path(), run.detail.summary.id).unwrap();
    let book = Book::default();
    let d = book
        .reply("example.test", &code, Some(run.clone()))
        .detail
        .unwrap();
    assert_eq!(d.summary.status, "paused");
    assert_eq!(d.error.as_deref(), Some("test outcome unknown"));
    run.detail.summary = d.summary;
    assert!(run.decide(decision(&run, "resume"), &code).is_err());
    run.decide(decision(&run, "retry_test"), &code).unwrap();
    assert_eq!(run.detail.summary.status, "running");
    assert!(run.test_started.is_none());
}

#[tokio::test]
async fn real_verification_is_independent_and_failed_checks_override_agent_success() {
    let dir = tempdir().unwrap();
    let (mut run, code) = fixture(dir.path());
    approve_plan(&mut run, &code);
    let proposal =
        r#"{"status":"DONE","report":"ok","changes":[{"path":"app.txt","content":"text"}]}"#;
    let review = r#"{"specCompliant":true,"p0":0,"p1":0,"p2":0,"p3":0,"report":"ok"}"#;
    run.accept(proposal.into()).unwrap();
    files::apply(&mut run, || Ok(())).unwrap();
    run.detail.test_command = "exit 7".into();
    let (ok, log) = verify::test(&run).await.unwrap();
    assert!(!ok);
    run.verified(ok, log).unwrap();
    run.accept(review.into()).unwrap();
    assert_eq!(run.detail.summary.stage, "fix");
    assert_eq!(run.detail.summary.task_index, 0);
    run.accept(proposal.into()).unwrap();
    files::apply(&mut run, || Ok(())).unwrap();
    run.detail.test_command = "echo success".into();
    let (ok, log) = verify::test(&run).await.unwrap();
    assert!(ok && log.contains("success"));
    run.verified(ok, log).unwrap();
    run.accept(review.into()).unwrap();
    assert_eq!(run.detail.summary.status, "completed");
}

#[test]
fn three_failed_repairs_stop_and_cannot_be_resumed() {
    let dir = tempdir().unwrap();
    let (mut run, code) = fixture(dir.path());
    approve_plan(&mut run, &code);
    for attempt in 0..=3 {
        run.go("review", "running");
        run.accept(r#"{"specCompliant":true,"p0":0,"p1":1,"p2":0,"p3":0,"report":"bug"}"#.into())
            .unwrap();
        assert_eq!(run.detail.summary.fixes, (attempt + 1).min(3));
    }
    assert_eq!(run.detail.summary.status, "blocked");
    assert!(run.decide(decision(&run, "resume"), &code).is_err());
}

#[test]
fn interrupted_export_only_replaces_a_known_prior_spec() {
    let dir = tempdir().unwrap();
    let (mut run, _) = fixture(dir.path());
    run.accept("old".into()).unwrap();
    run.export().unwrap();
    run.accept("new".into()).unwrap();
    let file = run.mirror_path("spec.md").unwrap();
    let marker = run.export_marker(dir.path());
    ark_common::write_json_file(&marker, &run.detail.summary.revision).unwrap();
    run.persist(dir.path()).unwrap();
    std::fs::write(&file, "manual").unwrap();
    assert!(run.reconcile_export(dir.path()).is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "manual");
    std::fs::write(&file, "old").unwrap();
    run.reconcile_export(dir.path()).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
    assert!(!marker.exists());
}
