//! Trusted host orchestration for an explicitly opened, skill-bound Code session.
use super::Session;
use crate::state::AppState;
use ark_common::{ArkError, Result, RunId, TurnId};
use ark_contract::{
    CodeRunDetail, CodeRunRequest, CodeRunResponse, CodeRunSummary, ItemKind, ItemStatus,
    RuntimeEvent, ThreadItem,
};
use ark_ports::{AppCode, CancelToken};
use futures::FutureExt;
use record::{Intake, Run};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

mod agent;
mod files;
mod record;
#[cfg(test)]
mod tests;
mod verify;
mod workflow;

#[derive(Default)]
pub(crate) struct Sessions(Mutex<Book>);

#[derive(Default)]
struct Book {
    loaded: bool,
    records: BTreeMap<RunId, (String, CodeRunSummary)>,
    live: BTreeMap<RunId, (PathBuf, CancelToken)>,
}

fn identifier(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        && files::check_name(value).is_ok()
}

fn valid_text(value: Option<String>, max: usize) -> Result<String> {
    value
        .filter(|s| !s.trim().is_empty() && s.chars().count() <= max && !s.contains('\0'))
        .ok_or_else(|| ArkError::validation("invalid text or length"))
}

fn intake(state: &AppState, request: CodeRunRequest, code: &AppCode) -> Result<Intake> {
    let ticket = valid_text(request.ticket, 64)?;
    let text = valid_text(request.intake, 4000)?;
    let command = valid_text(request.test_command, 512)?;
    if !identifier(&ticket)
        || command
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    {
        return Err(ArkError::validation("invalid ticket or test command"));
    }
    let path = valid_text(request.workspace, 4096)?;
    let service = state
        .base
        .workspace
        .as_ref()
        .ok_or_else(|| ArkError::validation("workspace service unavailable"))?;
    let workspace = service.validate(&path)?.canonicalize()?;
    if ark_common::path::normalize(&path)
        != ark_common::path::normalize(&workspace.to_string_lossy())
    {
        return Err(ArkError::validation(
            "select the canonical project directory, not an alias",
        ));
    }
    if !workspace.is_dir()
        || workspace.parent().is_none()
        || state.data_dir.canonicalize()?.starts_with(&workspace)
        || workspace.starts_with(state.data_dir.canonicalize()?)
    {
        return Err(ArkError::validation(
            "select a project outside the runtime data directory",
        ));
    }
    let path = files::location(&workspace, &format!("{}/{ticket}", code.run_directory))?;
    if path.try_exists()? {
        return Err(ArkError::conflict("ticket already exists"));
    }
    Ok(Intake {
        workspace,
        ticket,
        text,
        command,
    })
}

impl Book {
    fn load(&mut self, home: &Path) -> Result<()> {
        if self.loaded {
            return Ok(());
        }
        std::fs::create_dir_all(home)?;
        for file in std::fs::read_dir(home)? {
            let file = file?.path();
            if file.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            let Some(id) = file
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.parse().ok())
            else {
                continue;
            };
            match Run::read(home, id) {
                Ok(run) => {
                    self.records.insert(id, (run.plugin, run.detail.summary));
                }
                Err(e) => tracing::warn!("skipping unreadable code run {id}: {e}"),
            }
        }
        self.loaded = true;
        Ok(())
    }

    fn summary(&self, mut s: CodeRunSummary) -> CodeRunSummary {
        if s.status == "running" && !self.live.contains_key(&s.id) {
            s.status = "paused".into()
        }
        s
    }

    fn reply(&self, plugin: &str, code: &AppCode, run: Option<Run>) -> CodeRunResponse {
        let mut runs: Vec<_> = self
            .records
            .values()
            .filter(|(owner, _)| owner == plugin)
            .map(|(_, s)| self.summary(s.clone()))
            .collect();
        runs.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        let detail = run.map(|run| {
            let changes = files::changes(&run.original, &run.expected);
            let mut d = run.detail;
            if !changes.is_empty() {
                d.documents.insert("changes.diff".into(), changes);
            }
            d.summary = self.summary(d.summary);
            if run.test_started.is_some() && d.summary.status != "running" {
                d.error = Some("test outcome unknown".into());
            }
            d.rebind = code.digest != run.digest && d.summary.status != "completed";
            d
        });
        CodeRunResponse { runs, detail }
    }

    fn save(&mut self, home: &Path, run: &mut Run) -> Result<()> {
        run.persist(home)?;
        let s = run.detail.summary.clone();
        self.records.insert(s.id, (run.plugin.clone(), s));
        Ok(())
    }

    fn publish(&mut self, home: &Path, run: &mut Run) -> Result<()> {
        // A crash after saving but before the mirror is fully exported
        // leaves an intent for this exact revision in trusted storage.
        let marker = run.export_marker(home);
        ark_common::write_json_file(&marker, &run.detail.summary.revision)?;
        self.save(home, run)?;
        run.export()?;
        std::fs::remove_file(marker)?;
        Ok(())
    }

    fn available(&self, workspace: &Path) -> Result<()> {
        if self
            .live
            .values()
            .any(|(p, _)| p.starts_with(workspace) || workspace.starts_with(p))
        {
            return Err(ArkError::conflict(
                "another code run is active for this workspace",
            ));
        }
        Ok(())
    }
}

