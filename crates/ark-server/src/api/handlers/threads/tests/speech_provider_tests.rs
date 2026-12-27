//! Exercise the protected runtime router with this suite's provider fixture.

use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use axum::response::Response;
use serde_json::{json, Value};
use tower::ServiceExt;

use super::{state, test_dir};

async fn request(app: &axum::Router, method: &str, token: &str, body: Value) -> Response {
    app.clone()
        .oneshot(
            Request::builder()
                .uri("/v1/runtime/speech-provider")
                .method(method)
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn get(app: &axum::Router) -> Value {
    let response = request(app, "GET", "local", Value::Null).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let bytes = to_bytes(response.into_body(), 2048).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn speech_provider_requires_auth_and_never_echoes_secrets_on_mutation() {
    let dir = test_dir("speech-provider");
    let state = state(dir.path()).with_auth_token(Some("local".into()));
    let app = crate::api::routes::router(state);
    let settings = json!({
        "base_url": "https://voice.example/v1",
        "model": "dictation",
        "api_key": "sample-key"
    });
    for method in ["GET", "POST", "DELETE"] {
        let response = request(&app, method, "wrong", settings.clone()).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    assert_eq!(get(&app).await, Value::Null);
    let response = request(&app, "POST", "local", settings.clone()).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(get(&app).await, settings);

    let invalid = json!({"base_url": true, "api_key": "sample-key"});
    let response = request(&app, "POST", "local", invalid).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let bytes = to_bytes(response.into_body(), 2048).await.unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("sample-key"));
    assert_eq!(get(&app).await, settings);

    for _ in 0..2 {
        let response = request(&app, "DELETE", "local", Value::Null).await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(get(&app).await, Value::Null);
    }
}
