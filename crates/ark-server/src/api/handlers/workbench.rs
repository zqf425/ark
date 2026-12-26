//! Code workbench projections and durable plan commands.

use axum::extract::{Path, Query, State};
use axum::Json;
use serde::Deserialize;

use ark_contract::{
    FilePreview, GoalRequest, PlanView, RuntimeEvent, TerminalEntriesResponse, TodosRequest,
    WorkspaceChangesResponse,
};

use crate::api::error::ApiError;
use crate::api::handlers::threads::parse_thread;
use crate::service::turns::goals;
use crate::service::workbench::{self, TOOL_EVENT_KINDS};
use crate::state::AppState;

/// Durable tool-call rows the changes, terminal and file projections fold.
async fn tool_events(
    state: &AppState,
    thread: ark_common::ThreadId,
) -> Result<Vec<RuntimeEvent>, ApiError> {
    state.store.get_thread(thread).await?;
    Ok(state
        .store
        .replay_events_of_kinds(thread, TOOL_EVENT_KINDS)
        .await?
        .events)
}

/// `GET /v1/threads/{id}/plan` and the legacy plan read routes.
pub async fn plan(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<PlanView>, ApiError> {
    let thread = parse_thread(&id)?;
    Ok(Json(goals::current(&state, thread).await?))
}

/// Apply an explicit goal command and return its authoritative plan snapshot.
///
/// Inputs: server state, thread path and typed control request. Output: JSON plan or API error.
pub async fn control_goal(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<ark_contract::GoalControlRequest>,
) -> Result<Json<PlanView>, ApiError> {
    Ok(Json(
        goals::control(&state, parse_thread(&id)?, body).await?,
    ))
}

/// `POST /v1/threads/{id}/goal`.
pub async fn update_goal(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<GoalRequest>,
) -> Result<Json<PlanView>, ApiError> {
    let thread = parse_thread(&id)?;
    let goal = body.goal.trim();
    if goal.is_empty() {
        return Err(ApiError::new(
            ark_common::ArkErrorCode::ValidationError,
            "goal must not be empty",
        ));
    }
    Ok(Json(
        goals::passive(&state, thread, Some(goal.to_string())).await?,
    ))
}

/// `DELETE /v1/threads/{id}/goal`.
pub async fn clear_goal(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<PlanView>, ApiError> {
    let thread = parse_thread(&id)?;
    Ok(Json(goals::passive(&state, thread, None).await?))
}

/// `POST /v1/threads/{id}/todos`.
pub async fn update_todos(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<TodosRequest>,
) -> Result<Json<PlanView>, ApiError> {
    let thread = parse_thread(&id)?;
    // Shared with the model-facing `todo_write` tool: one validator, so the
    // durable plan cannot be shaped differently by the writer.
    workbench::validate_todos(&body.todos).map_err(ApiError::from)?;
    state.store.get_thread(thread).await?;
    state
        .store
        .append_event(
            thread,
            RuntimeEvent::TodosUpdated {
                seq: 0,
                thread_id: thread,
                timestamp: chrono::Utc::now(),
                todos: body.todos,
            },
        )
        .await?;
    Ok(Json(goals::current(&state, thread).await?))
}

/// `DELETE /v1/threads/{id}/todos`.
pub async fn clear_todos(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<PlanView>, ApiError> {
    let thread = parse_thread(&id)?;
    state.store.get_thread(thread).await?;
    state
        .store
        .append_event(
            thread,
            RuntimeEvent::TodosCleared {
                seq: 0,
                thread_id: thread,
                timestamp: chrono::Utc::now(),
            },
        )
        .await?;
    Ok(Json(goals::current(&state, thread).await?))
}

/// `GET /v1/threads/{id}/changes`.
pub async fn changes(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<WorkspaceChangesResponse>, ApiError> {
    let thread = parse_thread(&id)?;
    Ok(Json(workbench::changes(
        &tool_events(&state, thread).await?,
    )))
}

#[derive(Debug, Deserialize)]
pub struct FileQuery {
    pub path: String,
}

/// `GET /v1/threads/{id}/files?path=...`.
pub async fn file(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<FileQuery>,
) -> Result<Json<FilePreview>, ApiError> {
    let thread = parse_thread(&id)?;
    let path = query.path.trim();
    if path.is_empty() {
        return Err(ApiError::new(
            ark_common::ArkErrorCode::ValidationError,
            "file path must not be empty",
        ));
    }
    workbench::file_preview(&tool_events(&state, thread).await?, path)
        .map(Json)
        .ok_or_else(|| {
            ApiError::new(
                ark_common::ArkErrorCode::NotFound,
                "file has not been read by this thread",
            )
        })
}

/// `GET /v1/threads/{id}/terminal`.
pub async fn terminal(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<TerminalEntriesResponse>, ApiError> {
    let thread = parse_thread(&id)?;
    Ok(Json(workbench::terminal(
        &tool_events(&state, thread).await?,
    )))
}
