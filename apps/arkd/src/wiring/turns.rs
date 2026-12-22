//! One parent turn: the reactor wired to the real store, tools and gates.

use super::history::conversation_history;
use super::*;

/// One turn, driven by the real reactor (`ark-agent`), with the real store and
/// the real tool registry behind the ports.
pub(super) struct AgentTurnRunner {
    /// Kept so a turn can resolve its model from the **current** provider table
    /// and config snapshot. Holding one client for the process lifetime made
    /// `Applied` a lie: editing a provider or `tuning` never reached the next
    /// parent turn (design §7.15, P1-7).
    pub(super) providers: Arc<ark_provider::ProviderStore>,
    pub(super) config: Arc<ConfigStore>,
    pub(super) usage: Arc<UsageRecorder>,
    pub(super) tools: Arc<RegistryToolRunner>,
    pub(super) store: Arc<dyn SessionStore>,
    pub(super) sink: Arc<dyn EventSink>,
    /// Resolved per turn so a workspace chosen in Settings applies immediately.
    pub(super) roots: Arc<WorkspaceRoots>,
    pub(super) tool_registry: Arc<ToolRegistry>,
    /// Skill runtime, consulted once per turn for activated instructions.
    pub(super) skills: Arc<ark_skills::SkillRuntime>,
    /// Long-term memory document. Re-read once per turn so a memory the user
    /// just saved is visible to the very next turn without a restart.
    pub(super) memory: Arc<ark_store::MemoryFileStore>,
    /// Attachment bytes. Only the composition root touches them: phase two
    /// resolves authorized ids into model-seed parts here, never in the agent.
    pub(super) attachments: Arc<dyn ark_ports::AttachmentStore>,
    /// Human gate broker shared with the HTTP command surface.
    pub(super) gates: Arc<dyn GateBroker>,
    /// True for the one-shot `arkd run` host, which has no interactive client.
    pub(super) unattended: bool,
    /// Hook bus (requirements/plugin-hook-bus.md). Shared with the child
    /// executor and the AppState, so one broker instance owns every decision.
    pub(super) hooks: Arc<dyn ark_ports::HookBroker>,
}

struct PreparedParentTurn {
    reactor: Reactor,
    attachments: crate::attachment_seed::AttachmentSeed,
    user_text: Option<String>,
}

impl AgentTurnRunner {
    /// Model client for this turn, from the live provider table and tuning.
    ///
    /// The provider table wins; `model_providers` in `config.json` remains the
    /// legacy fallback. Rebuilt per turn so an added/edited provider or a
    /// changed `tuning.model_phase_timeout_secs` applies to the next turn
    /// without a restart (design §7.15, P1-7).
    fn model_for_turn(
        &self,
        snapshot: &RuntimeConfig,
        provider: Option<ark_llm::ProviderConfig>,
        thread_id: ThreadId,
        turn_id: TurnId,
    ) -> Arc<dyn ModelClient> {
        let inner = match provider {
            Some(endpoint) => {
                model::select_with_tuning(endpoint, &snapshot.tuning, Arc::clone(&self.usage)).0
            }
            None => model::select(snapshot, Arc::clone(&self.usage)).0,
        };
        model::hooked(Arc::clone(&self.hooks), thread_id, turn_id, inner)
    }
}

/// Read the durable completion inbox before constructing a parent turn.
///
/// Child completion is at-least-once delivery: if acknowledgement fails after
/// the model turn, the next parent turn safely receives the same source again.
pub(super) async fn completion_inbox(
    store: &dyn SessionStore,
    thread_id: ThreadId,
) -> Result<CompletionInbox> {
    let events = store.replay_child_completion_events(thread_id).await?;
    Ok(CompletionInbox::from_events(&events))
}

/// Auto-continuations project the inbox with the per-notification delivery
/// bound: notifications already auto-delivered MAX_AUTO_DELIVERY_ATTEMPTS
/// times are withheld, so a poison notification cannot loop the supervisor.
/// They remain unacknowledged, so explicit user turns still receive them.
async fn auto_continuation_inbox(
    store: &dyn SessionStore,
    thread_id: ThreadId,
) -> Result<CompletionInbox> {
    let events = store.replay_auto_delivery_events(thread_id).await?;
    Ok(CompletionInbox::from_events_for_auto_continuation(&events))
}

