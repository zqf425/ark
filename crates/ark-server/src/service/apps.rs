//! An instance belongs to one open host view and one live registration.
//! Only host-held sessions contain URLs, prompts or a cancellation handle.
use crate::service::plugin_agent;
use crate::state::AppState;
use ark_common::{ArkError, Result, RunId};
use ark_contract::{PluginAppRunRequest, PluginAppTask, PluginAppView};
use ark_ports::{AppPage, CancelToken};
use futures::FutureExt;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

pub(crate) mod code;
mod sources;
#[cfg(test)]
mod tests;

#[derive(Default)]
pub(crate) struct AppSessions {
    pages: Mutex<BTreeMap<RunId, Arc<Session>>>,
    code_runs: code::Sessions,
}

pub(crate) struct Session {
    page_id: String,
    page: AppPage,
    closed: CancelToken,
    expires: Instant,
    active: Mutex<Active>,
}

#[derive(Default)]
struct Active {
    task: Option<Arc<Task>>,
    sources: BTreeMap<RunId, String>,
    read_cancel: CancelToken,
    reads: VecDeque<Instant>,
    runs: VecDeque<Instant>,
}

pub(crate) struct Task {
    id: RunId,
    cancel: CancelToken,
    updates: watch::Sender<PluginAppTask>,
}

impl AppSessions {
    pub(crate) fn open(&self, page_id: String, page: AppPage) -> Result<PluginAppView> {
        let mut sessions = self.pages.lock().unwrap_or_else(|p| p.into_inner());
        sessions.retain(|_, s| s.live());
        if sessions.len() >= 32 || page.revoked.is_cancelled() {
            return Err(ArkError::conflict(
                "application unavailable or too many open views",
            ));
        }
        let instance = RunId::new();
        let view = PluginAppView {
            instance,
            html: page.html.to_string(),
            permissions: page.permissions.clone(),
            actions: page.actions.keys().cloned().collect(),
            plugin_id: page.plugin_id.clone(),
        };
        sessions.insert(
            instance,
            Arc::new(Session {
                page_id,
                page,
                closed: CancelToken::new(),
                expires: Instant::now() + Duration::from_secs(3600),
                active: Mutex::default(),
            }),
        );
        Ok(view)
    }

    pub(crate) fn get(&self, page: &str, id: RunId) -> Result<Arc<Session>> {
        let mut sessions = self.pages.lock().unwrap_or_else(|p| p.into_inner());
        sessions.retain(|_, s| s.live());
        sessions
            .get(&id)
            .filter(|s| s.page_id == page)
            .cloned()
            .ok_or_else(|| {
                ArkError::not_found("application session inactive").with_detail("app_inactive")
            })
    }

    pub(crate) fn close(&self, page: &str, id: RunId) {
        let mut sessions = self.pages.lock().unwrap_or_else(|p| p.into_inner());
        if sessions.get(&id).is_some_and(|s| s.page_id == page) {
            if let Some(session) = sessions.remove(&id) {
                session.closed.cancel();
            }
        }
    }
}

fn consume(times: &mut VecDeque<Instant>, limit: usize) -> Result<()> {
    let now = Instant::now();
    times.retain(|t| now.duration_since(*t) < Duration::from_secs(60));
    if times.len() >= limit {
        return Err(ArkError::conflict("application rate limit reached"));
    }
    times.push_back(now);
    Ok(())
}

impl Active {
    fn reset_sources(&mut self) {
        std::mem::take(&mut self.read_cancel).cancel();
        self.sources.clear();
    }
}

impl Session {
    pub(crate) fn cancel_reads(&self) {
        self.active
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .reset_sources();
    }

    fn live(&self) -> bool {
        !self.closed.is_cancelled()
            && !self.page.revoked.is_cancelled()
            && Instant::now() < self.expires
    }

    pub(crate) async fn ended(&self) {
        tokio::select! {
            _ = self.page.revoked.cancelled() => {}
            _ = self.closed.cancelled() => {}
            _ = tokio::time::sleep_until(self.expires.into()) => {}
        }
    }

    fn require(&self, permission: &str) -> Result<()> {
        if self.live() && self.page.permissions.iter().any(|p| p == permission) {
            Ok(())
        } else {
            Err(ArkError::validation("application permission denied"))
        }
    }

