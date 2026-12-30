//! Authenticated, host-only catalog operations. No endpoint accepts a URL or
//! local destination supplied by a remote plugin.
use crate::api::error::ApiError;
use crate::state::AppState;
use ark_common::ArkErrorCode;
use ark_contract::{
    PluginCenterAssetQuery, PluginCenterConfirm, PluginCenterRequest, PluginHostReport,
};
use ark_ports::{CenterFile, PluginCenterService};
use axum::extract::{Path, Query, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS,
};
use axum::response::IntoResponse;
use axum::Json;

fn missing() -> ApiError {
    ApiError::new(
        ArkErrorCode::RuntimeUnavailable,
        "plugin center unavailable",
    )
}

fn service(state: &AppState) -> Result<&dyn PluginCenterService, ApiError> {
    state
        .base
        .plugins
        .as_ref()
        .and_then(|p| p.plugin_center())
        .ok_or_else(missing)
}

fn json<T: serde::Serialize>(value: T) -> impl IntoResponse {
    ([(CACHE_CONTROL, "no-store")], Json(value))
}

fn binary(mime: &'static str, bytes: Vec<u8>) -> impl IntoResponse {
    (
        [
            (CONTENT_TYPE, mime),
            (CACHE_CONTROL, "no-store"),
            (X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
}

/// Read the cached plugin catalog for State<AppState> as a JSON response.
pub async fn list(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    Ok(json(service(&state)?.catalog(false).await?))
}

/// Refresh the catalog for State<AppState>, returning the new or stale JSON snapshot.
pub async fn refresh(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    Ok(json(service(&state)?.catalog(true).await?))
}

/// Resolve Path<String> and Query<PluginCenterRequest> to one JSON entry.
pub async fn entry(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<PluginCenterRequest>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(json(service(&state)?.entry(&id, &query.revision).await?))
}

/// Return Markdown text for Path<String> and Query<PluginCenterRequest>.
pub async fn readme(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<PluginCenterRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let bytes = service(&state)?
        .file(&id, &query.revision, CenterFile::Readme)
        .await?;
    Ok(binary("text/plain; charset=utf-8", bytes))
}

/// Return release notes for Path<String> and Query<PluginCenterRequest>.
pub async fn changelog(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<PluginCenterRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let bytes = service(&state)?
        .file(&id, &query.revision, CenterFile::Changelog)
        .await?;
    Ok(binary("text/plain; charset=utf-8", bytes))
}

/// Return listed PNG bytes for Path<String> and Query<PluginCenterAssetQuery>.
pub async fn image(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<PluginCenterAssetQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let bytes = service(&state)?
        .file(&id, &query.revision, CenterFile::Image(query.path))
        .await?;
    Ok(binary("image/png", bytes))
}

/// Return a validated ZIP for Path<String> and Query<PluginCenterRequest>.
pub async fn download(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<PluginCenterRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let bytes = service(&state)?
        .file(&id, &query.revision, CenterFile::Package)
        .await?;
    Ok((
        [(CONTENT_DISPOSITION, "attachment; filename=\"plugin.zip\"")],
        binary("application/zip", bytes),
    ))
}

/// Review Path<String> with Json<PluginCenterRequest>, returning a JSON preview.
pub async fn preview(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(query): Json<PluginCenterRequest>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(json(service(&state)?.preview(&id, &query.revision).await?))
}

/// Confirm Path<String> with Json<PluginCenterConfirm>, returning Json<PluginHostReport>.
pub async fn install(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(request): Json<PluginCenterConfirm>,
) -> Result<Json<PluginHostReport>, ApiError> {
    let plugins = state.base.plugins.clone().ok_or_else(missing)?;
    super::base::finish_package_change(async move {
        let service = plugins.plugin_center().ok_or_else(|| missing().0)?;
        service.confirm(&id, request).await
    })
    .await
}