/// Terminates parent turns whose process-owned reactor vanished on restart.
///
/// The event log is the sole durable source. A reactor, its cancellation token,
/// steering queue and gate waiters do not survive a process boundary, so this
/// intentionally does not recreate any of them or replay a tool/model call.
pub(super) async fn abort_interrupted_turns(store: &dyn SessionStore) -> Result<usize> {
    let mut aborted = 0;
    for thread in store.list_threads().await? {
        let mut open = HashSet::new();
        for event in store.replay_interaction_events(thread.thread_id).await? {
            match event {
                ark_contract::RuntimeEvent::TurnStarted { turn_id, .. } => {
                    open.insert(turn_id);
                }
                ark_contract::RuntimeEvent::TurnCompleted { turn_id, .. }
                | ark_contract::RuntimeEvent::TurnFailed { turn_id, .. }
                | ark_contract::RuntimeEvent::TurnAborted { turn_id, .. } => {
                    open.remove(&turn_id);
                }
                _ => {}
            }
        }
        for turn_id in open {
            store
                .append_event(
                    thread.thread_id,
                    ark_contract::RuntimeEvent::TurnAborted {
                        seq: 0,
                        thread_id: thread.thread_id,
                        turn_id,
                        timestamp: chrono::Utc::now(),
                        reason: ark_common::CancelReason::RuntimeRestart
                            .as_durable_str()
                            .to_string(),
                    },
                )
                .await?;
            aborted += 1;
        }
    }
    Ok(aborted)
}

/// Persists the completion IDs delivered to a parent turn without changing its
/// completed outcome when the acknowledgement write itself fails.
async fn acknowledge_completion_inbox(
    sink: &dyn EventSink,
    thread_id: ThreadId,
    turn_id: TurnId,
    notification_ids: &[String],
) -> bool {
    let mut all_acknowledged = true;
    for notification_id in notification_ids {
        if let Err(error) = sink
            .publish(
                thread_id,
                ark_contract::RuntimeEvent::ChildCompletionAcknowledged {
                    seq: 0,
                    thread_id,
                    turn_id,
                    timestamp: chrono::Utc::now(),
                    notification_id: notification_id.clone(),
                },
            )
            .await
        {
            all_acknowledged = false;
            tracing::warn!(
                thread = %thread_id,
                turn = %turn_id,
                %notification_id,
                %error,
                "failed to acknowledge child completion; it will be delivered again"
            );
        }
    }
    all_acknowledged
}

/// Converts a reactor outcome into the server-facing turn result.
///
/// * `outcome`: terminal result emitted by the parent reactor.
/// * `sink`: durable event destination for successful inbox acknowledgements.
/// * `thread_id` / `turn_id`: identity of the completed parent turn.
/// * `inbox`: completion IDs supplied to that turn as a system source.
/// * Returns: the terminal result without changing a failed or aborted turn.
pub(super) async fn finish_parent_turn(
    outcome: TurnOutcome,
    store: &dyn SessionStore,
    sink: &dyn EventSink,
    thread_id: ThreadId,
    turn_id: TurnId,
    inbox: &CompletionInbox,
) -> TurnEnd {
    match outcome {
        TurnOutcome::Completed => {
            let acknowledged =
                acknowledge_completion_inbox(sink, thread_id, turn_id, inbox.notification_ids())
                    .await;
            if acknowledged
                && completion_inbox(store, thread_id)
                    .await
                    .is_ok_and(|remaining| !remaining.notification_ids().is_empty())
            {
                TurnEnd::CompletedWithPendingCompletions
            } else {
                TurnEnd::Completed
            }
        }
        TurnOutcome::Failed {
            message,
            model_request_failed,
        } => TurnEnd::Failed {
            message,
            model_request_failed,
        },
        TurnOutcome::Aborted { reason } => TurnEnd::Aborted(reason),
    }
}

/// Whether this turn has nobody available to resolve an approval gate.
pub(super) fn gates_for_turn(runtime_unattended: bool, source: &TurnSource) -> bool {
    runtime_unattended || !matches!(source, TurnSource::User(_))
}

/// Select the approval broker for one turn from its source and config snapshot.
pub(super) fn gate_broker_for_turn(
    unattended: bool,
    interactive: Arc<dyn GateBroker>,
    settings: &ark_contract::ApprovalSettings,
) -> Arc<dyn GateBroker> {
    if !unattended {
        return interactive;
    }
    Arc::new(ark_agent::AutoDenyGates::new(
        Arc::new(ark_agent::AllowAllGates),
        ark_tool::unattended_forwards(settings),
    ))
}