pub(crate) async fn request(
    state: AppState,
    session: Arc<Session>,
    req: CodeRunRequest,
) -> Result<CodeRunResponse> {
    session.require("code.session")?;
    let code = session
        .page
        .code
        .clone()
        .ok_or_else(|| ArkError::validation("missing code skill"))?;
    let plugin = &session.page.plugin_id;
    let home = state.data_dir.join("code-runs");
    let mut book = state.apps.code_runs.0.lock().await;
    book.load(&home)?;
    let mut run = match req.action.as_str() {
        "list" => return Ok(book.reply(plugin, &code, None)),
        "create" => {
            let input = intake(&state, req, &code)?;
            book.available(&input.workspace)?;
            let path = ark_common::path::strip_verbatim(&input.workspace.to_string_lossy());
            let thread = crate::service::create_thread(&state, &input.ticket, Some(&path)).await?;
            Run::new(input, plugin.clone(), &code, thread.thread_id)
        }
        _ => {
            let id = req
                .id
                .ok_or_else(|| ArkError::validation("run id required"))?;
            if !book
                .records
                .get(&id)
                .is_some_and(|(owner, _)| owner == plugin)
            {
                return Err(ArkError::not_found("unknown code run"));
            }
            let mut run = Run::read(&home, id)?;
            if run.plugin != *plugin {
                return Err(ArkError::not_found("unknown code run"));
            }
            if req.action == "pause" {
                if let Some((_, token)) = book.live.get(&id) {
                    token.cancel()
                }
                return Ok(book.reply(plugin, &code, Some(run)));
            }
            if req.action == "detail" {
                return Ok(book.reply(plugin, &code, Some(run)));
            }
            book.available(&run.root())?;
            run.reconcile_export(&home)?;
            run.detail.summary = book.summary(run.detail.summary);
            run.decide(req, &code)?;
            run
        }
    };
    session.require("code.session")?;
    if state.is_shutting_down() {
        return Err(ArkError::conflict("shutting down"));
    }
    let id = run.detail.summary.id;
    let cancel = CancelToken::new();
    let lease = ThreadLease::acquire(&state, run.detail.thread_id, cancel.clone()).await?;
    session.require("code.session")?;
    book.publish(&home, &mut run)?;
    book.live.insert(id, (run.root(), cancel.clone()));
    let reply = book.reply(plugin, &code, Some(run.clone()));
    drop(book);
    tokio::spawn(
        Worker {
            state,
            session,
            code,
            _lease: lease,
            home,
            cancel,
        }
        .supervise(run),
    );
    Ok(reply)
}

// A reserved slot excludes normal turns, rewind, and thread deletion. The
// application has its own progress endpoint and never accepts Code steering.
struct ThreadLease {
    registry: Arc<crate::state::TurnRegistry>,
    thread: ark_common::ThreadId,
    turn: TurnId,
}

impl ThreadLease {
    async fn acquire(
        state: &AppState,
        thread: ark_common::ThreadId,
        cancel: CancelToken,
    ) -> Result<Self> {
        let turn = TurnId::new();
        let _gate = state.workspace_gate.lock().await;
        state
            .turns
            .try_reserve(thread, turn, cancel)
            .ok_or_else(|| ArkError::conflict("code thread is busy"))?;
        Ok(Self {
            registry: state.turns.clone(),
            thread,
            turn,
        })
    }
}

impl Drop for ThreadLease {
    fn drop(&mut self) {
        self.registry.release(self.thread, self.turn);
    }
}

struct Worker {
    _lease: ThreadLease,
    state: AppState,
    session: Arc<Session>,
    code: Arc<AppCode>,
    home: PathBuf,
    cancel: CancelToken,
}

impl Worker {
    fn check(&self) -> Result<()> {
        self.session.require("code.session")?;
        if self.cancel.is_cancelled() || self.state.is_shutting_down() {
            return Err(ArkError::conflict("code session paused"));
        }
        Ok(())
    }

