//! The route table (design §7.9, appendix A).
//!
//! One place lists every path, so the surface is auditable and a future route
//! cannot appear without a deliberate edit here. Routes whose milestone has not
//! landed are registered explicitly and answer a structured `NotFound` from
//! [`crate::api::handlers::pending`] instead of 404-ing at the router level.

use axum::extract::DefaultBodyLimit;
use axum::http::{header, HeaderValue, Method};
use axum::routing::{delete, get, patch, post};
use axum::Router;
use tower_http::cors::{AllowOrigin, CorsLayer};

use crate::api::middleware::require_token;
use crate::state::AppState;

/// Build the full application router.
///
/// `/health` is mounted on its own router *before* the auth layer so it stays
/// unauthenticated, exactly as the design requires. The charset layer wraps the
/// whole surface so every JSON body declares `charset=utf-8` instead of leaving
/// the client to guess the platform default.
pub fn router(state: AppState) -> Router {
    let open = Router::new()
        .route("/health", get(crate::api::handlers::health::health))
        // MCP discovery document (requirements/mcp-server-surface.md). Mounted
        // beside `/health`: a caller must read it to learn how to authenticate.
        .route("/v1/mcp-info", get(crate::api::handlers::mcp_info::info))
        .with_state(state.clone());

    let protected = protected_routes()
        .merge(attachment_routes(&state))
        .merge(thread_attachment_routes())
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_token,
        ));

    open.merge(protected)
        .layer(desktop_cors())
        .layer(axum::middleware::from_fn(
            crate::api::middleware::declare_utf8_charset,
        ))
        .with_state(state)
}

const ATTACHMENT_JSON_OVERHEAD_BYTES: usize = 64 * 1024;

fn attachment_routes(state: &AppState) -> Router<AppState> {
    let max_bytes = state
        .attachments
        .as_ref()
        .map(|store| store.max_bytes())
        .unwrap_or_default();
    let max_body_bytes = max_bytes
        .saturating_add(2)
        .saturating_div(3)
        .saturating_mul(4)
        .saturating_add(ATTACHMENT_JSON_OVERHEAD_BYTES as u64) as usize;

    let upload = Router::new()
        .route(
            "/v1/attachments",
            post(crate::api::handlers::attachments::upload),
        )
        .layer(DefaultBodyLimit::max(max_body_bytes));

    upload
        .route(
            "/v1/attachments/{id}",
            get(crate::api::handlers::attachments::get)
                .delete(crate::api::handlers::attachments::remove),
        )
        .route(
            "/v1/attachments/{id}/content",
            get(crate::api::handlers::attachments::content),
        )
        .route(
            "/v1/attachments/diagnostics",
            get(crate::api::handlers::attachments::diagnostics),
        )
}

/// Thread-scoped attachment routes.
///
/// Association is the authorization edge for later turns, so it is mounted on
/// the thread path: the URL itself states which thread gains the permission,
/// and the handler cannot be talked into authorizing a different one.
fn thread_attachment_routes() -> Router<AppState> {
    Router::new().route(
        "/v1/threads/{id}/attachments",
        post(crate::api::handlers::attachments::associate),
    )
}

/// Allow only the native shell origins to call the loopback runtime directly.
///
/// Vite development stays same-origin through its proxy. Tauri uses
/// `http://tauri.localhost` on Windows and `tauri://localhost` on macOS/Linux;
/// allowing neither would make the packaged shell unable to reach its own
/// loopback sidecar, while `*` would expose the local API to arbitrary pages.
fn desktop_cors() -> CorsLayer {
    CorsLayer::new()
        .allow_origin(AllowOrigin::list([
            HeaderValue::from_static("http://tauri.localhost"),
            HeaderValue::from_static("tauri://localhost"),
        ]))
        .allow_methods([Method::GET, Method::POST, Method::PATCH, Method::DELETE])
        .allow_headers([header::ACCEPT, header::AUTHORIZATION, header::CONTENT_TYPE])
}

/// Every route that requires authentication.
///
/// One private builder per resource domain keeps each function short and gives
/// a new route an obvious home; the merged result is still the single
/// auditable surface this file owns.
fn protected_routes() -> Router<AppState> {
    thread_routes()
        .merge(turn_routes())
        .merge(diagnostics_routes())
        .merge(lifecycle_routes())
        .merge(provider_routes())
        .merge(platform_service_routes())
        .merge(settings_routes())
        .merge(workbench_routes())
        .merge(gate_routes())
        .merge(memory_routes())
        .merge(child_run_routes())
        .merge(session_routes())
        .merge(schedule_routes())
        .merge(im_routes())
        .merge(subagent_routes())
        .merge(pending_routes())
}