#[async_trait::async_trait]
impl TurnRunner for AgentTurnRunner {
    async fn run_turn(&self, job: TurnJob) -> Result<TurnEnd> {
        let is_auto = matches!(&job.source, TurnSource::AutoContinuation);
        let recovery = match &job.source {
            TurnSource::AutoRecovery { attempt, .. } => Some(*attempt),
            _ => None,
        };
        let inbox = if is_auto {
            auto_continuation_inbox(self.store.as_ref(), job.thread_id).await?
        } else {
            completion_inbox(self.store.as_ref(), job.thread_id).await?
        };
        let mut prepared = self.prepare_parent_turn(&job, &inbox, recovery).await?;
        if let Some(text) = prepared.user_text {
            prepared
                .reactor
                .push_user_message(user_message_with_attachments(text, &prepared.attachments));
        }
        if let Some(attempt) = recovery {
            let reason = self.last_model_failure(job.thread_id).await;
            prepared.reactor.note_auto_recovery(attempt, &reason).await;
        }
        let outcome = prepared.reactor.run().await?;
        Ok(finish_parent_turn(
            outcome,
            self.store.as_ref(),
            self.sink.as_ref(),
            job.thread_id,
            job.turn_id,
            &inbox,
        )
        .await)
    }
}

impl AgentTurnRunner {
    async fn prepare_parent_turn(
        &self,
        job: &TurnJob,
        inbox: &CompletionInbox,
        recovery: Option<u32>,
    ) -> Result<PreparedParentTurn> {
        let items = self.store.read_items(job.thread_id).await?;
        let history = conversation_history(&items);
        let plan_events = self
            .store
            .replay_events_of_kinds(job.thread_id, ark_server::PLAN_EVENT_KINDS)
            .await?
            .events;
        let plan = ark_server::plan(&plan_events);
        let thread = self.store.get_thread(job.thread_id).await?;
        let (source_text, user_text) = turn_source_texts(&job.source);
        let completed = self.completed_turns(job.thread_id).await;
        let answered = answered_after_last_user(&items, completed.as_ref());
        let user_text = without_duplicate_recovery_text(&job.source, &history, answered, user_text);
        let workspace = self.workspace_for_runtime(&thread.runtime)?;
        let snapshot = self.config.snapshot();
        let gates = gate_broker_for_turn(
            gates_for_turn(self.unattended, &job.source),
            Arc::clone(&self.gates),
            &snapshot.approvals,
        );
        let (attachments, events, writer, attachment_resolver) = self
            .parent_delivery(
                job,
                thread.runtime.provider_id.as_deref(),
                thread.runtime.model.as_deref(),
                recovery,
            )
            .await?;
        let sandbox = self.sandbox_for_runtime(&thread.runtime, &snapshot)?;
        let tools = self.tools_for_job(job, &workspace);
        let delegation = super::turn_common::delegation_policy_message(
            self.unattended,
            &job.source,
            &snapshot.subagents,
        );
        let (seed_messages, dynamic_tail) =
            self.parent_seed(&workspace, history, &source_text, inbox, &plan, delegation);
        let provider = resolve_thread_provider(
            &self.providers,
            thread.runtime.provider_id.as_deref(),
            thread.runtime.model,
            thread.runtime.reasoning_effort,
        )?;
        let model = self.model_for_turn(&snapshot, provider.clone(), job.thread_id, job.turn_id);
        let reactor = super::turn_common::build_reactor(super::turn_common::ReactorSpec {
            model,
            tools,
            writer,
            gates,
            sandbox,
            events,
            cancel: job.cancel.clone(),
            seed: ModelSeed {
                messages: seed_messages,
                dynamic_tail,
                tools: self.tool_registry.schemas(),
                temperature: provider.as_ref().and_then(|item| item.temperature),
                max_tokens: provider.as_ref().and_then(|item| item.max_tokens),
                reasoning_effort: provider
                    .as_ref()
                    .and_then(|item| item.reasoning_effort.clone()),
            },
            machine: TurnMachine::new(super::turn_common::limits_for_turn(
                &snapshot,
                provider.as_ref(),
            )),
            chunk_buffer: super::turn_common::chunk_buffer_for_turn(&snapshot),
            concurrency: super::turn_common::concurrency_table(&self.tool_registry),
            steering: Arc::clone(&job.steering),
            steer_attachment_resolver: Some(attachment_resolver),
        });
        Ok(PreparedParentTurn {
            reactor,
            attachments,
            user_text,
        })
    }