    pub(crate) fn task(&self, id: RunId) -> Result<Arc<Task>> {
        self.active
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .task
            .as_ref()
            .filter(|t| t.id == id)
            .cloned()
            .ok_or_else(|| ArkError::not_found("unknown application task"))
    }

    pub(crate) fn start(
        self: Arc<Self>,
        state: AppState,
        request: PluginAppRunRequest,
    ) -> Result<PluginAppTask> {
        self.require("agent.run")?;
        let action = self
            .page
            .actions
            .get(&request.action)
            .ok_or_else(|| ArkError::validation("unknown application action"))?;
        let input = request.input.to_string();
        if !request.input.is_object() || input.len() > 8192 || state.is_shutting_down() {
            return Err(ArkError::validation(
                "invalid input or server shutting down",
            ));
        }
        let prompt = format!("{}\n\nApplication input (JSON):\n{input}", action.prompt);
        let query = request
            .input
            .get("query")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        let search = action.search;
        if search
            && (query.is_empty()
                || query.chars().count() > 256
                || query.chars().any(char::is_control))
        {
            return Err(ArkError::validation("a bounded search query is required"));
        }
        let initial = PluginAppTask {
            task_id: RunId::new(),
            phase: "starting".into(),
            text: None,
            sources: vec![],
            error: None,
        };
        let task = Arc::new(Task {
            id: initial.task_id,
            cancel: CancelToken::new(),
            updates: watch::channel(initial.clone()).0,
        });
        {
            let mut active = self.active.lock().unwrap_or_else(|p| p.into_inner());
            if active.task.as_ref().is_some_and(|old| !old.terminal()) {
                return Err(ArkError::conflict("application already running"));
            }
            consume(&mut active.runs, 8)?;
            active.reset_sources();
            active.task = Some(task.clone());
        }
        tokio::spawn(async move {
            let run = self.execute(&state, &task, prompt, search, query);
            if std::panic::AssertUnwindSafe(run)
                .catch_unwind()
                .await
                .is_err()
            {
                task.finish("failed", Some("application task failed".into()));
            }
        });
        Ok(initial)
    }

    async fn execute(
        &self,
        state: &AppState,
        task: &Arc<Task>,
        prompt: String,
        search: bool,
        query: String,
    ) {
        let progress = {
            let task = task.clone();
            Arc::new(move |phase: String| {
                task.updates.send_if_modified(|status| {
                    if terminal(&status.phase) {
                        return false;
                    }
                    status.phase = phase.clone();
                    true
                });
            })
        };
        let run = plugin_agent::run(state, prompt, search, query, task.cancel.clone(), progress);
        let result = tokio::select! {
            biased;
            _ = self.ended() => return task.cancel(),
            _ = state.shutdown_started() => return task.cancel(),
            _ = task.cancel.cancelled() => return task.cancel(),
            _ = tokio::time::sleep(Duration::from_secs(120)) => {
                task.cancel.cancel();
                return task.finish("failed", Some("application timeout".into()));
            },
            result = run => result,
        };
        if !self.live() || task.cancel.is_cancelled() {
            return task.cancel();
        }
        match result {
            Err(error) => task.finish("failed", Some(error.message.chars().take(240).collect())),
            Ok(output) => {
                let mut active = self.active.lock().unwrap_or_else(|p| p.into_inner());
                if !active.task.as_ref().is_some_and(|t| t.id == task.id) {
                    return;
                }
                task.updates.send_if_modified(|status| {
                    if terminal(&status.phase) {
                        return false;
                    }
                    status.sources = output
                        .sources
                        .into_iter()
                        .take(24)
                        .filter_map(|src| active.issue(&src.url, &src.title))
                        .collect();
                    status.text = Some(output.text.chars().take(16_384).collect());
                    status.phase = "completed".into();
                    true
                });
            }
        }
    }
}

pub(crate) fn terminal(phase: &str) -> bool {
    matches!(phase, "completed" | "cancelled" | "failed")
}

impl Task {
    fn terminal(&self) -> bool {
        terminal(&self.updates.borrow().phase)
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<PluginAppTask> {
        self.updates.subscribe()
    }

    pub(crate) fn cancel(&self) {
        self.cancel.cancel();
        self.finish("cancelled", None);
    }

    fn finish(&self, phase: &str, error: Option<String>) {
        self.updates.send_if_modified(|status| {
            if terminal(&status.phase) {
                return false;
            }
            status.phase = phase.to_string();
            status.error = error;
            true
        });
    }
}
