//! `RuntimeCore`: the mutable state machine behind one delegation runtime.
//!
//! Prepare/resume/execute/record/publish live here so the public facade in the
//! parent module stays readable. Field access is inherited from the parent
//! module, which owns the struct; only the entry points the facade calls are
//! `pub(super)`.

use ark_common::ChildRunStatus;
use ark_contract::item::ItemKind;

use super::*;

// A queued abort never reaches the reactor. Later queued resumes only carry
// their corrections, so recover the task from the initial dispatch.
fn unstarted_task(records: Vec<ChildRunRecord>, child: ChildId) -> Option<String> {
    use ChildRunStatus::{Completed, Queued, Running};

    let mut runs = records.into_iter().filter(|run| run.child_id == child);
    let first = runs.next()?;
    if first.status != Queued
        || first.resume_count.unwrap_or_default() != 0
        || runs.any(|run| matches!(run.status, Running | Completed))
    {
        return None;
    }
    first.prompt.filter(|prompt| !prompt.trim().is_empty())
}

impl RuntimeCore {
    pub(super) fn lock_handles(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<ChildId, Arc<RunningChild>>> {
        self.handles.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn lock_known(&self) -> std::sync::MutexGuard<'_, HashMap<ChildId, ChildRunRecord>> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn lock_prepared(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<ChildId, PreparedChild>> {
        self.prepared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn remove_handle(&self, child: ChildId, handle: &Arc<RunningChild>) {
        super::remove_handle_if_current(&self.handles, child, handle);
    }

    /// Take every prepared run that no task has claimed yet.
    ///
    /// `run_child` removes its entry when it claims a run, so the map contains
    /// exactly the parked children that have no worker to observe an abort.
    pub(super) fn take_unclaimed_prepared(&self) -> Vec<PreparedChild> {
        std::mem::take(&mut *self.lock_prepared())
            .into_values()
            .collect()
    }

    pub(super) fn lock_deleted(&self) -> std::sync::MutexGuard<'_, HashSet<ChildId>> {
        self.deleted.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_deleted(&self, child: ChildId) -> bool {
        self.lock_deleted().contains(&child)
    }

    /// Return the Arc<RunningChild> for this &PreparedChild. A parked run
    /// already owns its tokens. Direct resumes can overlap the previous
    /// run's completion callback, so a matching child id alone is insufficient.
    pub(super) fn install_handle(&self, prepared: &PreparedChild) -> Arc<RunningChild> {
        let child_id = prepared.record.child_id;
        let ctx = &prepared.ctx;
        let mut handles = self.lock_handles();
        if let Some(current) = handles.get(&child_id) {
            if Arc::ptr_eq(&current.cancel, &ctx.cancel) && Arc::ptr_eq(&current.steer, &ctx.steer)
            {
                return Arc::clone(current);
            }
        }
        let handle = Arc::new(RunningChild {
            child_id,
            parent_thread_id: prepared.record.parent_thread_id,
            parent_turn_id: ctx.parent_turn_id,
            cancel: Arc::clone(&ctx.cancel),
            steer: Arc::clone(&ctx.steer),
        });
        handles.insert(child_id, Arc::clone(&handle));
        handle
    }

    /// Install a cancel/steer handle before durable prepare I/O finishes.
    fn arm_handle(&self, ctx: &ChildTurnContext) -> Arc<RunningChild> {
        let handle = Arc::new(RunningChild {
            child_id: ctx.child_id,
            parent_thread_id: ctx.parent_thread_id,
            parent_turn_id: ctx.parent_turn_id,
            cancel: Arc::clone(&ctx.cancel),
            steer: Arc::clone(&ctx.steer),
        });
        self.lock_handles()
            .insert(ctx.child_id, Arc::clone(&handle));
        handle
    }

    pub(super) async fn abort_prepared(&self, record: ChildRunRecord, handle: &Arc<RunningChild>) {
        let id = record.child_id;
        handle.abort();
        let finished = self
            .finish(record, ChildTurnReport::aborted("aborted during prepare"))
            .await;
        // A new resume may already have installed its own handle during publication.
        self.remove_handle(id, handle);
        self.settled.notify_waiters();
        if let Ok(finished) = finished {
            self.publish_finished_completion(&finished).await;
        }
    }

    async fn accept_queued(
        &self,
        record: ChildRunRecord,
        ctx: ChildTurnContext,
        policy: SubagentPolicy,
        handle: Arc<RunningChild>,
    ) -> Result<PreparedChild> {
        let child_id = record.child_id;
        self.lock_known().insert(child_id, record.clone());
        self.publish_activity(&record).await;
        if ctx.cancel.is_cancelled() {
            self.abort_prepared(record, &handle).await;
            return Err(ArkError::conflict(format!(
                "child run {child_id} was aborted during prepare"
            )));
        }
        Ok(PreparedChild {
            record,
            ctx,
            policy,
        })
    }

    /// Create the child session and its `queued` record.
    ///
    /// This is the only place a child id is minted, so depth policy, directory
    /// creation and the first log record can never drift apart.
    pub(super) async fn prepare(
        &self,
        request: SubagentRequest,
        notify_parent: bool,
    ) -> Result<PreparedChild> {
        let policy = self.policy.policy();
        if !policy.enabled {
            return Err(ArkError::new(
                ArkErrorCode::Conflict,
                "sub-agents are disabled; enable them in Settings to delegate",
            ));
        }
        let prompt = request.prompt.trim().to_string();
        if prompt.is_empty() {
            return Err(ArkError::validation(
                "delegate_task requires a non-empty prompt",
            ));
        }

        // Resume path: continue an interrupted run on its original session.
        if let Some(child_id) = request.resume_child_id {
            return self
                .prepare_resume(child_id, request, prompt, policy, notify_parent)
                .await;
        }

        let child_id = ChildId::new();
        let label = if request.label.trim().is_empty() {
            default_label(&prompt)
        } else {
            request.label.trim().to_string()
        };
        let mut ctx = child_context(&request, child_id, prompt.clone());
        // Arm the cancel handle before directory/log I/O so a parent-turn
        // interrupt during prepare can still reach this child.
        let handle = self.arm_handle(&ctx);
        if let Err(err) = self.executor.bind_child(&mut ctx).await {
            self.remove_handle(child_id, &handle);
            return Err(err);
        }
        // Enforces the depth policy: a child of a child is refused here.
        if let Err(err) = self
            .store
            .create_child_run(request.parent_thread_id, child_id, &label)
            .await
        {
            self.remove_handle(child_id, &handle);
            return Err(err);
        }

        let mut record = ChildRunRecord::queued(
            child_id,
            request.parent_thread_id,
            request.parent_turn_id,
            label,
            Utc::now(),
        );
        record.prompt = Some(prompt);
        record.model = ctx.model.clone();
        record.provider_id = ctx.provider_id.clone();
        record.autonomy = ctx.autonomy.clone();
        record.notify_parent = notify_parent;
        if let Err(err) = self.store.append_child_run(record.clone()).await {
            self.remove_handle(child_id, &handle);
            return Err(err);
        }
        self.accept_queued(record, ctx, policy, handle).await
    }

    async fn prepare_resume(
        &self,
        child_id: ChildId,
        request: SubagentRequest,
        prompt: String,
        policy: SubagentPolicy,
        notify_parent: bool,
    ) -> Result<PreparedChild> {
        // Claim the resume atomically. Every resume reads `known`, so doing the
        // "not active" check and inserting the new `queued` record under one
        // lock makes the loser see an active placeholder and refuse before it
        // can append a second row with the same `resume_count` (DL-01).
        let (existing, mut record) = {
            let mut known = self.lock_known();
            if self.is_deleted(child_id) {
                return Err(ArkError::not_found(format!(
                    "child run not found: {child_id}"
                )));
            }
            let existing = known
                .get(&child_id)
                .cloned()
                .ok_or_else(|| ArkError::not_found(format!("child run not found: {child_id}")))?;
            if existing.parent_thread_id != request.parent_thread_id {
                // Ownership is decided by the authoritative log, never by the caller.
                return Err(ArkError::not_found(format!(
                    "child run not found: {child_id}"
                )));
            }
            if existing.is_active() {
                return Err(ArkError::conflict(format!(
                    "child run {child_id} is still {} and cannot be resumed",
                    existing.status.as_str()
                )));
            }
            if existing.status == ark_common::ChildRunStatus::Completed {
                return Err(ArkError::conflict(format!(
                    "child run {child_id} already completed; nothing to resume"
                )));
            }
            let resume_count = existing.resume_count.unwrap_or(0) + 1;
            let mut record = existing.clone();
            record.status = ark_common::ChildRunStatus::Queued;
            record.ended_at = None;
            record.error = None;
            record.summary = None;
            record.resume_count = Some(resume_count);
            record.prompt = Some(prompt.clone());
            // A provider-only switch must not inherit the previous provider's
            // model id: `resolve_for_model` would reject that pair.
            let provider_changed =
                request.provider_id.is_some() && request.provider_id != existing.provider_id;
            record.provider_id = request.provider_id.clone().or(existing.provider_id.clone());
            record.model = request.model.clone().or_else(|| {
                if provider_changed {
                    None
                } else {
                    existing.model.clone()
                }
            });
            record.autonomy = request.autonomy.clone().or(existing.autonomy.clone());
            record.notify_parent = notify_parent;
            // Reserve before the awaited append: `known` now reports `queued`.
            known.insert(child_id, record.clone());
            (existing, record)
        };

        // The durable append is the point of no return. On failure, restore only
        // our own placeholder so a concurrent destroy is not undone and the
        // child remains resumable instead of being stuck at `queued`.
        let mut ctx = ChildTurnContext {
            child_id,
            parent_thread_id: request.parent_thread_id,
            parent_turn_id: request.parent_turn_id,
            prompt,
            workspace: request.workspace.map(std::path::PathBuf::from),
            model: record.model.clone(),
            provider_id: record.provider_id.clone(),
            autonomy: record.autonomy.clone(),
            interactive: false,
            cancel: Arc::new(ark_ports::CancelToken::new()),
            steer: Arc::new(ark_ports::SteerQueue::new()),
        };
        let handle = self.arm_handle(&ctx);
        let reserved = record.clone();
        let result = async {
            self.executor.bind_child(&mut ctx).await?;
            record.model = ctx.model.clone();
            record.provider_id = ctx.provider_id.clone();
            record.autonomy = ctx.autonomy.clone();
            self.store.append_child_run(record.clone()).await
        }
        .await;
        if let Err(err) = result {
            let mut known = self.lock_known();
            if known.get(&child_id) == Some(&reserved) {
                known.insert(child_id, existing);
            }
            self.remove_handle(child_id, &handle);
            return Err(err);
        }
        self.accept_queued(record, ctx, policy, handle).await
    }

    /// Run a prepared child to a terminal state, enforcing the budget.
    ///
    /// Two invariants hold on **every** exit path, including a panicking
    /// executor: the control handle and the `active` counter are released, and
    /// the run reaches a terminal record.
    /// Run one PreparedChild using its Arc<RunningChild> and return Result<SubagentOutcome>.
    pub(super) async fn execute(
        &self,
        prepared: PreparedChild,
        handle: Arc<RunningChild>,
    ) -> Result<SubagentOutcome> {
        let PreparedChild {
            mut record,
            ctx,
            policy,
        } = prepared;
        let child = record.child_id;
        let limit = policy.max_concurrency.max(1);
        let max_queued = policy.max_queued;

        let cancel = Arc::clone(&ctx.cancel);

        // Claim a slot, but let an abort win while we wait. Dropping a pending
        // acquire is safe: the gate skips waiters whose receiver went away.
        let acquire = self.slot_gate.acquire(limit as usize, max_queued as usize);
        tokio::pin!(acquire);
        let guard = tokio::select! {
            acquired = &mut acquire => match acquired {
                Ok(guard) => guard,
                Err(err) => {
                    self.remove_handle(child, &handle);
                    // Never leave the `queued` record behind: a saturated budget
                    // is a caller-visible conflict, not a run that still waits.
                    let finished = self
                        .finish(record, ChildTurnReport::failed(err.message.clone()))
                        .await;
                    if let Ok(finished) = finished {
                        self.publish_finished_completion(&finished).await;
                    }
                    self.settled.notify_waiters();
                    return Err(err);
                }
            },
            _ = cancel.cancelled() => {
                self.remove_handle(child, &handle);
                let aborted = self
                    .finish(
                        record,
                        ChildTurnReport::aborted("aborted while waiting for a slot"),
                    )
                    .await?;
                self.publish_finished_completion(&aborted).await;
                self.settled.notify_waiters();
                return Ok(outcome_of(&aborted));
            }
        };
        self.active.fetch_add(1, Ordering::Relaxed);
        // Releases the handle and the counter on every path, including unwind.
        let slot = RunSlot {
            handles: Arc::clone(&self.handles),
            active: Arc::clone(&self.active),
            child,
            handle,
        };

        let finished = match self.run_in_slot(&mut record, ctx).await {
            Ok(report) => self.finish(record, report).await,
            Err(err) => {
                // A failed context read or running append must not strand a queued run.
                let finished = self
                    .finish(record, ChildTurnReport::failed(err.message.clone()))
                    .await;
                drop(slot);
                drop(guard);
                if let Ok(finished) = finished {
                    self.publish_finished_completion(&finished).await;
                }
                self.settled.notify_waiters();
                return Err(err);
            }
        };
        drop(slot);
        drop(guard);
        self.settled.notify_waiters();
        let finished = finished?;
        self.publish_finished_completion(&finished).await;
        Ok(outcome_of(&finished))
    }

    async fn run_in_slot(
        &self,
        record: &mut ChildRunRecord,
        mut ctx: ChildTurnContext,
    ) -> Result<ChildTurnReport> {
        if record.resume_count.is_some() && !ctx.cancel.is_cancelled() {
            self.restore_queued_task(&mut ctx).await?;
        }
        // An abort during context lookup must keep the original task eligible
        // for the next resume. Only a durable running row consumes that task.
        if ctx.cancel.is_cancelled() {
            return Ok(ChildTurnReport::aborted("aborted before the turn started"));
        }
        *record = self.relabel(record, ChildRunStatus::Running).await?;
        self.publish_activity(record).await;
        Ok(match self.executor.run_child_turn(ctx).await {
            Ok(report) => report,
            Err(err) => ChildTurnReport::failed(err.message),
        })
    }

    /// Append a non-terminal status change.
    ///
    /// Refuses (and reports) a run the user deleted while it was starting, so a
    /// late `relabel` cannot resurrect a destroyed child.
    async fn relabel(
        &self,
        record: &ChildRunRecord,
        status: ark_common::ChildRunStatus,
    ) -> Result<ChildRunRecord> {
        if self.is_deleted(record.child_id) {
            return Err(ArkError::not_found(format!(
                "child run {} was deleted",
                record.child_id
            )));
        }
        let mut next = record.clone();
        next.status = status;
        self.store.append_child_run(next.clone()).await?;
        self.lock_known().insert(next.child_id, next.clone());
        Ok(next)
    }

    async fn restore_queued_task(&self, ctx: &mut ChildTurnContext) -> Result<()> {
        let records = self.store.list_child_runs(ctx.parent_thread_id).await?;
        let Some(original) = unstarted_task(records, ctx.child_id) else {
            return Ok(());
        };
        if original == ctx.prompt {
            return Ok(());
        }
        let thread = ThreadId::from_uuid(ctx.child_id.as_uuid());
        let items = self.store.read_items(thread).await?;
        if !items.iter().any(|item| item.kind == ItemKind::UserMessage) {
            // Only the executor sees the combined message. Run records retain
            // the latest instruction, even if this turn fails and is resumed.
            ctx.prompt = format!(
                "[Original task for context]\n{original}\n\n[Latest instruction takes precedence]\n{}",
                ctx.prompt
            );
        }
        Ok(())
    }

    /// Append the terminal record and publish the activity event.
    ///
    /// Convergence beats propagation. If the append fails, the in-memory
    /// registry is still moved to the terminal state and the failure is logged:
    /// leaving `known` at `running` would make the API report a run that nothing
    /// is executing, while `abort` finds no handle and `resume`/`destroy` refuse
    /// because the record still looks active — until a restart (P1-3). The
    /// authoritative log keeps the older row, and `hydrate` converges it on the
    /// next start.
    pub(super) async fn finish(
        &self,
        record: ChildRunRecord,
        report: ChildTurnReport,
    ) -> Result<ChildRunRecord> {
        let finished = finished_record(record, &report, Utc::now());
        if self.is_deleted(finished.child_id) {
            // The user destroyed this run while it was finishing; honour that and
            // keep the in-memory view consistent with it.
            self.lock_known().remove(&finished.child_id);
            return Ok(finished);
        }
        if let Err(err) = self.store.append_child_run(finished.clone()).await {
            tracing::warn!(
                child = %finished.child_id,
                error = %err.message,
                "could not persist a terminal child-run record; converging in memory only"
            );
        }
        self.lock_known()
            .insert(finished.child_id, finished.clone());
        self.publish_activity(&finished).await;
        Ok(finished)
    }

    /// Publish `child_completed` after the run slot is released.
    ///
    /// `publish_completion` itself refuses a non-durable or mismatched record,
    /// so a failed terminal append still leaves hydrate as the recovery path.
    pub(super) async fn publish_finished_completion(&self, record: &ChildRunRecord) {
        if record.notify_parent {
            self.publish_completion(record).await;
        }
    }

    /// Emit `child_activity` on the **parent** stream.
    ///
    /// The parent UI subscribes to its own thread; making it watch every child
    /// stream would multiply connections by the number of children.
    async fn publish_activity(&self, record: &ChildRunRecord) {
        let event = RuntimeEvent::ChildActivity {
            seq: 0,
            thread_id: record.parent_thread_id,
            timestamp: Utc::now(),
            child_id: record.child_id,
            label: record.label.clone(),
            status: record.status,
        };
        // Activity events are advisory: failing to publish one must never fail
        // the child run itself.
        if let Err(err) = self
            .sink
            .publish_child(record.parent_thread_id, record.parent_turn_id, event)
            .await
        {
            tracing::warn!(
                child = %record.child_id,
                error = %err.message,
                "child_activity event was not published"
            );
        }
    }

    /// Publish the terminal result separately from lifecycle progress so the
    /// parent can receive an actionable notification without reading the child
    /// transcript. The id is stable across a retry of the same run state.
    pub(super) async fn publish_completion(&self, record: &ChildRunRecord) {
        if record.is_active() || !record.notify_parent {
            return;
        }
        // Transient store errors used to drop the notification until restart.
        // Retry a few times in-process; durable inbox recovery still covers a
        // later hydrate if every attempt fails.
        const DELAYS_MS: [u64; 3] = [100, 400, 1_600];
        for delay in DELAYS_MS {
            if self.try_publish_completion(record).await {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        }
        let _ = self.try_publish_completion(record).await;
    }

    async fn try_publish_completion(&self, record: &ChildRunRecord) -> bool {
        // `children/runs.jsonl` is the authority: only announce a terminal
        // state that is actually the newest durable row for this child. This
        // keeps a memory-only terminal (append failure) or a stale terminal
        // from an earlier resume out of the parent inbox (DL-03).
        match self.latest_authoritative_record_matches(record).await {
            Ok(true) => {}
            Ok(false) => return true,
            Err(err) => {
                tracing::warn!(
                    child = %record.child_id,
                    error = %err.message,
                    "could not inspect the authoritative child-run log"
                );
                return false;
            }
        }
        let notification_id = completion_notification_id(record);
        match self
            .completion_already_published(record, &notification_id)
            .await
        {
            Ok(true) => return true,
            Ok(false) => {}
            Err(err) => {
                tracing::warn!(
                    child = %record.child_id,
                    error = %err.message,
                    "could not inspect child completion delivery state"
                );
                return false;
            }
        }
        self.emit_completion(record, notification_id).await
    }

    async fn emit_completion(&self, record: &ChildRunRecord, notification_id: String) -> bool {
        let event = completion_event(record, notification_id);
        match self
            .sink
            .publish_child(record.parent_thread_id, record.parent_turn_id, event)
            .await
        {
            Ok(false) => true,
            Ok(true) => {
                let _ = self.completions.send(record.parent_thread_id);
                true
            }
            Err(err) => {
                tracing::warn!(
                    child = %record.child_id,
                    error = %err.message,
                    "child completion notification was not published"
                );
                false
            }
        }
    }

    /// Whether the newest authoritative row for this child is the terminal
    /// state we are about to announce. Deliberately ignores timestamps so a
    /// JSON round-trip cannot make a legitimately durable row look stale.
    async fn latest_authoritative_record_matches(
        &self,
        record: &ChildRunRecord,
    ) -> ark_common::Result<bool> {
        Ok(self
            .store
            .latest_child_run(record.parent_thread_id, record.child_id)
            .await?
            .map(|latest| {
                !latest.is_active()
                    && latest.status == record.status
                    && latest.resume_count == record.resume_count
                    && latest.error == record.error
                    && latest.summary == record.summary
            })
            .unwrap_or(false))
    }

    /// Whether this exact terminal notification is already durable on the
    /// parent thread.
    ///
    /// The probe reads only the completion vocabulary
    /// (`replay_child_completion_events`): publishing runs on every hydrate and
    /// every run finish, so scanning the whole transcript here would clone every
    /// streamed delta per child just to match on `child_completed`.
    async fn completion_already_published(
        &self,
        record: &ChildRunRecord,
        notification_id: &str,
    ) -> Result<bool> {
        let events = self
            .store
            .replay_child_completion_events(record.parent_thread_id)
            .await?;
        Ok(events.into_iter().any(|event| {
            matches!(
                event,
                RuntimeEvent::ChildCompleted {
                    notification_id: existing,
                    ..
                } if existing == notification_id
            )
        }))
    }

    // Startup runs before workers are admitted. The folded run log is already
    // authoritative, so read the parent's delivery log just once per hydrate.
    async fn hydrate_notifications(&self, parent: ThreadId, records: &[ChildRunRecord]) {
        let events = match self.store.replay_child_completion_events(parent).await {
            Ok(events) => events,
            Err(err) => {
                tracing::warn!(%parent, error = %err.message, "could not inspect child notifications");
                return;
            }
        };
        let mut published: HashSet<_> = events
            .into_iter()
            .filter_map(|event| match event {
                RuntimeEvent::ChildCompleted {
                    notification_id, ..
                } => Some(notification_id),
                _ => None,
            })
            .collect();
        for record in records {
            let id = completion_notification_id(record);
            if published.insert(id.clone()) {
                self.emit_completion(record, id).await;
            }
        }
    }

    pub(super) async fn hydrate(&self) -> Result<u32> {
        let mut latest: HashMap<ChildId, ChildRunRecord> = HashMap::new();
        for meta in self.store.list_threads().await? {
            // A damaged parent is skipped rather than aborting the whole
            // hydration: the remaining children are still worth serving.
            let Ok(records) = self.store.list_child_runs(meta.thread_id).await else {
                continue;
            };
            for record in records {
                match latest.get(&record.child_id) {
                    // The log is append-only, so the newest row wins.
                    Some(current) if current.created_at > record.created_at => {}
                    _ => {
                        latest.insert(record.child_id, record);
                    }
                }
            }
        }

        let mut pending: HashMap<ThreadId, Vec<ChildRunRecord>> = HashMap::new();
        let mut loaded = 0u32;
        for (child, record) in latest {
            loaded += 1;
            self.lock_known().insert(child, record.clone());
            if !record.is_active() {
                if record.notify_parent {
                    pending
                        .entry(record.parent_thread_id)
                        .or_default()
                        .push(record);
                }
                continue;
            }
            let terminal = finished_record(
                record,
                &ChildTurnReport::failed("interrupted by a runtime restart"),
                Utc::now(),
            );
            // Converge memory before attempting persistence. A write failure must
            // not leave the live registry reporting an orphan as queued/running;
            // the durable active row remains available for another retry on the
            // next start.
            self.lock_known().insert(child, terminal.clone());
            if let Err(err) = self.store.append_child_run(terminal.clone()).await {
                tracing::warn!(
                    child = %child,
                    error = %err.message,
                    "could not persist convergence of an orphaned child run"
                );
            } else {
                self.publish_activity(&terminal).await;
                if terminal.notify_parent {
                    pending
                        .entry(terminal.parent_thread_id)
                        .or_default()
                        .push(terminal);
                }
            }
        }
        for (parent, records) in pending {
            self.hydrate_notifications(parent, &records).await;
        }
        Ok(loaded)
    }

    pub(super) async fn destroy_child(&self, parent: ThreadId, child: ChildId) -> Result<bool> {
        // Hold `known` through the deleted claim so `prepare_resume` cannot
        // observe a terminal row, miss `deleted`, and resurrect the child.
        let parked;
        let handle;
        {
            let known = self.lock_known();
            if self.is_deleted(child) {
                return Ok(false);
            }
            let Some(record) = known.get(&child).cloned() else {
                return Ok(false);
            };
            if record.parent_thread_id != parent {
                // Ownership is decided by the authoritative record, never the caller.
                return Ok(false);
            }
            // A prepared-but-unclaimed run has a durable `queued` row and a control
            // handle but no worker that could observe an abort. Claim its parked
            // entry first: after this remove, `run_child` can no longer start it,
            // and `abort_all` can no longer converge it concurrently (DL-02).
            parked = self.lock_prepared().remove(&child);
            if parked.is_none() && record.is_active() {
                return Err(ArkError::conflict(format!(
                    "child run {child} is still {} and cannot be destroyed; abort it first",
                    record.status.as_str()
                )));
            }
            // Mark first so a late `finish()` cannot recreate the record. Keep the
            // known record until storage succeeds so an I/O failure does not make a
            // still-present child disappear from the API.
            self.lock_deleted().insert(child);
            handle = if parked.is_some() {
                self.lock_handles().remove(&child)
            } else {
                None
            };
        }
        let removed = match self.store.delete_child_run(parent, child).await {
            Ok(removed) => removed,
            Err(err) => {
                self.lock_deleted().remove(&child);
                self.restore_parked(child, parked, handle);
                return Err(err);
            }
        };
        if !removed {
            self.lock_deleted().remove(&child);
            self.restore_parked(child, parked, handle);
            return Ok(false);
        }
        self.lock_known().remove(&child);
        Ok(true)
    }

    fn restore_parked(
        &self,
        child: ChildId,
        parked: Option<PreparedChild>,
        handle: Option<Arc<RunningChild>>,
    ) {
        if let Some(prepared) = parked {
            self.lock_prepared().insert(child, prepared);
        }
        if let Some(handle) = handle {
            self.lock_handles().insert(child, handle);
        }
    }
}