    fn workspace_for_runtime(
        &self,
        runtime: &ark_contract::ThreadRuntimeSettings,
    ) -> Result<std::path::PathBuf> {
        super::turn_common::resolve_workspace(
            runtime.workspace.as_deref().map(std::path::Path::new),
            None,
            self.roots.lease().canonical_root,
            "thread",
        )
    }

    fn sandbox_for_runtime(
        &self,
        runtime: &ark_contract::ThreadRuntimeSettings,
        snapshot: &RuntimeConfig,
    ) -> Result<Arc<dyn SandboxPolicy>> {
        Ok(Arc::new(ApprovalPolicy::new(
            BuiltinSandboxPolicy::new(autonomy_from_override_or_default(
                runtime.autonomy.as_deref(),
                snapshot,
            )?),
            snapshot.approvals.clone(),
        )))
    }

    fn tools_for_job(
        &self,
        job: &TurnJob,
        workspace: &std::path::Path,
    ) -> Arc<dyn AgentToolRunner> {
        Arc::new(super::turn_common::HookToolRunner::new(
            Arc::clone(&self.hooks),
            job.thread_id,
            job.turn_id,
            super::turn_common::HookedToolRunner::new(
                Arc::clone(&self.tools),
                Arc::clone(&self.config),
                workspace.to_path_buf(),
                job.thread_id,
                job.turn_id,
            ),
        ))
    }
}

impl AgentTurnRunner {
    /// The previous turn's failure message, for the recovery note.
    ///
    /// Reads the durable log so the note quotes the failure the user just
    /// saw, not a paraphrase. Falls back to a stable wording when the log
    /// cannot be read: the note is best-effort context, never turn-critical.
    async fn last_model_failure(&self, thread_id: ThreadId) -> String {
        let failed = self
            .store
            .replay_interaction_events(thread_id)
            .await
            .ok()
            .and_then(|events| {
                events.iter().rev().find_map(|event| match event {
                    ark_contract::RuntimeEvent::TurnFailed { message, .. } => Some(message.clone()),
                    _ => None,
                })
            });
        failed.unwrap_or_else(|| "previous model request failed".to_string())
    }

    /// Turn ids that reached `turn_completed`, for [`answered_after_last_user`].
    ///
    /// The interaction log is the only durable record of a turn's verdict: item
    /// status cannot tell "finished answering" from "flushed on the failure
    /// path", which is what made a mid-stream fragment look like an answer.
    /// `None` when the log cannot be read, so the recovery falls back to the
    /// status-only rule rather than dropping the user's text.
    async fn completed_turns(&self, thread_id: ThreadId) -> Option<HashSet<TurnId>> {
        let events = self.store.replay_interaction_events(thread_id).await.ok()?;
        Some(
            events
                .iter()
                .filter_map(|event| match event {
                    ark_contract::RuntimeEvent::TurnCompleted { turn_id, .. } => Some(*turn_id),
                    _ => None,
                })
                .collect(),
        )
    }

    /// Resolve the turn's attachments and the durable `turn_started` event.
    ///
    /// Attachment phase two: the ids the route already authorized become seed
    /// parts *before* `turn_started` is written, so the delivery outcome rides
    /// the same durable record. Only an explicit catalog-reported
    /// `supports_vision` lets images through. Auto-continuations are marked on
    /// the same event so per-notification delivery accounting survives
    /// restarts; the attachment ids are the audit trail that makes "which turn
    /// referenced this file" replayable.
    async fn parent_delivery(
        &self,
        job: &TurnJob,
        provider_id: Option<&str>,
        model: Option<&str>,
        recovery: Option<u32>,
    ) -> Result<(
        crate::attachment_seed::AttachmentSeed,
        TurnEvents,
        Arc<EventSinkWriter>,
        ark_agent::SteerAttachmentResolver,
    )> {
        let is_auto = matches!(&job.source, TurnSource::AutoContinuation);
        // Vision follows the effective model: a thread override reads the
        // inventory entry recorded for that model when there is one.
        let vision = self.providers.resolve_vision(provider_id, model);
        let budget = crate::attachment_seed::AttachmentBudget::new(
            crate::attachment_seed::IMAGE_BUDGET_BYTES,
        );
        let attachments = budget.resolve(
            self.attachments.as_ref(),
            &job.attachment_ids,
            vision == Some(true),
        );
        // Steers share the seed's remaining per-turn image budget and resolve
        // each entry's images and outcomes together, exactly once.
        let attachment_resolver = crate::attachment_seed::steer_attachment_resolver(
            Arc::clone(&self.attachments),
            vision == Some(true),
            budget,
        );
        let events = if is_auto {
            TurnEvents::auto_continuation(job.thread_id, job.turn_id)
        } else if let Some(attempt) = recovery {
            TurnEvents::new(job.thread_id, job.turn_id).with_auto_recovery(attempt)
        } else {
            TurnEvents::new(job.thread_id, job.turn_id)
        }
        .with_attachments(job.attachment_ids.clone())
        .with_attachment_outcomes(attachments.outcomes.clone());
        let writer = Arc::new(EventSinkWriter::new(Arc::clone(&self.sink), events.clone()));
        Ok((attachments, events, writer, attachment_resolver))
    }

