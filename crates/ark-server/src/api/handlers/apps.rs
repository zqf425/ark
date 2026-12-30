//! Narrow UI commands. The SDK never receives a bearer token or session ID.
use super::runtime::capability_snapshot;
use crate::api::error::ApiError;
use crate::service::apps::terminal;
use crate::state::AppState;
use ark_common::{ArkError, RunId};
use ark_contract::{
    PluginAppContent, PluginAppReadRequest, PluginAppRunRequest, PluginAppSession, PluginAppTask,
    PluginAppView,
};
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures::stream::{self, StreamExt};
use std::convert::Infallible;
use tokio_stream::wrappers::WatchStream;

fn private<T: serde::Serialize>(data: T) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(data)).into_response()
}

fn inactive() -> ArkError {
    ArkError::not_found("unknown or disabled application page").with_detail("app_inactive")
}

/// Resolve Path<String> against the current capability catalog and return a private PluginAppView.
pub async fn open(
    State(state): State<AppState>,
    Path(page): Path<String>,
) -> Result<Response, ApiError> {
    let app = state
        .base
        .plugins
        .as_ref()
        .and_then(|host| host.app_page(&page))
        .ok_or_else(inactive)?;
    let catalog = capability_snapshot(&state).catalog;
    if !catalog.pages.iter().any(|entry| entry.id.0 == page) {
        return Err(inactive().into());
    }
    let view: PluginAppView = state.apps.open(page, app)?;
    Ok(private(view))
}

/// Apply one trusted CodeRunRequest to a bound Path<String> page in AppState.
/// Returns a private CodeRunResponse or an ApiError on stale or unauthorized requests.
pub async fn code(
    State(state): State<AppState>,
    Path(page): Path<String>,
    Json(request): Json<ark_contract::CodeRunRequest>,
) -> Result<Response, ApiError> {
    let session = state.apps.get(&page, request.instance)?;
    Ok(private(
        crate::service::apps::code::request(state, session, request).await?,
    ))
}

/// Start a declared action from Json<PluginAppRunRequest>, returning its initial PluginAppTask.
pub async fn run(
    State(state): State<AppState>,
    Path(page): Path<String>,
    Json(request): Json<PluginAppRunRequest>,
) -> Result<Json<PluginAppTask>, ApiError> {
    let session = state.apps.get(&page, request.instance)?;
    Ok(Json(session.start(state, request)?))
}

/// Subscribe with page/task Path and Query<PluginAppSession>. Returns an SSE Response.
/// Each message replaces the previous snapshot, including after reconnect.
pub async fn events(
    State(state): State<AppState>,
    Path((page, id)): Path<(String, RunId)>,
    Query(request): Query<PluginAppSession>,
) -> Result<Response, ApiError> {
    let session = state.apps.get(&page, request.instance)?;
    let task = session.task(id)?;
    let stream = WatchStream::new(task.subscribe());
    // A final snapshot must close the connection even if no subsequent
    // notification arrives. Keeping a sender in the registry allows replay.
    let stream = stream::unfold(
        (Box::pin(stream), false),
        |(mut updates, done)| async move {
            if done {
                return None;
            }
            let snapshot = updates.next().await?;
            let done = terminal(&snapshot.phase);
            let event = Event::default().json_data(snapshot).ok()?;
            Some((Ok::<_, Infallible>(event), (updates, done)))
        },
    )
    .take_until(async move {
        tokio::select! {
            _ = session.ended() => {}
            _ = state.shutdown_started() => {}
        }
    });
    Ok(Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response())
}

/// Cancel the matching task for Json<PluginAppSession>, returning 204.
pub async fn cancel(
    State(state): State<AppState>,
    Path((page, id)): Path<(String, RunId)>,
    Json(request): Json<PluginAppSession>,
) -> Result<StatusCode, ApiError> {
    state.apps.get(&page, request.instance)?.task(id)?.cancel();
    Ok(StatusCode::NO_CONTENT)
}

/// Resolve Json<PluginAppReadRequest> to a bounded, non-cacheable PluginAppContent.
pub async fn read(
    State(state): State<AppState>,
    Path(page): Path<String>,
    Json(request): Json<PluginAppReadRequest>,
) -> Result<Response, ApiError> {
    let session = state.apps.get(&page, request.instance)?;
    let host = state.base.plugins.as_deref().ok_or_else(inactive)?;
    let data: PluginAppContent = tokio::select! {
        _ = state.shutdown_started() => return Err(inactive().into()),
        result = session.read(host, request) => result?,
    };
    Ok(private(data))
}

/// Cancel ongoing source reads for Json<PluginAppSession> and retire its references. Returns 204.
pub async fn cancel_reads(
    State(state): State<AppState>,
    Path(page): Path<String>,
    Json(request): Json<PluginAppSession>,
) -> Result<StatusCode, ApiError> {
    state.apps.get(&page, request.instance)?.cancel_reads();
    Ok(StatusCode::NO_CONTENT)
}

/// Check a Json<PluginAppSession> before a local effect, returning 204 for a live instance.
pub async fn check(
    State(state): State<AppState>,
    Path(page): Path<String>,
    Json(request): Json<PluginAppSession>,
) -> Result<StatusCode, ApiError> {
    state.apps.get(&page, request.instance)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Retire a Json<PluginAppSession> and its outstanding work, returning 204.
pub async fn close(
    State(state): State<AppState>,
    Path(page): Path<String>,
    Json(request): Json<PluginAppSession>,
) -> StatusCode {
    state.apps.close(&page, request.instance);
    StatusCode::NO_CONTENT
}
