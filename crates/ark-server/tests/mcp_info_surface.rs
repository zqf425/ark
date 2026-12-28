//! MCP discovery surface: the document answers honestly, and every tool it
//! advertises really exists on the router.
//!
//! The consistency probe is the load-bearing half (the acceptance section of
//! requirements/mcp-server-surface.md): the catalog and the route table live in different files, so the test
//! walks every advertised `method+path` against the real router. A route-level
//! miss is Axum's bare 404 or a 405 for a mismatched verb. Handlers may
//! return a structured JSON 404 when the dummy resource does not exist.

use std::sync::Arc;

use ark_common::Result;
use ark_config::{ConfigStore, RuntimeConfig};
use ark_obs::UsageRecorder;
use ark_ports::ToolRegistryPort;
use ark_server::{router, service::mcp_info, AppState, TurnEnd, TurnJob, TurnRunner};
use ark_store::{FileSessionStore, ScheduleFileStore, StoreConfig};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

struct EmptyTools;

impl ToolRegistryPort for EmptyTools {
    fn names(&self) -> Vec<String> {
        Vec::new()
    }

    fn schemas(&self) -> Vec<serde_json::Value> {
        Vec::new()
    }

    fn version(&self) -> u64 {
        0
    }
}

struct NoopRunner;

#[async_trait::async_trait]
impl TurnRunner for NoopRunner {
    async fn run_turn(&self, _job: TurnJob) -> Result<TurnEnd> {
        Ok(TurnEnd::Completed)
    }
}

fn state(data_dir: &std::path::Path) -> AppState {
    let sessions =
        Arc::new(FileSessionStore::open(StoreConfig::new(data_dir)).expect("sessions open"));
    let schedules = Arc::new(ark_server::SchedulerService::new(Arc::new(
        ScheduleFileStore::open(data_dir).expect("schedule store"),
    )));
    AppState::new(
        sessions,
        Arc::new(EmptyTools),
        Arc::new(ConfigStore::new(RuntimeConfig {
            data_dir: data_dir.to_path_buf(),
            ..RuntimeConfig::default()
        })),
        Arc::new(UsageRecorder::new()),
        Arc::new(NoopRunner),
        data_dir.to_path_buf(),
        "test",
    )
    .with_schedules(schedules)
}

fn app() -> axum::Router {
    let dir = tempfile::Builder::new()
        .prefix("ark-mcp-info-")
        .tempdir()
        .expect("temp dir");
    router(state(dir.path()))
}

async fn get_document(app: &axum::Router) -> serde_json::Value {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/mcp-info")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body");
    serde_json::from_slice(&bytes).expect("document json")
}

#[tokio::test]
async fn discovery_document_answers_without_a_token() {
    let json = get_document(&app()).await;
    assert_eq!(json["server_name"], "arkd");
    // The document must carry the version injected into the test AppState ("test"),
    // proving the handler reads `state.version` instead of a hardcoded value.
    assert_eq!(json["version"], "test");
    assert_eq!(json["transport"], "http");
    assert_eq!(json["auth"]["required"], false);
    assert!(json["tools"].as_array().expect("tools").len() >= 75);
    assert!(json["tools"][0]["http"]["method"].is_string());
    assert!(json["tools"][0]["http"]["path"].is_string());
}

#[tokio::test]
async fn discovery_stays_open_when_a_token_is_configured() {
    let dir = tempfile::Builder::new()
        .prefix("ark-mcp-info-auth-")
        .tempdir()
        .expect("temp dir");
    let app = router(state(dir.path()).with_auth_token(Some("secret".to_string())));

    // The document itself stays open...
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/mcp-info")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body");
    let json: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(json["auth"]["required"], true);
    assert_eq!(json["auth"]["header"], "authorization");

    // ...and `required: true` means what it says: a protected route refuses the
    // same tokenless request the document just answered.
    let response = app
        .oneshot(
            Request::builder()
                .uri("/v1/threads")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

async fn route_exists(app: &axum::Router, method: &str, path: &str) -> bool {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(if method == "GET" {
            Vec::new()
        } else {
            serde_json::to_vec(&serde_json::json!({})).expect("empty object")
        }))
        .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let empty = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body")
        .is_empty();
    status != StatusCode::METHOD_NOT_ALLOWED && !(status == StatusCode::NOT_FOUND && empty)
}

#[tokio::test]
async fn route_check_rejects_a_wrong_method_and_a_missing_path_but_allows_a_business_404() {
    let app = app();
    assert!(!route_exists(&app, "POST", "/v1/runtime/info").await);
    assert!(!route_exists(&app, "GET", "/v1/absent-route").await);
    assert!(
        route_exists(
            &app,
            "GET",
            "/v1/threads/00000000-0000-0000-0000-000000000001"
        )
        .await
    );
}

/// Every advertised tool must resolve to a real route. Placeholder replacement
/// uses format-valid dummy ids so the request reaches the handler, whose
/// structured 4xx proves the route exists.
#[tokio::test]
async fn every_advertised_tool_resolves_to_a_real_route() {
    let app = app();
    let catalog = mcp_info::server_info(false, "test").tools;
    assert!(catalog.len() >= 75, "catalog must not silently shrink");

    // Format-valid ids: parsing must succeed so the request reaches the handler
    // (structured 4xx), never the router's bare 404.
    let dummies: &[(&str, &str)] = &[
        ("{id}", "00000000-0000-0000-0000-000000000001"),
        ("{turn_id}", "00000000-0000-0000-0000-000000000002"),
        ("{child_id}", "00000000-0000-0000-0000-000000000003"),
    ];

    for tool in &catalog {
        let mut path = tool.http.path.to_string();
        for (placeholder, dummy) in dummies {
            path = path.replace(placeholder, dummy);
        }
        assert!(
            route_exists(&app, tool.http.method, &path).await,
            "catalog advertises an absent operation: {} {}",
            tool.http.method,
            path
        );
    }
}

/// The wire shape the handler serves must match the assembled document.
#[tokio::test]
async fn served_document_matches_the_assembled_catalog() {
    let json = get_document(&app()).await;
    let assembled = mcp_info::server_info(false, "test");
    let names: Vec<&str> = json["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    let expected: Vec<&str> = assembled.tools.iter().map(|tool| tool.name).collect();
    assert_eq!(names, expected);
}