    /// Assemble the parent turn's seed: static prefix, project instructions,
    /// replayed history, and the per-turn dynamic tail (skills, delegation
    /// policy, memory, completion inbox, thread plan).
    ///
    /// The split is what the provider's prompt cache can reuse. Everything in
    /// `messages` must stay byte-stable for the thread: the next turn's request
    /// has to start with the bytes the previous turn sent, and any dynamic row
    /// placed in front of the previous turn's messages cuts the reusable prefix
    /// right there. The tail therefore rides the end of every request, where it
    /// only costs its own size per round.
    ///
    /// Project instructions are the one dynamic section that stays in front of
    /// the history: they are constant for the thread's workspace, so they stay
    /// cached across rounds and turns, and they can be as large as 32 KiB.
    fn parent_seed(
        &self,
        workspace: &std::path::Path,
        history: Vec<ModelMessage>,
        source_text: &str,
        inbox: &CompletionInbox,
        plan: &ark_contract::PlanView,
        delegation: Option<ModelMessage>,
    ) -> (Vec<ModelMessage>, Vec<ModelMessage>) {
        let resolution = self.skills.resolve_for_turn(source_text);
        let mut seed_messages = super::turn_common::seed_prefix(workspace);
        super::turn_common::push_project_instructions(workspace, &mut seed_messages);
        seed_messages.extend(history);
        let mut dynamic_tail = super::turn_common::skill_tail(&resolution, true);
        if let Some(message) = delegation {
            dynamic_tail.push(message);
        }
        if let Some(message) = crate::memory_seed::seed_for_turn(self.memory.as_ref()) {
            dynamic_tail.push(message);
        }
        if let Some(message) = inbox.system_message() {
            dynamic_tail.push(message);
        }
        if let Some(message) = super::history::plan_seed_message(plan) {
            dynamic_tail.push(message);
        }
        (seed_messages, dynamic_tail)
    }
}

/// Split the turn source into the skill-resolution text and the user message
/// text (an auto-continuation has neither; an IM message behaves like explicit
/// user input — requirements/im-channels.md). A recovery resends the failed
/// request's text, so it behaves like explicit user input for skill resolution
/// and for the model request; whether it also becomes a durable user row is
/// decided by [`without_duplicate_recovery_text`].
fn turn_source_texts(source: &TurnSource) -> (String, Option<String>) {
    match source {
        TurnSource::User(text) | TurnSource::Scheduled(text) => (text.clone(), Some(text.clone())),
        TurnSource::Im { text, .. } => (text.clone(), Some(text.clone())),
        TurnSource::AutoRecovery { text, .. } => (text.clone(), Some(text.clone())),
        TurnSource::AutoContinuation => (String::new(), None),
    }
}

/// Whether some assistant row after the newest user row belongs to a turn that
/// really completed.
///
/// Item status cannot answer this: the reactor flushes every open stream item
/// as `Completed` on the failure path too, so a turn cut down mid-stream still
/// leaves a "completed" assistant row. Judging by that row alone marked all 14
/// recoveries of one thread as answered and re-persisted the same request as a
/// new user bubble — the reason one question looked like four.
///
/// `completed_turns == None` means the interaction log could not be read; the
/// caller then falls back to the status rule, which can only re-persist a
/// bubble and never drop a user message.
pub(super) fn answered_after_last_user(
    items: &[ark_contract::ThreadItem],
    completed_turns: Option<&HashSet<TurnId>>,
) -> bool {
    let Some(start) = items
        .iter()
        .rposition(|item| item.kind == ark_contract::ItemKind::UserMessage)
    else {
        return false;
    };
    items[start + 1..].iter().any(|item| {
        item.kind == ark_contract::ItemKind::AssistantMessage
            // The projection drops empty assistant rows; keep the two views
            // answering the same question.
            && item
                .text
                .as_deref()
                .is_some_and(|text| !text.trim().is_empty())
            && match completed_turns {
                None => true,
                Some(turns) => turns.contains(&item.turn_id),
            }
    })
}