/// Thread CRUD, fork, rewind, review and export.
fn thread_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/threads",
            get(crate::api::handlers::threads::list)
                .post(crate::api::handlers::threads::create)
                .delete(crate::api::handlers::threads::remove_by_workspace),
        )
        .route(
            "/v1/threads/{id}",
            get(crate::api::handlers::threads::get)
                .patch(crate::api::handlers::threads::update)
                .delete(crate::api::handlers::threads::remove),
        )
        .route(
            "/v1/threads/{id}/fork",
            post(crate::api::handlers::threads::fork),
        )
        .route(
            "/v1/threads/{id}/rewind",
            post(crate::api::handlers::rewind::rewind),
        )
        .route(
            "/v1/threads/{id}/review",
            post(crate::api::handlers::review::review),
        )
        .route(
            "/v1/threads/{id}/export",
            get(crate::api::handlers::export::export),
        )
}

/// Turn start, projection, steering and interruption.
fn turn_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/threads/{id}/turns",
            post(crate::api::handlers::turns::start),
        )
        .route(
            "/v1/threads/{id}/turns/{turn_id}",
            get(crate::api::handlers::turns::get),
        )
        .route(
            "/v1/threads/{id}/turns/{turn_id}/steer",
            post(crate::api::handlers::turns::steer),
        )
        .route(
            "/v1/threads/{id}/turns/{turn_id}/interrupt",
            post(crate::api::handlers::turns::interrupt),
        )
        .route(
            "/v1/threads/{id}/compact",
            post(crate::api::handlers::turns::compact),
        )
        // The SSE stream is the turn-attached event edge, so it lives beside
        // the turn routes instead of the diagnostics block.
        .route(
            "/v1/threads/{id}/events",
            get(crate::api::handlers::events::stream),
        )
}

/// Runtime introspection: tool/capability catalog, usage and LLM round logs.
fn diagnostics_routes() -> Router<AppState> {
    Router::new()
        .route("/v1/runtime/info", get(crate::api::handlers::runtime::info))
        .route(
            "/v1/runtime/tools",
            get(crate::api::handlers::runtime::tools),
        )
        .route(
            "/v1/runtime/capabilities",
            get(crate::api::handlers::runtime::capabilities),
        )
        .route("/v1/usage", get(crate::api::handlers::runtime::usage))
        .route(
            "/v1/threads/{id}/usage",
            get(crate::api::handlers::diagnostics::thread_usage),
        )
        // Trace analysis (requirements/trace-analysis.md): same replay-based,
        // read-only projection class as the usage route beside it.
        .route(
            "/v1/threads/{id}/trace-stats",
            get(crate::api::handlers::trace_stats::trace_stats),
        )
        .route(
            "/v1/threads/{id}/trace-timeline",
            get(crate::api::handlers::trace_timeline::trace_timeline),
        )
        .route(
            "/v1/debug/llm-rounds",
            get(crate::api::handlers::diagnostics::llm_rounds),
        )
}

/// Process shutdown.
fn lifecycle_routes() -> Router<AppState> {
    Router::new().route(
        "/v1/shutdown",
        post(crate::api::handlers::runtime::shutdown),
    )
}

/// Model routing and independent desktop speech settings.
fn provider_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/runtime/speech-provider",
            get(crate::api::handlers::base::speech_provider_get)
                .post(crate::api::handlers::base::speech_provider_set)
                .delete(crate::api::handlers::base::speech_provider_delete),
        )
        .route(
            "/v1/runtime/providers",
            get(crate::api::handlers::base::providers_list)
                .post(crate::api::handlers::base::providers_upsert),
        )
        .route(
            "/v1/runtime/providers/context-window",
            get(crate::api::handlers::base::providers_context_window),
        )
        .route(
            "/v1/runtime/providers/test",
            post(crate::api::handlers::base::providers_test),
        )
        .route(
            "/v1/runtime/providers/models",
            post(crate::api::handlers::base::providers_models),
        )
        .route(
            "/v1/runtime/providers/{id}",
            get(crate::api::handlers::base::providers_get)
                .delete(crate::api::handlers::base::providers_delete),
        )
        .route(
            "/v1/runtime/providers/{id}/default",
            post(crate::api::handlers::base::providers_set_default),
        )
}

