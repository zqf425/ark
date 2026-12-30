//! The registered HTTP operations and their external discovery policies.
//! Authentication applies to every group except OPEN. A discovery decision
//! controls only the public metadata document and never grants access.

use axum::extract::DefaultBodyLimit;
use axum::http::{header, HeaderValue, Method};
use axum::routing::MethodRouter;
use axum::Router;
use tower_http::cors::{AllowOrigin, CorsLayer};

use crate::api::{handlers, middleware::require_token};
use crate::service::mcp_info::McpToolDoc;
use crate::state::AppState;

#[derive(Clone, Copy)]
enum Discovery {
    Listed(&'static str),
    Excluded(&'static str),
    PendingReview(&'static str),
}

use Discovery::{Excluded, Listed, PendingReview};

#[derive(Clone, Copy)]
struct Operation {
    method: &'static str,
    path: &'static str,
    bind: fn() -> MethodRouter<AppState>,
    discovery: Discovery,
}

impl Operation {
    fn advertises(&self, tool: &McpToolDoc) -> bool {
        match self.discovery {
            Listed(name) => {
                name == tool.name
                    && self.path == tool.http.path
                    && self.method.eq_ignore_ascii_case(tool.http.method)
            }
            Excluded(reason) | PendingReview(reason) => {
                debug_assert!(!reason.trim().is_empty());
                false
            }
        }
    }
}

// Require a policy at declaration time. The same verb token binds the Axum
// handler and supplies the method metadata checked against the tool catalog.
macro_rules! endpoints {
    ($($verb:ident $path:literal => $handler:path, $policy:expr;)+) => {
        &[$(Operation {
            method: stringify!($verb),
            path: $path,
            bind: || axum::routing::$verb($handler),
            discovery: $policy,
        }),+]
    };
}

const PENDING_PLUGINS: Discovery = PendingReview("plugin management and provisioning");
const PENDING_IM: Discovery = PendingReview("channel configuration, credentials and chat bindings");
const PENDING_TRACE: Discovery = PendingReview("trace data visibility");
const DESKTOP_SPEECH: Discovery = Excluded("desktop dictation configuration");
const LOCAL_INTERACTION: Discovery = Excluded("local desktop interaction");
const STUB: Discovery = Excluded("not implemented");

const OPEN: &[Operation] = endpoints! {
    get "/health" => handlers::health::health, Excluded("process health check");
    get "/v1/mcp-info" => handlers::mcp_info::info, Excluded("discovery document itself");
};

// Only uploads have a store-specific body limit.
const UPLOAD: &[Operation] = endpoints! {
    post "/v1/attachments" => handlers::attachments::upload, Listed("attachment_upload");
};

const PROTECTED: &[Operation] = endpoints! {
    get "/v1/attachments/{id}" => handlers::attachments::get, Listed("attachment_get");
    delete "/v1/attachments/{id}" => handlers::attachments::remove, Listed("attachment_delete");
    get "/v1/attachments/{id}/content" => handlers::attachments::content, Listed("attachment_content");
    get "/v1/attachments/diagnostics" => handlers::attachments::diagnostics, Listed("attachment_diagnostics");
    post "/v1/threads/{id}/attachments" => handlers::attachments::associate, Listed("attachment_associate");

    get "/v1/threads" => handlers::threads::list, Listed("thread_list");
    post "/v1/threads" => handlers::threads::create, Listed("thread_create");
    delete "/v1/threads" => handlers::threads::remove_by_workspace, Listed("thread_delete_by_workspace");
    get "/v1/threads/{id}" => handlers::threads::get, Listed("thread_get");
    patch "/v1/threads/{id}" => handlers::threads::update, Listed("thread_update");
    delete "/v1/threads/{id}" => handlers::threads::remove, Listed("thread_delete");
    post "/v1/threads/{id}/fork" => handlers::threads::fork, Listed("thread_fork");
    post "/v1/threads/{id}/rewind" => handlers::rewind::rewind, Listed("thread_rewind");
    post "/v1/threads/{id}/review" => handlers::review::review, Listed("thread_review");
    get "/v1/threads/{id}/export" => handlers::export::export, Listed("thread_export");

    post "/v1/threads/{id}/turns" => handlers::turns::start, Listed("turn_start");
    get "/v1/threads/{id}/turns/{turn_id}" => handlers::turns::get, Listed("turn_get");
    post "/v1/threads/{id}/turns/{turn_id}/steer" => handlers::turns::steer, Listed("turn_steer");
    post "/v1/threads/{id}/turns/{turn_id}/interrupt" => handlers::turns::interrupt, Listed("turn_interrupt");
    post "/v1/threads/{id}/compact" => handlers::turns::compact, Listed("thread_compact");
    get "/v1/threads/{id}/events" => handlers::events::stream, Listed("thread_events");

    get "/v1/runtime/info" => handlers::runtime::info, Listed("runtime_info");
    get "/v1/runtime/tools" => handlers::runtime::tools, Listed("runtime_tools");
    get "/v1/runtime/capabilities" => handlers::runtime::capabilities, Listed("runtime_capabilities");
    get "/v1/usage" => handlers::runtime::usage, Listed("usage_total");
    get "/v1/threads/{id}/usage" => handlers::diagnostics::thread_usage, Listed("thread_usage");
    get "/v1/threads/{id}/trace-stats" => handlers::trace_stats::trace_stats, PENDING_TRACE;
    get "/v1/threads/{id}/trace-timeline" => handlers::trace_timeline::trace_timeline, PENDING_TRACE;
    get "/v1/debug/llm-rounds" => handlers::diagnostics::llm_rounds, Listed("llm_rounds");

    post "/v1/shutdown" => handlers::runtime::shutdown, Listed("shutdown");

    get "/v1/runtime/speech-provider" => handlers::base::speech_provider_get, DESKTOP_SPEECH;
    post "/v1/runtime/default-speech-model" => handlers::base::default_speech_model_set, DESKTOP_SPEECH;
    get "/v1/runtime/providers" => handlers::base::providers_list, Listed("provider_list");
    post "/v1/runtime/providers" => handlers::base::providers_upsert, Listed("provider_upsert");
    get "/v1/runtime/providers/context-window" => handlers::base::providers_context_window, Listed("provider_context_window");
    post "/v1/runtime/providers/test" => handlers::base::providers_test, Listed("provider_test");
    post "/v1/runtime/providers/models" => handlers::base::providers_models, Listed("provider_models");
    get "/v1/runtime/providers/{id}" => handlers::base::providers_get, Excluded("settings edit response includes the API key");
    delete "/v1/runtime/providers/{id}" => handlers::base::providers_delete, Listed("provider_delete");
    post "/v1/runtime/providers/{id}/default" => handlers::base::providers_set_default, Listed("provider_set_default");

    get "/v1/skills" => handlers::base::skills_list, Listed("skill_list");
    get "/v1/workspace/status" => handlers::base::workspace_status, Listed("workspace_status");
    get "/v1/workspace" => handlers::base::workspace_view, Listed("workspace_view");
    post "/v1/workspace/switch" => handlers::base::workspace_switch, Listed("workspace_switch");
    get "/v1/workspace/diff" => handlers::base::workspace_diff, Listed("workspace_diff");
    get "/v1/workspace/file" => handlers::base::workspace_file, PendingReview("workspace file visibility");
    post "/v1/workspace/validate" => handlers::base::workspace_validate, Listed("workspace_validate");
    post "/v1/workspace/pick" => handlers::base::workspace_pick, LOCAL_INTERACTION;
    post "/v1/runtime/log-dir/open" => handlers::base::log_dir_open, LOCAL_INTERACTION;

    get "/v1/mcp/servers" => handlers::base::mcp_list, Listed("mcp_server_list");
    post "/v1/mcp/servers" => handlers::base::mcp_upsert, Listed("mcp_server_upsert");
    delete "/v1/mcp/servers/{id}" => handlers::base::mcp_delete, Listed("mcp_server_delete");
    post "/v1/mcp/servers/{id}/test" => handlers::base::mcp_test, Listed("mcp_server_test");

    get "/v1/runtime/apps/{page}" => handlers::apps::open, LOCAL_INTERACTION;
    post "/v1/runtime/apps/{page}/code" => handlers::apps::code, LOCAL_INTERACTION;
    post "/v1/runtime/apps/{page}/run" => handlers::apps::run, LOCAL_INTERACTION;
    get "/v1/runtime/apps/{page}/tasks/{task}/events" => handlers::apps::events, LOCAL_INTERACTION;
    post "/v1/runtime/apps/{page}/tasks/{task}/cancel" => handlers::apps::cancel, LOCAL_INTERACTION;
    post "/v1/runtime/apps/{page}/read" => handlers::apps::read, LOCAL_INTERACTION;
    post "/v1/runtime/apps/{page}/cancel-reads" => handlers::apps::cancel_reads, LOCAL_INTERACTION;
    post "/v1/runtime/apps/{page}/check" => handlers::apps::check, LOCAL_INTERACTION;
    post "/v1/runtime/apps/{page}/close" => handlers::apps::close, LOCAL_INTERACTION;

    get "/v1/runtime/plugin-center" => handlers::plugin_center::list, PENDING_PLUGINS;
    post "/v1/runtime/plugin-center/refresh" => handlers::plugin_center::refresh, PENDING_PLUGINS;
    get "/v1/runtime/plugin-center/{id}" => handlers::plugin_center::entry, PENDING_PLUGINS;
    get "/v1/runtime/plugin-center/{id}/readme" => handlers::plugin_center::readme, PENDING_PLUGINS;
    get "/v1/runtime/plugin-center/{id}/changelog" => handlers::plugin_center::changelog, PENDING_PLUGINS;
    get "/v1/runtime/plugin-center/{id}/assets" => handlers::plugin_center::image, PENDING_PLUGINS;
    get "/v1/runtime/plugin-center/{id}/download" => handlers::plugin_center::download, PENDING_PLUGINS;
    post "/v1/runtime/plugin-center/{id}/preview" => handlers::plugin_center::preview, PENDING_PLUGINS;
    post "/v1/runtime/plugin-center/{id}/install" => handlers::plugin_center::install, PENDING_PLUGINS;
    get "/v1/runtime/plugins" => handlers::base::plugins_report, Listed("plugins_report");
    post "/v1/runtime/plugins/install" => handlers::base::plugin_install, PENDING_PLUGINS;
    delete "/v1/runtime/plugins/{id}" => handlers::base::plugin_uninstall, PENDING_PLUGINS;
    post "/v1/runtime/plugins/{id}/upgrade/preview" => handlers::base::plugin_preview_upgrade, PENDING_PLUGINS;
    post "/v1/runtime/plugins/{id}/upgrade" => handlers::base::plugin_upgrade, PENDING_PLUGINS;
    post "/v1/runtime/plugins/{id}/reload" => handlers::base::plugin_reload, PENDING_PLUGINS;
    post "/v1/runtime/plugins/{id}/activate" => handlers::base::plugin_activate, PENDING_PLUGINS;
    post "/v1/runtime/plugins/{id}/deactivate" => handlers::base::plugin_deactivate, PENDING_PLUGINS;
    get "/v1/runtime/plugins/{id}/provision" => handlers::base::plugin_provision, PENDING_PLUGINS;
    post "/v1/runtime/plugins/{id}/enable" => handlers::base::plugin_enable, PENDING_PLUGINS;

    get "/v1/runtime/config" => handlers::config_view::view, Listed("config_view");

    post "/v1/runtime/config" => handlers::config::apply, Listed("config_apply");

    get "/v1/threads/{id}/skills" => handlers::base::thread_skills, Listed("thread_skills");
    post "/v1/threads/{id}/skills/refresh" => handlers::base::thread_skills_refresh, Listed("thread_skills_refresh");

    get "/v1/threads/{id}/plan" => handlers::workbench::plan, Listed("thread_plan");
    get "/v1/threads/{id}/changes" => handlers::workbench::changes, Listed("thread_changes");
    get "/v1/threads/{id}/files" => handlers::workbench::file, Listed("thread_files");
    get "/v1/threads/{id}/terminal" => handlers::workbench::terminal, Listed("thread_terminal");
    post "/v1/threads/{id}/goal/control" => handlers::workbench::control_goal, PendingReview("autonomous goal scheduling");
    get "/v1/threads/{id}/goal" => handlers::workbench::plan, Listed("thread_goal_get");
    post "/v1/threads/{id}/goal" => handlers::workbench::update_goal, Listed("thread_goal_set");
    delete "/v1/threads/{id}/goal" => handlers::workbench::clear_goal, Listed("thread_goal_clear");
    get "/v1/threads/{id}/todos" => handlers::workbench::plan, Excluded("read through thread_plan");
    post "/v1/threads/{id}/todos" => handlers::workbench::update_todos, Listed("thread_todos_set");
    delete "/v1/threads/{id}/todos" => handlers::workbench::clear_todos, Listed("thread_todos_clear");

    post "/v1/approvals/{id}" => handlers::gates::resolve_approval, Listed("approval_resolve");
    post "/v1/user-inputs/{id}" => handlers::gates::resolve_user_input, Listed("user_input_resolve");
    post "/v1/user-input/{id}" => handlers::gates::resolve_user_input, Excluded("legacy alias of user_input_resolve");

    get "/v1/memory" => handlers::memory::list, Listed("memory_list");
    post "/v1/memory" => handlers::memory::create, Listed("memory_create");
    patch "/v1/memory/{id}" => handlers::memory::update, Listed("memory_update");
    delete "/v1/memory/{id}" => handlers::memory::delete, Listed("memory_delete");
    get "/v1/memory/diagnostics" => handlers::memory::diagnostics, Listed("memory_diagnostics");

    get "/v1/child-runs" => handlers::child_runs::list, Listed("child_run_list");
    get "/v1/child-runs/{child_id}" => handlers::child_runs::get, Listed("child_run_get");
    delete "/v1/child-runs/{child_id}" => handlers::child_runs::remove, Listed("child_run_delete");
    post "/v1/child-runs/{child_id}/abort" => handlers::child_runs::abort, Listed("child_run_abort");
    post "/v1/child-runs/{child_id}/steer" => handlers::child_runs::steer, Listed("child_run_steer");
    post "/v1/child-runs/{child_id}/resume" => handlers::child_runs::resume, Listed("child_run_resume");
    get "/v1/child-runs/{child_id}/thread" => handlers::child_runs::thread, Listed("child_run_thread");
    get "/v1/child-runs/{child_id}/events" => handlers::child_runs::events, Listed("child_run_events");

    post "/v1/sessions/{id}/resume-thread" => handlers::sessions::resume_thread, Listed("session_resume_thread");

    get "/v1/schedules" => handlers::schedules::list, Listed("schedule_list");
    post "/v1/schedules" => handlers::schedules::create, Listed("schedule_create");
    patch "/v1/schedules/{id}" => handlers::schedules::update, Listed("schedule_update");
    delete "/v1/schedules/{id}" => handlers::schedules::delete, Listed("schedule_delete");
    post "/v1/schedules/{id}/run" => handlers::schedules::run, Listed("schedule_run");

    get "/v1/im/channels" => handlers::im::list, PENDING_IM;
    post "/v1/im/channels" => handlers::im::create, PENDING_IM;
    patch "/v1/im/channels/{id}" => handlers::im::update, PENDING_IM;
    delete "/v1/im/channels/{id}" => handlers::im::delete, PENDING_IM;
    post "/v1/im/channels/{id}/verify" => handlers::im::verify, PENDING_IM;
    get "/v1/im/bindings" => handlers::im::bindings, PENDING_IM;
    post "/v1/im/weixin/login/start" => handlers::im::weixin_login_start, PENDING_IM;
    get "/v1/im/weixin/login/wait" => handlers::im::weixin_login_wait, PENDING_IM;

    get "/v1/subagents/config" => handlers::subagents::view, Listed("subagents_view");
    post "/v1/subagents/config" => handlers::subagents::configure, Listed("subagents_configure");

    post "/v1/runtime/model-providers" => handlers::pending::model_providers, STUB;
    post "/v1/runtime/tuning" => handlers::pending::tuning, STUB;
    post "/v1/connector-env" => handlers::pending::connector_env, STUB;
    delete "/v1/child-runs/{child_id}/cleanup" => handlers::pending::child_runs, STUB;
};

/// Test a candidate `&McpToolDoc` against the registered protected operations.
/// Returns `bool`, defaulting to false for unknown, excluded and pending bindings.
pub(crate) fn is_discoverable(tool: &McpToolDoc) -> bool {
    UPLOAD
        .iter()
        .chain(PROTECTED)
        .any(|route| route.advertises(tool))
}

fn mount(routes: &[Operation]) -> Router<AppState> {
    routes.iter().fold(Router::new(), |router, route| {
        router.route(route.path, (route.bind)())
    })
}

/// Build the HTTP router with mandatory auth on all protected services.
/// Takes the runtime `state: AppState` and returns an Axum `Router`.
pub fn router(state: AppState) -> Router {
    let open = mount(OPEN);
    let protected = mount(PROTECTED).merge(attachment_upload(&state)).layer(
        axum::middleware::from_fn_with_state(state.clone(), require_token),
    );

    open.merge(protected)
        .layer(desktop_cors())
        .layer(axum::middleware::from_fn(
            crate::api::middleware::declare_utf8_charset,
        ))
        .with_state(state)
}

const ATTACHMENT_JSON_OVERHEAD_BYTES: usize = 64 * 1024;

fn attachment_upload(state: &AppState) -> Router<AppState> {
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

    mount(UPLOAD).layer(DefaultBodyLimit::max(max_body_bytes))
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

#[cfg(test)]
mod discovery_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{HeaderValue, Request, StatusCode};
    use axum::routing::get;
    use tower::ServiceExt;

    #[test]
    fn protected_routes_compile_into_a_router() {
        // Construction alone proves every path string is well formed for axum.
        let _ = mount(PROTECTED);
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