/// Drop a recovery turn's user text when the latest user request is already in
/// the replayed history and no assistant completion follows it.
///
/// A recovery is a *resumption* of a request the thread already carries: the
/// failed turn persisted the user message before its model call died, and
/// `conversation_history` replays it. Re-pushing the same text as the new
/// turn's opening row made every attempt add a second, identical user bubble
/// to the transcript and a second identical `User` message to the model seed —
/// one retyped request looked like N requests (a real thread showed the same
/// question four times, once per attempt). The model-visible request is
/// unchanged either way: the retry only ever needed the text once.
///
/// The suppression is deliberately narrow:
/// * only a *recovery* is affected — a user, IM or scheduled turn always
///   persists its message, because the user may legitimately repeat a text;
/// * the latest `User` row must carry that text and no later `Assistant` row
///   from a completed turn may answer it. Tool rows do not answer a request
///   and therefore do not prevent suppression; an assistant row of a *failed*
///   turn is a mid-stream fragment, not an answer, so it does not either;
/// * attachment previews ride the message content but not the item text, so a
///   row that equals the text or opens with `text\n` counts as present.
///
/// Anything else — a rewind that dropped the row, a fork cut mid-turn — still
/// persists the text, keeping the recovery a true resumption.
pub(super) fn without_duplicate_recovery_text(
    source: &TurnSource,
    history: &[ark_ports::ModelMessage],
    answered: bool,
    user_text: Option<String>,
) -> Option<String> {
    let TurnSource::AutoRecovery { text, .. } = source else {
        return user_text;
    };
    let Some(index) = history
        .iter()
        .rposition(|message| message.role == ark_ports::ModelRole::User)
    else {
        return user_text;
    };
    let message = &history[index];
    let duplicated = message.content == *text
        || message
            .content
            .strip_prefix(text.as_str())
            .is_some_and(|rest| rest.starts_with('\n'));
    if duplicated && !answered {
        None
    } else {
        user_text
    }
}

/// Resolve the parent turn's provider from the live table, then apply the
/// thread's model override.
///
/// The provider table wins; `model_providers` in `config.json` remains the
/// legacy fallback (read inside [`AgentTurnRunner::model_for_turn`]). The
/// model override also picks up the inventory entry recorded for that model
/// (context window, vision flag): metadata belongs to the model id, so an
/// override compacts against its own limit, never the stored model's.
fn resolve_thread_provider(
    providers: &ark_provider::ProviderStore,
    provider_id: Option<&str>,
    model: Option<String>,
    reasoning_effort: Option<String>,
) -> Result<Option<ark_llm::ProviderConfig>> {
    let mut provider = match providers.resolve_for_model(provider_id, model) {
        // The table has no usable entry for the *default* path: fall back to
        // the legacy `model_providers` / local-model selection in
        // `model_for_turn` (headless-run.md's provider-less smoke depends on
        // it; review R3). A *named* provider that fails is a real
        // configuration error and surfaces its diagnostic.
        Ok(provider) => Some(provider),
        Err(error) if provider_id.is_none() && error.code == ark_common::ArkErrorCode::NotFound => {
            None
        }
        Err(error) => return Err(error),
    };
    if let Some(provider) = &mut provider {
        // An empty override means "unset": drop it instead of sending an empty
        // reasoning hint to the provider mapper.
        provider.reasoning_effort = reasoning_effort.filter(|value| !value.is_empty());
    }
    Ok(provider)
}

/// Build the user message for one turn from the typed text and the resolved
/// attachment seed.
///
/// Previews ride the message content so the durable item and the replayed
/// history keep the same text the model saw; images ride the multimodal parts
/// and are seed-time only (they are not projected into later history).
pub(super) fn user_message_with_attachments(
    text: String,
    attachments: &crate::attachment_seed::AttachmentSeed,
) -> ModelMessage {
    let mut content = text;
    if !attachments.preview.is_empty() {
        content.push('\n');
        content.push_str(&attachments.preview);
    }
    let mut message = ModelMessage::user(content);
    message.images = attachments.images.clone();
    message
}