/// Platform services (design §7.5.4): skills, workspace, MCP servers and plugins.
fn platform_service_routes() -> Router<AppState> {
    Router::new()
        .route("/v1/skills", get(crate::api::handlers::base::skills_list))
        .route(
            "/v1/workspace/status",
            get(crate::api::handlers::base::workspace_status),
        )
        .route(
            "/v1/workspace",
            get(crate::api::handlers::base::workspace_view),
        )
        .route(
            "/v1/workspace/switch",
            post(crate::api::handlers::base::workspace_switch),
        )
        .route(
            "/v1/workspace/diff",
            get(crate::api::handlers::base::workspace_diff),
        )
        .route(
            "/v1/workspace/file",
            get(crate::api::handlers::base::workspace_file),
        )
        .route(
            "/v1/workspace/validate",
            post(crate::api::handlers::base::workspace_validate),
        )
        .route(
            "/v1/workspace/pick",
            post(crate::api::handlers::base::workspace_pick),
        )
        .route(
            "/v1/runtime/log-dir/open",
            post(crate::api::handlers::base::log_dir_open),
        )
        .route(
            "/v1/mcp/servers",
            get(crate::api::handlers::base::mcp_list).post(crate::api::handlers::base::mcp_upsert),
        )
        .route(
            "/v1/mcp/servers/{id}",
            delete(crate::api::handlers::base::mcp_delete),
        )
        .route(
            "/v1/mcp/servers/{id}/test",
            post(crate::api::handlers::base::mcp_test),
        )
        .route(
            "/v1/runtime/plugins",
            get(crate::api::handlers::base::plugins_report),
        )
        .route(
            "/v1/runtime/plugins/install",
            post(crate::api::handlers::base::plugin_install),
        )
        .route(
            "/v1/runtime/plugins/{id}",
            delete(crate::api::handlers::base::plugin_uninstall),
        )
        .route(
            "/v1/runtime/plugins/{id}/reload",
            post(crate::api::handlers::base::plugin_reload),
        )
        .route(
            "/v1/runtime/plugins/{id}/activate",
            post(crate::api::handlers::base::plugin_activate),
        )
        .route(
            "/v1/runtime/plugins/{id}/deactivate",
            post(crate::api::handlers::base::plugin_deactivate),
        )
        .route(
            "/v1/runtime/plugins/{id}/provision",
            get(crate::api::handlers::base::plugin_provision),
        )
        .route(
            "/v1/runtime/plugins/{id}/enable",
            post(crate::api::handlers::base::plugin_enable),
        )
}

/// Settings surface: the single config entry point plus the thread-scoped
/// skill listing/refresh.
fn settings_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/runtime/config",
            get(crate::api::handlers::config_view::view).post(crate::api::handlers::config::apply),
        )
        .route(
            "/v1/threads/{id}/skills",
            get(crate::api::handlers::base::thread_skills),
        )
        .route(
            "/v1/threads/{id}/skills/refresh",
            post(crate::api::handlers::base::thread_skills_refresh),
        )
}

/// Per-thread workbench projections: plan, changes, files and terminal.
fn workbench_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/threads/{id}/plan",
            get(crate::api::handlers::workbench::plan),
        )
        .route(
            "/v1/threads/{id}/changes",
            get(crate::api::handlers::workbench::changes),
        )
        .route(
            "/v1/threads/{id}/files",
            get(crate::api::handlers::workbench::file),
        )
        .route(
            "/v1/threads/{id}/terminal",
            get(crate::api::handlers::workbench::terminal),
        )
        .route(
            "/v1/threads/{id}/goal/control",
            post(crate::api::handlers::workbench::control_goal),
        )
        .route(
            "/v1/threads/{id}/goal",
            get(crate::api::handlers::workbench::plan)
                .post(crate::api::handlers::workbench::update_goal)
                .delete(crate::api::handlers::workbench::clear_goal),
        )
        .route(
            "/v1/threads/{id}/todos",
            get(crate::api::handlers::workbench::plan)
                .post(crate::api::handlers::workbench::update_todos)
                .delete(crate::api::handlers::workbench::clear_todos),
        )
}

/// Interactive gate resolution: approvals and user-input asks.
fn gate_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/approvals/{id}",
            post(crate::api::handlers::gates::resolve_approval),
        )
        .route(
            "/v1/user-inputs/{id}",
            post(crate::api::handlers::gates::resolve_user_input),
        )
        // Compatibility alias kept for the first shipped renderer.
        .route(
            "/v1/user-input/{id}",
            post(crate::api::handlers::gates::resolve_user_input),
        )
}

/// Long-term memory CRUD and diagnostics.
fn memory_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/memory",
            get(crate::api::handlers::memory::list).post(crate::api::handlers::memory::create),
        )
        .route(
            "/v1/memory/{id}",
            patch(crate::api::handlers::memory::update)
                .delete(crate::api::handlers::memory::delete),
        )
        .route(
            "/v1/memory/diagnostics",
            get(crate::api::handlers::memory::diagnostics),
        )
}

