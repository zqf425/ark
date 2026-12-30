use super::*;
use ark_contract::PluginAppReadRequest;

fn app() -> AppPage {
    AppPage {
        code: None,
        plugin_id: "test.app".into(),
        html: "<p>v1</p>".into(),
        permissions: vec!["agent.run".into()],
        actions: BTreeMap::new(),
        revoked: CancelToken::new(),
    }
}

#[tokio::test]
async fn instances_are_page_bound_and_end_on_close_or_unload() {
    let sessions = AppSessions::default();
    let page = app();
    let a = sessions.open("a".into(), page.clone()).unwrap().instance;
    let b = sessions.open("b".into(), page.clone()).unwrap().instance;
    assert!(sessions.get("a", b).is_err());
    let instance = sessions.get("a", a).unwrap();
    assert!(instance.require("network.readPublicSources").is_err());
    sessions.close("a", b);
    assert!(sessions.get("b", b).is_ok());
    sessions.close("a", a);
    assert!(sessions.get("a", a).is_err());
    tokio::time::timeout(Duration::from_secs(1), instance.ended())
        .await
        .unwrap();
    page.revoked.cancel();
    assert!(sessions.get("b", b).is_err());
    assert!(sessions.open("a".into(), page).is_err());
}

#[test]
fn task_cancellation_survives_reconnect_and_late_failures() {
    let id = RunId::new();
    let task = Task {
        id,
        cancel: CancelToken::new(),
        updates: watch::channel(PluginAppTask {
            task_id: id,
            phase: "thinking".into(),
            sources: vec![],
            text: None,
            error: None,
        })
        .0,
    };
    task.cancel();
    task.finish("failed", Some("late".into()));
    assert!(task.cancel.is_cancelled());
    let current = task.subscribe();
    assert_eq!(current.borrow().phase, "cancelled");
    assert!(current.borrow().error.is_none());
}

#[test]
fn references_do_not_cross_instances_or_reveal_paths() {
    let mut active = Active::default();
    let secret = "https://example.org/list?token=secret";
    let record = active.issue(secret, "List?token=secret").unwrap();
    assert!(!serde_json::to_string(&record).unwrap().contains("secret"));
    let request = || PluginAppReadRequest {
        instance: RunId::new(),
        source_ref: Some(record.source_ref),
        url: None,
    };
    assert!(Active::default().resolve(request()).is_err());
    assert_eq!(active.resolve(request()).unwrap(), secret);
    let mut ambiguous = request();
    ambiguous.url = Some(secret.into());
    assert!(active.resolve(ambiguous).is_err());
    for _ in 1..40 {
        assert!(active.resolve(request()).is_ok());
    }
    assert!(active.resolve(request()).is_err());
    assert!(active.issue("http://example.org", "bad").is_none());
}

#[test]
fn anchors_must_be_real_https_links_and_are_deduplicated() {
    let links = sources::hyperlinks(
        "https://example.org/index",
        r#"
        <a href="/list.txt?region=us&amp;lang=en">Download</a>
        <a href="/list.txt?region=us&amp;lang=en#copy">Again</a>
        <a href="javascript:void(0)">No</a><a href="http://test.invalid">Skip</a>
    "#,
    );
    assert_eq!(links.len(), 1);
    assert_eq!(
        links[0].as_str(),
        "https://example.org/list.txt?region=us&lang=en"
    );
}

#[test]
fn public_text_links_take_priority_over_navigation_without_importing_script_urls() {
    let nav = "<a href='/other'>More</a>".repeat(400);
    let html = format!(
        "{nav}<code>https://example.org/data.txt</code>
        <pre>https://example.org/list.yaml\nhttps://example.org/data.txt</pre>
        <script>https://example.org/hidden</script><p>https://example.org/skip?token=secret</p>"
    );
    let result = sources::hyperlinks("https://example.org/", &html);
    let paths: Vec<_> = result.iter().map(|u| u.path()).collect();
    assert_eq!(paths, ["/data.txt", "/list.yaml", "/other"]);
}

#[test]
fn cancelling_reads_retires_inflight_requests_and_source_grants() {
    let mut active = Active::default();
    let running = active.read_cancel.clone();
    active.issue("https://example.org/", "home").unwrap();
    active.reset_sources();
    assert!(running.is_cancelled());
    assert!(!active.read_cancel.is_cancelled());
    assert!(active.sources.is_empty());
}