    async fn supervise(self, mut run: Run) {
        let id = run.detail.summary.id;
        let result = std::panic::AssertUnwindSafe(self.drive(&mut run))
            .catch_unwind()
            .await;
        let mut book = self.state.apps.code_runs.0.lock().await;
        if !matches!(result, Ok(Ok(()))) {
            // Recover from the last durable version, never a partially processed proposal.
            if let Ok(mut saved) = Run::read(&self.home, id) {
                match result {
                    _ if saved.detail.summary.status != "running" => {
                        tracing::warn!("interrupted Code export for {id}");
                        book.live.remove(&id);
                        return;
                    }
                    _ if saved.test_started.is_some() => saved.block("test outcome unknown"),
                    _ if self.check().is_err() => saved.detail.summary.status = "paused".into(),
                    Ok(Err(error)) => saved.block(&error.message),
                    _ => saved.block("interrupted stage"),
                }
                if let Err(e) = book
                    .save(&self.home, &mut saved)
                    .and_then(|_| saved.export_status())
                {
                    tracing::error!("failed to record code run interruption {id}: {e}");
                }
            }
        }
        book.live.remove(&id);
    }

    async fn notice(&self, run: &Run) -> Result<()> {
        let s = &run.detail.summary;
        let thread_id = run.detail.thread_id;
        let turn_id = TurnId::new();
        let mut item = ThreadItem::new(turn_id, ItemKind::Notice).with_text(format!(
            "{} · {} · {} · {}/{} · {}",
            s.ticket,
            s.stage,
            s.status,
            s.task_index,
            s.task_count,
            run.directory.to_owned() + "/" + &s.ticket
        ));
        item.status = ItemStatus::Completed;
        self.state
            .store
            .append_event(
                thread_id,
                RuntimeEvent::ItemCompleted {
                    seq: 0,
                    thread_id,
                    turn_id,
                    timestamp: chrono::Utc::now(),
                    item,
                },
            )
            .await?;
        Ok(())
    }

    async fn drive(&self, run: &mut Run) -> Result<()> {
        while run.detail.summary.status == "running" {
            self.check()?;
            self.notice(run).await?;
            run.check_inputs()?;
            let meta = self.state.store.get_thread(run.detail.thread_id).await?;
            if meta.archived
                || meta.runtime.workspace.as_deref()
                    != Some(&ark_common::path::normalize(&run.detail.workspace))
            {
                return Err(ArkError::conflict("code thread unavailable or changed"));
            }
            self.check()?;
            if !run.pending.is_empty()
                || (run.result_path.is_some() && run.detail.summary.stage != "verify")
            {
                files::apply(run, || self.check())?;
            } else {
                files::compare(&run.root(), &run.expected)?;
                let result = tokio::select! {
                    biased;
                    _=self.cancel.cancelled()=>return Err(ArkError::conflict("paused")),
                    _=self.session.ended()=>return Err(ArkError::conflict("application closed")),
                    _=self.state.shutdown_started()=>return Err(ArkError::conflict("shutting down")),
                    outcome=tokio::time::timeout(Duration::from_secs(900),self.execute(run))=>outcome,
                };
                self.check()?;
                result.map_err(|_| ArkError::conflict("code stage timed out"))??;
            }
            self.check()?;
            run.check_previous_inputs(&self.home)?;
            let mut book = self.state.apps.code_runs.0.lock().await;
            self.check()?;
            if run.detail.summary.status == "completed" {
                files::compare(&run.root(), &run.expected)?;
            }
            book.publish(&self.home, run)?;
        }
        // Reporting is secondary. A failed UI notice must never reopen a
        // completed run or turn an approval into an executable paused stage.
        if let Err(error) = self.notice(run).await {
            tracing::warn!("could not post final Code notice: {error}");
        }
        Ok(())
    }

    async fn execute(&self, run: &mut Run) -> Result<()> {
        if run.detail.summary.stage == "verify" {
            // A command can have side effects. Commit intent before spawning
            // so a crash cannot make a normal resume run it a second time.
            run.test_started = Some(run.detail.summary.revision);
            self.state
                .apps
                .code_runs
                .0
                .lock()
                .await
                .save(&self.home, run)?;
            self.check()?;
            let (ok, output) = verify::test(run).await?;
            run.test_started = None;
            files::compare(&run.root(), &run.expected)?;
            run.verified(ok, output)
        } else {
            let answer = agent::invoke(&self.state, &self.code, run, self.cancel.clone()).await?;
            files::compare(&run.root(), &run.expected)?;
            run.accept(answer)
        }
    }
}
