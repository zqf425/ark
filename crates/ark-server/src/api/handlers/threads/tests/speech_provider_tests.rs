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
                .uri(if method == "GET" {
                    "/v1/runtime/speech-provider"
                } else {
                    "/v1/runtime/default-speech-model"
                })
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
    let selection = json!({"provider_id":"speech","model":"asr-model"});
    for method in ["GET", "POST"] {
        let response = request(&app, method, "wrong", selection.clone()).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    assert_eq!(get(&app).await, Value::Null);
    let response = request(&app, "POST", "local", selection.clone()).await;
    assert_eq!(response.status(), StatusCode::OK);
    let payload = to_bytes(response.into_body(), 4096).await.unwrap();
    let list: Value = serde_json::from_slice(&payload).unwrap();
    assert_eq!(list["default_speech_model"], selection);
    assert!(!String::from_utf8_lossy(&payload).contains("sample-key"));
    let resolved = get(&app).await;
    assert_eq!(resolved["model"], "asr-model");
    assert_eq!(resolved["api_key"], "sample-key");
    assert_eq!(resolved["protocol"], "chat_audio_url");
    assert_eq!(resolved["headers"]["api-key"], "transcription-secret");
    assert!(!String::from_utf8_lossy(&payload).contains("transcription-secret"));

    let invalid = json!({"provider_id":"speech", "model":"wrong", "api_key":"sample-key"});
    let response = request(&app, "POST", "local", invalid).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let bytes = to_bytes(response.into_body(), 2048).await.unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("sample-key"));
    assert_eq!(get(&app).await, resolved);

    for _ in 0..2 {
        let response = request(&app, "POST", "local", Value::Null).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(get(&app).await, Value::Null);
    }
}