/// Child-run management: projection, abort, steer, resume and the session view.
fn child_run_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/child-runs",
            get(crate::api::handlers::child_runs::list),
        )
        .route(
            "/v1/child-runs/{child_id}",
            get(crate::api::handlers::child_runs::get)
                .delete(crate::api::handlers::child_runs::remove),
        )
        .route(
            "/v1/child-runs/{child_id}/abort",
            post(crate::api::handlers::child_runs::abort),
        )
        .route(
            "/v1/child-runs/{child_id}/steer",
            post(crate::api::handlers::child_runs::steer),
        )
        .route(
            "/v1/child-runs/{child_id}/resume",
            post(crate::api::handlers::child_runs::resume),
        )
        .route(
            "/v1/child-runs/{child_id}/thread",
            get(crate::api::handlers::child_runs::thread),
        )
        .route(
            "/v1/child-runs/{child_id}/events",
            get(crate::api::handlers::child_runs::events),
        )
}

/// Resume of a persisted session into a fresh thread.
fn session_routes() -> Router<AppState> {
    Router::new().route(
        "/v1/sessions/{id}/resume-thread",
        post(crate::api::handlers::sessions::resume_thread),
    )
}

/// Scheduled tasks (requirements/scheduled-tasks.md §HTTP API). Editing stays
/// available while `config.schedules.enabled` is off; only the run route
/// reports the switch, as a `409` from the service.
fn schedule_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/schedules",
            get(crate::api::handlers::schedules::list)
                .post(crate::api::handlers::schedules::create),
        )
        .route(
            "/v1/schedules/{id}",
            patch(crate::api::handlers::schedules::update)
                .delete(crate::api::handlers::schedules::delete),
        )
        .route(
            "/v1/schedules/{id}/run",
            post(crate::api::handlers::schedules::run),
        )
}

/// IM channels (requirements/im-channels.md §HTTP API). Editing stays
/// available while `config.im.enabled` is off; only connections gate on the
/// switch.
fn im_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/im/channels",
            get(crate::api::handlers::im::list).post(crate::api::handlers::im::create),
        )
        .route(
            "/v1/im/channels/{id}",
            patch(crate::api::handlers::im::update).delete(crate::api::handlers::im::delete),
        )
        .route(
            "/v1/im/channels/{id}/verify",
            post(crate::api::handlers::im::verify),
        )
        .route("/v1/im/bindings", get(crate::api::handlers::im::bindings))
        .route(
            "/v1/im/weixin/login/start",
            post(crate::api::handlers::im::weixin_login_start),
        )
        .route(
            "/v1/im/weixin/login/wait",
            get(crate::api::handlers::im::weixin_login_wait),
        )
}

/// Subagent settings view/configure.
fn subagent_routes() -> Router<AppState> {
    Router::new().route(
        "/v1/subagents/config",
        get(crate::api::handlers::subagents::view).post(crate::api::handlers::subagents::configure),
    )
}

/// Routes whose milestone has not landed: they answer a structured `NotFound`
/// from [`crate::api::handlers::pending`] instead of 404-ing at the router
/// level. `cleanup` remains a maintenance stub: reconciliation already removes
/// leftover tombstones on startup, so the route exists only so an old client
/// gets a structured answer.
fn pending_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/runtime/model-providers",
            post(crate::api::handlers::pending::model_providers),
        )
        .route(
            "/v1/runtime/tuning",
            post(crate::api::handlers::pending::tuning),
        )
        .route(
            "/v1/connector-env",
            post(crate::api::handlers::pending::connector_env),
        )
        .route(
            "/v1/child-runs/{child_id}/cleanup",
            delete(crate::api::handlers::pending::child_runs),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{HeaderValue, Request, StatusCode};
    use tower::ServiceExt;

    #[test]
    fn protected_routes_compile_into_a_router() {
        // Construction alone proves every path string is well formed for axum.
        let _ = protected_routes();
    }

    #[tokio::test]
    async fn desktop_cors_allows_only_the_documented_tauri_origin() {
        let app = Router::new()
            .route("/probe", get(|| async { StatusCode::NO_CONTENT }))
            .layer(desktop_cors());

        let desktop = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/probe")
                    .header(header::ORIGIN, "http://tauri.localhost")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            desktop.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            Some(&HeaderValue::from_static("http://tauri.localhost"))
        );

        let foreign = app
            .oneshot(
                Request::builder()
                    .uri("/probe")
                    .header(header::ORIGIN, "https://untrusted.example")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(foreign
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none());
    }
}
