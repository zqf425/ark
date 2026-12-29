//! The HTTP app path must work without an external model, a Code session
//! or any hard-coded example plugin. No internet is required for this test.
use super::*;
use reqwest::{Client, StatusCode};
use serde_json::{json, Value};
use std::time::Duration;

#[tokio::test]
async fn app_permissions_task_replay_and_revocation_through_arkd() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source = root.join("source");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("app.html"), "<main>Sample</main>").unwrap();
    std::fs::write(source.join("task.md"), "Summarize the input").unwrap();
    let manifest = json!({
        "id":"example.app", "version":"1.0.0", "kind":"ui_page",
        "capabilities":["ui_page"], "permissions":["agent.run"],
        "ui":{"pages":[{"id":"example.app.page","route":"/apps/sample",
            "title":"Sample","bundle":"app.html"}]},
        "agent":{"actions":[{"id":"summarize","prompt":"task.md"}]}
    });
    std::fs::write(source.join("plugin.json"), manifest.to_string()).unwrap();
    let wiring = build(
        &ServeArgs {
            port: 0,
            data_dir: root.join("data"),
            workspace: root.into(),
            auth_token: None,
        },
        true,
    )
    .await
    .unwrap();
    let server = ark_server::bind(wiring.state.clone(), 0).await.unwrap();
    let base = format!("http://{}/v1/runtime", server.addr());
    let handle = tokio::spawn(server.serve());
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(6))
        .build()
        .unwrap();
    let page = format!("{base}/apps/example.app.page");
    let install = client
        .post(format!("{base}/plugins/install"))
        .json(&json!({"source_path":source}));
    install.send().await.unwrap().error_for_status().unwrap();
    let opened = client.get(&page).send().await.unwrap();
    assert_eq!(opened.headers()["cache-control"], "no-store");
    let view: Value = opened.json().await.unwrap();
    assert_eq!(view["actions"], json!(["summarize"]));
    assert!(view["html"].as_str().unwrap().contains("Sample"));
    let id = &view["instance"];
    let read = client
        .post(format!("{page}/read"))
        .json(&json!({"instance":id,"url":"https://example.org"}));
    assert_eq!(read.send().await.unwrap().status(), StatusCode::BAD_REQUEST);
    let run = |action: &str| {
        client
            .post(format!("{page}/run"))
            .json(&json!({"action":action,"instance":id,"input":{}}))
    };
    assert_eq!(
        run("bash").send().await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    let task: Value = run("summarize").send().await.unwrap().json().await.unwrap();
    let events = format!(
        "{page}/tasks/{}/events?instance={}",
        task["task_id"].as_str().unwrap(),
        id.as_str().unwrap()
    );
    for _ in 0..2 {
        let body = client
            .get(&events)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        // No provider is configured, so a text task must fail explicitly
        // rather than reporting an echo or touching any project history.
        assert!(body.contains(r#""phase":"failed""#), "{body}");
    }
    assert!(wiring.state.store.list_threads().await.unwrap().is_empty());
    client
        .post(format!("{base}/plugins/example.app/reload"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        run("summarize").send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    wiring.state.request_shutdown("app-smoke-test");
    handle.await.unwrap().unwrap();
}
