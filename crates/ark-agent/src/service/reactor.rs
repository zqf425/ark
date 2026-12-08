//! The reactor: **the only place in `ark-agent` that performs I/O** (design §7.1).
//!
//! It turns one [`Action`] into boundary calls on `ModelClient`, `ToolRunner`,
//! `GateBroker` and `SessionWriter`, one action at a time. It owns no decision
//! logic of its own: every "what next" answer comes from [`crate::service::step`]
//! and every counter lives in [`TurnMachine`].
//!
//! # Interrupt
//!
//! `interrupt` only calls [`CancelToken::cancel`]. The model stream and both
//! gates are awaited inside `tokio::select!` against `token.cancelled()`, so the
//! turn leaves its blocking call at the next boundary and lands on a terminal
//! `Aborted` state with a `turn_aborted` event. There is no second `aborted`
//! flag anywhere.

use std::sync::Arc;

use ark_common::{ArkError, AttachmentId, ItemId, Result};
use ark_contract::{item::ItemKind, ContextUsage, ThreadItem, TurnAttachmentOutcome};
use ark_ports::{
    CancelToken, ModelChunk, ModelClient, ModelImage, ModelMessage, ModelRequest, ModelResponse,
    ModelRole, SandboxDecision, SandboxPolicy, SteerEntry, SteerQueue, ToolArgs, ToolCallRef,
    ToolOutput,
};
use tokio::sync::mpsc;

use crate::context::checkpoint::is_generated_checkpoint;
use crate::context::{HistoryHygiene, TokenEstimator};
use crate::domain::action::{Action, DispatchPlan, SyntheticResult, TurnOutcome};
use crate::domain::input::{ApprovalAsk, InputKind, TurnInput, UserInputAsk};
use crate::domain::state::TurnState;
use crate::domain::tool::{ToolCallRequest, ToolExecution};
use crate::exec::events::TurnEvents;
use crate::exec::gate::{ApprovalRequest, GateBroker, UserInputRequest};
use crate::exec::journal::SessionWriter;
use crate::exec::tool_runner::ToolRunner;
use crate::exec::CompactionReport;
use crate::policy::budget::{BudgetVerdict, TurnBudget};
use crate::policy::parallel::ConcurrencyTable;
use crate::service::machine::TurnMachine;
use crate::service::step::step;

mod accumulator;
mod compaction;
mod gate;
mod stream_item;
mod tool_batch;

use accumulator::Accumulator;
use stream_item::StreamItem;

/// Tools that answer by asking a human, not by running.
pub const USER_INPUT_TOOL: &str = "request_user_input";

/// The static half of every request: the prefix plus the tool catalogue.
#[derive(Debug, Clone, Default)]
pub struct ModelSeed {
    pub messages: Vec<ModelMessage>,
    /// Per-turn dynamic context that changes between turns (skill instructions,
    /// plan, memory, completion inbox).
    ///
    /// It rides the end of every request instead of sitting between the
    /// history and the new user message: a request that starts with the
    /// previous turn's bytes is what the provider's prompt cache can reuse, and
    /// anything placed in front of the previous turn's messages cuts the
    /// reusable prefix at that point. The cost is that the tail itself is
    /// re-read on every round, so it must stay small.
    pub dynamic_tail: Vec<ModelMessage>,
    pub tools: Vec<serde_json::Value>,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    pub reasoning_effort: Option<String>,
}

/// Everything the reactor needs. All fields are ports, so the reactor never
/// names a concrete provider, store or tool.
pub struct ReactorConfig {
    pub model: Arc<dyn ModelClient>,
    pub tools: Arc<dyn ToolRunner>,
    pub writer: Arc<dyn SessionWriter>,
    pub gates: Arc<dyn GateBroker>,
    pub sandbox: Arc<dyn SandboxPolicy>,
    pub events: TurnEvents,
    pub cancel: CancelToken,
    pub seed: ModelSeed,
    pub machine: TurnMachine,
    /// Channel capacity for model deltas.
    pub chunk_buffer: usize,
    /// Declared concurrency class per tool, read from the registry by the
    /// composition root. `None` keeps the builtin classes, which is what a
    /// caller without a registry (tests, `--dry-run`) already expects.
    pub concurrency: Option<ConcurrencyTable>,
    /// Resolves one steering entry's attachment ids into model image parts and
    /// durable delivery outcomes. The composition root shares one per-turn
    /// image budget with the initial seed and invokes this exactly once per id.
    pub steer_attachment_resolver: Option<SteerAttachmentResolver>,
}

/// One steering entry's resolved multimodal content and delivery audit rows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SteerAttachments {
    pub images: Vec<ModelImage>,
    pub outcomes: Vec<TurnAttachmentOutcome>,
}

/// Synchronous resolver installed by the composition root. Keeping images and
/// outcomes in one result prevents a second resolution from resetting the
/// per-turn attachment budget or disagreeing with what the model received.
pub type SteerAttachmentResolver = Arc<dyn Fn(&[AttachmentId]) -> SteerAttachments + Send + Sync>;

impl std::fmt::Debug for ReactorConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReactorConfig")
            .field("seed", &self.seed)
            .field("chunk_buffer", &self.chunk_buffer)
            .finish_non_exhaustive()
    }
}

/// One model round's result, after the stream pump folded the deltas.
/// `Settled` carries the measured wall-clock duration of the model call.
enum Round {
    Settled(ModelResponse, Option<u64>),
    Aborted,
    Failed(String),
}

/// Drives exactly one turn from `Preparing` to a terminal state.
pub struct Reactor {
    model: Arc<dyn ModelClient>,
    tools: Arc<dyn ToolRunner>,
    writer: Arc<dyn SessionWriter>,
    gates: Arc<dyn GateBroker>,
    sandbox: Arc<dyn SandboxPolicy>,
    events: TurnEvents,
    cancel: CancelToken,
    tools_schema: Vec<serde_json::Value>,
    /// Unscaled token cost of every entry in `tools_schema`, same order.
    /// Any writer of `tools_schema` must recompute this: the cache is only
    /// valid for the catalogue it was computed from.
    tools_schema_cost: Vec<u64>,
    temperature: Option<f32>,
    max_tokens: Option<u32>,
    reasoning_effort: Option<String>,
    chunk_buffer: usize,
    /// Catalogue snapshot used to batch this turn's tool calls.
    concurrency: Option<ConcurrencyTable>,
    machine: TurnMachine,
    history: Vec<ModelMessage>,
    /// Per-turn dynamic context appended after everything the turn appends, so
    /// the request keeps extending the previous turn's bytes.
    dynamic_tail: Vec<ModelMessage>,
    pending_user_message: Option<String>,
    assistant_message_item: Option<StreamItem>,
    reasoning_item: Option<StreamItem>,
    /// Calls of the current round, in model order.
    pending_calls: Vec<ToolCallRequest>,
    /// Gates not yet resolved, in model order.
    pending_approvals: Vec<ApprovalAsk>,
    /// `request_user_input` calls of the current round, in model order. Each
    /// one is asked in its own round so every ask gets its own answer row
    /// (A2).
    pending_user_inputs: Vec<UserInputAsk>,
    /// Gate-free calls of the current round. They are parked while the turn
    /// is blocked on a sibling gate and dispatch together with the chain
    /// resolution: dropping them would orphan their ids in the assistant row
    /// (A1).
    plain_calls: Vec<ToolCallRequest>,
    /// Calls already approved during the current gate chain.
    approved: Vec<ToolCallRequest>,
    /// Synthetic results produced by earlier denials in the chain.
    denied: Vec<SyntheticResult>,
    /// Mid-turn corrections. Drained at a *round boundary* (before the next
    /// model call), never in the middle of a tool-call/result pair: injecting
    /// there would hand the provider a history it considers malformed.
    steer: Option<Arc<SteerQueue>>,
    /// Corrections drained for the in-flight round but not yet committed to
    /// history/journal. They join the request through `request()` and are only
    /// committed once the model round actually consumes them (AG-02). Resolved
    /// images and outcomes stay with their own entry; a cancel restores the
    /// original text and attachment ids together.
    staged_steering: Vec<StagedSteering>,
    /// Composition-root resolver for one staged entry's attachments.
    steer_attachment_resolver: Option<SteerAttachmentResolver>,
    /// Guards against a second `turn_started` when `run()` is retried (AG-01).
    turn_started_written: bool,
    /// Recorded outcome, so a repeated `run()` is idempotent (AG-01).
    terminal_outcome: Option<TurnOutcome>,
    /// Monotonic gate id component so duplicate `call_id`s stay distinct.
    gate_seq: u64,
    /// `provider:model` of the client this turn was built with, stamped on
    /// the turn's user items. Empty provider/model strings stay unlabeled
    /// rather than printing a misleading `:` separator.
    model_label: Option<String>,
    /// Provider-calibrated multiplier for the shared token estimator.
    token_scale: f64,
    /// Estimate used for the most recent model request, retained so provider
    /// usage can calibrate the next one and compaction can report both sides.
    last_prompt_estimate: u64,
    /// Latest positive provider prompt-token reading for this turn.
    last_actual_prompt_tokens: Option<u64>,
    /// Composition of the most recently started request, emitted only after a
    /// positive provider usage reading confirms that request completed.
    last_context_usage: Option<ContextUsage>,
    /// A context-length rejection gets one forced compaction retry per turn.
    context_overflow_retried: bool,
}

/// One correction staged for the in-flight model round. Images and delivery
/// outcomes are resolved once, per entry, and reused by the request and commit.
#[derive(Debug, Clone, PartialEq)]
struct StagedSteering {
    text: String,
    attachment_ids: Vec<AttachmentId>,
    images: Vec<ModelImage>,
    outcomes: Vec<TurnAttachmentOutcome>,
}

/// Does this provider error say the prompt did not fit the window?
///
/// The error reaches the reactor as a rendered string, so this stays a needle
/// match — but only over phrasings that name the context window itself.
/// `request too large` is deliberately absent: gateways also answer HTTP 413
/// with it for body size (a base64 image, not history), and folding history for
/// that is an irreversible loss that buys nothing. Bare size phrasings
/// (`too many tokens`, `reduce the length`, `输入长度`) answer field-length and
/// TPM questions just as well, so they only count next to a window word, and a
/// quota answer never counts at all.
fn is_context_overflow_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    if [
        // OpenAI / DeepSeek / vLLM family.
        "context length",
        "context_length",
        "maximum context",
        "context window",
        // Anthropic: "input length and `max_tokens` exceed context limit: …".
        "context limit",
        // Chinese gateways.
        "上下文长度",
        "上下文窗口",
        "上下文上限",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return true;
    }
    // Only ever means the prompt itself did not fit.
    if lower.contains("prompt is too long") || lower.contains("prompt too long") {
        return true;
    }
    if [
        "429",
        "rate limit",
        "rate_limit",
        "tokens per minute",
        "quota",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return false;
    }
    let names_context = lower.contains("context") || lower.contains("上下文");
    names_context
        && [
            "input length and",
            "too many tokens",
            "reduce the length",
            "输入长度",
        ]
        .iter()
        .any(|needle| lower.contains(needle))
}

/// `provider:model` of the client this turn will call. The label is a
/// turn-time snapshot: a mid-session model switch applies to the next
/// turn, so only the client itself knows what this turn used.
fn model_label_of(model: &dyn ModelClient) -> Option<String> {
    let provider = model.provider_id().trim();
    let name = model.model().trim();
    if provider.is_empty() && name.is_empty() {
        return None;
    }
    Some(match (provider.is_empty(), name.is_empty()) {
        (true, false) => name.to_string(),
        (false, true) => provider.to_string(),
        _ => format!("{provider}:{name}"),
    })
}

impl Reactor {
    pub fn new(config: ReactorConfig) -> Self {
        let ReactorConfig {
            model,
            tools,
            writer,
            gates,
            sandbox,
            events,
            cancel,
            seed,
            machine,
            chunk_buffer,
            concurrency,
            steer_attachment_resolver,
        } = config;
        let tools_schema_cost = seed
            .tools
            .iter()
            .map(TokenEstimator::tool_schema_cost)
            .collect();
        Self {
            model_label: model_label_of(model.as_ref()),
            model,
            tools,
            writer,
            gates,
            sandbox,
            events,
            cancel,
            tools_schema: seed.tools,
            tools_schema_cost,
            temperature: seed.temperature,
            reasoning_effort: seed.reasoning_effort,
            max_tokens: seed.max_tokens,
            chunk_buffer,
            concurrency,
            machine,
            history: seed.messages,
            dynamic_tail: seed.dynamic_tail,
            pending_user_message: None,
            assistant_message_item: None,
            reasoning_item: None,
            pending_calls: Vec::new(),
            pending_approvals: Vec::new(),
            pending_user_inputs: Vec::new(),
            plain_calls: Vec::new(),
            approved: Vec::new(),
            denied: Vec::new(),
            steer: None,
            staged_steering: Vec::new(),
            steer_attachment_resolver,
            turn_started_written: false,
            terminal_outcome: None,
            gate_seq: 0,
            token_scale: 1.0,
            last_prompt_estimate: 0,
            last_actual_prompt_tokens: None,
            last_context_usage: None,
            context_overflow_retried: false,
        }
    }

    /// Attach a steering queue so a running turn can be corrected mid-flight.
    pub fn with_steering(mut self, queue: Arc<SteerQueue>) -> Self {
        self.steer = Some(queue);
        self
    }

    /// Drain queued corrections into staged entries. They are *staged*, not
    /// folded into history: the journal may only claim a correction the model
    /// actually received.
    pub fn drain_steering(&mut self) -> Vec<String> {
        self.stage_steering();
        self.staged_steering
            .iter()
            .map(|entry| entry.text.clone())
            .collect()
    }

    pub fn state(&self) -> TurnState {
        self.machine.state()
    }

    pub fn history(&self) -> &[ModelMessage] {
        &self.history
    }

    pub fn machine(&self) -> &TurnMachine {
        &self.machine
    }

    /// Append the user turn. Kept explicit so the caller controls ordering.
    pub fn push_user(&mut self, text: impl Into<String>) {
        let text = text.into();
        self.pending_user_message = Some(text.clone());
        self.history.push(ModelMessage::user(text));
    }

    /// Append a fully built user message, e.g. one carrying multimodal image
    /// parts from the composition root. The pending-text bookkeeping stays on
    /// `content` so the existing round-start path is unchanged.
    pub fn push_user_message(&mut self, message: ModelMessage) {
        self.pending_user_message = Some(message.content.clone());
        self.history.push(message);
    }

    /// Write the user-visible recovery note for an automatic recovery turn.
    ///
    /// The previous turn died on a transient model-request failure; without
    /// this row the recovery looks like the model answering out of nowhere.
    /// The note is a `Notice` item: it renders in the transcript but never
    /// enters the model seed (`conversation_history` replays only user /
    /// assistant / checkpoint rows), so recovery bookkeeping cannot pollute
    /// the conversation context. Best effort: a broken writer must not cost
    /// the recovery its terminal event, mirroring `finish`.
    pub async fn note_auto_recovery(&mut self, attempt: u32, reason: &str) {
        let item = ThreadItem::new(self.events.turn_id, ItemKind::Notice)
            .with_text(format!(
                "[auto recovery #{attempt}] the previous turn failed on a transient model error \
             ({reason}); retrying automatically"
            ))
            .completed();
        let _ = self.writer.append(self.events.item_created(item)).await;
    }

    /// Run the turn. Every exit path records exactly one terminal event: an
    /// I/O failure inside the loop is converged into a `Failed` outcome here
    /// instead of leaving a `turn_started` with no terminal (AG-01).
    pub async fn run(&mut self) -> Result<TurnOutcome> {
        if self.machine.state().is_terminal() {
            return Ok(self
                .terminal_outcome
                .clone()
                .unwrap_or(TurnOutcome::Completed));
        }
        match self.drive().await {
            Ok(outcome) => Ok(outcome),
            Err(err) => {
                if !self.turn_started_written || self.machine.state().is_terminal() {
                    return Err(err);
                }
                let outcome = TurnOutcome::failed(err.message.clone());
                if self.machine.state() != TurnState::Finalizing {
                    let _ = self.machine.enter(&Action::Finish {
                        outcome: outcome.clone(),
                    });
                }
                match self.finish(outcome).await {
                    Ok(outcome) => Ok(outcome),
                    // A broken writer cannot record a terminal; keep the more
                    // diagnostic original error rather than masking it.
                    Err(_) => Err(err),
                }
            }
        }
    }

    /// The loop body. Errors bubble to `run`, which owns terminalization.
    async fn drive(&mut self) -> Result<TurnOutcome> {
        self.prepare().await?;
        let mut input = TurnInput::new(
            self.machine.limits(),
            self.machine.progress(),
            InputKind::Start,
        );
        loop {
            let mut action = step(self.machine.state(), &input);
            if matches!(action, Action::CallModel { .. })
                && (self.has_pending_steering() || !self.staged_steering.is_empty())
            {
                // Staging changes the next prompt. Re-run the pure gate with the
                // new estimate before entering `AwaitingModel`; otherwise a late
                // correction could bypass compaction or the context hard limit.
                self.stage_steering();
                self.refresh_prompt_estimate();
                input.progress = self.machine.progress();
                action = step(self.machine.state(), &input);
            }
            let action = match action {
                Action::Finish { outcome } => self.rescue_pending_steering(outcome).await?,
                other => other,
            };
            self.machine
                .enter(&action)
                .map_err(|err| ArkError::internal(err.to_string()))?;
            input = match action {
                Action::CallModel { .. } => self.round_input().await?,
                Action::Dispatch(plan) => self.dispatch(plan).await?,
                Action::RequestApproval { call, summary } => {
                    self.ask_approval(call, summary).await?
                }
                Action::AskUser { call, prompt } => self.ask_user(call, prompt).await?,
                Action::Compact { keep_recent } => self.compact(keep_recent).await?,
                Action::Finish { outcome } => return self.finish(outcome).await,
                Action::Invalid { reason } => {
                    return Err(ArkError::internal(format!("invalid turn step: {reason}")))
                }
            };
            if let Some(outcome) = self.cancelled_outcome() {
                return self.finish(outcome).await;
            }
        }
    }

    /// Emit `turn_started` and repair the history before the first round.
    async fn prepare(&mut self) -> Result<()> {
        if !self.turn_started_written {
            self.writer.append(self.events.turn_started()).await?;
            self.turn_started_written = true;
        }
        if let Some(text) = self.pending_user_message.take() {
            // The turn's opening user item carries the attachment outcomes so
            // the durable item renders attachment chips after a replay, not
            // only while the live `turn_started` is observable. Steering
            // messages have no attachments of their own and stay bare.
            let mut item = ThreadItem::new(self.events.turn_id, ItemKind::UserMessage)
                .with_text(text)
                .completed();
            if let Some(label) = self.model_label.clone() {
                item = item.with_model(label);
            }
            if !self.events.attachment_outcomes().is_empty() {
                item = item.with_attachments(self.events.attachment_outcomes().to_vec());
            }
            self.writer.append(self.events.item_created(item)).await?;
        }
        let report = HistoryHygiene::new().repair(&mut self.history);
        debug_assert!(
            HistoryHygiene::new().is_legal(&self.history),
            "history must be provider-legal after repair, report: {report:?}"
        );
        // `Start` is budget-checked before the first model round. Include the
        // just-persisted user message here, otherwise an oversized initial
        // prompt bypasses compaction until after it has already reached the
        // provider.
        let estimate = self.estimate_request(&self.request());
        self.machine.set_prompt_estimate(estimate);
        Ok(())
    }

    /// A cancel that arrives between actions terminates the turn immediately.
    fn cancelled_outcome(&self) -> Option<TurnOutcome> {
        if self.cancel.is_cancelled() && !self.machine.state().is_terminal() {
            Some(TurnOutcome::aborted(
                self.cancellation_reason("turn interrupted"),
            ))
        } else {
            None
        }
    }

    /// Preserve a boundary-supplied detail for ordinary interrupts, while a
    /// process-owned reason such as shutdown remains distinguishable on disk.
    /// Only the shared `UserInterrupt` vocabulary maps to the fallback; an
    /// unknown string passes through unchanged (the previous behavior), so a
    /// future durable reason is never silently overwritten here.
    fn cancellation_reason(&self, fallback: &str) -> String {
        match self.cancel.reason().as_deref() {
            Some(reason) => match ark_common::CancelReason::from_durable(reason) {
                Some(ark_common::CancelReason::UserInterrupt) => fallback.to_string(),
                _ => reason.to_string(),
            },
            None => fallback.to_string(),
        }
    }

    fn request(&self) -> ModelRequest {
        ModelRequest {
            messages: self.request_messages(),
            tools: self.tools_schema.clone(),
            temperature: self.temperature,
            max_tokens: self.max_tokens,
            reasoning_effort: self.reasoning_effort.clone(),
        }
    }

    /// The model-visible messages: the history plus the corrections staged for
    /// the in-flight round, then the per-turn dynamic tail. Split out so a
    /// caller that already built the request can refresh only the messages
    /// after the history changed.
    fn request_messages(&self) -> Vec<ModelMessage> {
        let mut messages = self.history.clone();
        messages.extend(self.staged_messages());
        messages.extend(self.dynamic_tail.iter().cloned());
        messages
    }

    /// Staged corrections travel with the request but are committed to
    /// `history` only once the stream confirms the model consumed them.
    /// Each entry owns only the images resolved from its own attachment ids.
    fn staged_messages(&self) -> Vec<ModelMessage> {
        self.staged_steering
            .iter()
            .map(|staged| {
                let mut message = ModelMessage::user(staged.text.clone());
                message.images = staged.images.clone();
                message
            })
            .collect()
    }

    fn estimator(&self) -> TokenEstimator {
        TokenEstimator::new().with_scale(self.token_scale)
    }

    /// Estimate one request with the cached tool-schema costs, so neither a
    /// round nor a compaction re-serialises the catalogue.
    fn estimate_request(&self, request: &ModelRequest) -> u64 {
        self.estimator()
            .estimate_request_with_schema_costs(request, &self.tools_schema_cost)
    }

    fn refresh_prompt_estimate(&mut self) {
        let estimate = self.estimate_request(&self.request());
        self.machine.set_prompt_estimate(estimate);
    }

    /// Fold one provider prompt-token reading into the turn-local calibration.
    ///
    /// The heuristic error is systematic (characters per token), not random, so
    /// one reading of a large prompt already pins the multiplier. Smoothing it
    /// left a quarter of the error per round, which a two- or three-round turn
    /// never converges — the gate kept deciding on an estimate the provider had
    /// already contradicted. Tiny requests are still ignored so mock providers
    /// and one-token probes cannot dominate the multiplier.
    fn calibrate_token_estimate(&mut self, actual_prompt_tokens: u64) {
        if actual_prompt_tokens == 0 {
            return;
        }
        self.last_actual_prompt_tokens = Some(actual_prompt_tokens);
        let estimated = self.last_prompt_estimate;
        if estimated < 1_024 {
            return;
        }
        // `estimated` already carries the current multiplier, so the measured
        // ratio is applied to it instead of replacing it.
        let calibrated = self.token_scale * actual_prompt_tokens as f64 / estimated as f64;
        if !calibrated.is_finite() {
            return;
        }
        self.token_scale = self.estimator().with_scale(calibrated).scale();
    }

    /// A context-length rejection is a lower bound on the real prompt size: the
    /// request we estimated below the threshold did not fit. Raise the
    /// multiplier until the estimate reaches the threshold, so the next gate
    /// sees the overflow instead of sending the same oversized request again.
    ///
    /// The multiplier is clamped, so a heuristic that under-reports by more than
    /// the clamp allows cannot reach the threshold on its own; the provider
    /// already rejected this prefix, so the gate is told that directly.
    fn note_context_overflow(&mut self) {
        let estimated = self.last_prompt_estimate;
        let limit = self.machine.limits().context_limit_tokens;
        if estimated == 0 || estimated >= limit {
            return;
        }
        let calibrated = self.token_scale * limit as f64 / estimated as f64;
        if !calibrated.is_finite() {
            return;
        }
        self.token_scale = self.estimator().with_scale(calibrated).scale();
        let recalculated = self.estimate_request(&self.request());
        self.machine.set_prompt_estimate(recalculated.max(limit));
    }

    fn input_of(&self, kind: InputKind) -> TurnInput {
        let input = TurnInput::new(self.machine.limits(), self.machine.progress(), kind);
        match &self.concurrency {
            Some(table) => input.with_concurrency(table.clone()),
            None => input,
        }
    }

    fn interrupt_input(&self, reason: &str) -> TurnInput {
        self.input_of(InputKind::Interrupt {
            reason: reason.to_string(),
        })
    }

    /// Estimate the prefix and run one model round.
    ///
    /// Corrections are *staged* into the request. They are committed to history
    /// and the journal only after the model round was actually sent; a cancel
    /// inside `pump` restores them to the queue instead of silently dropping a
    /// 202-accepted steer (AG-02).
    async fn round_input(&mut self) -> Result<TurnInput> {
        match self.pump().await? {
            Round::Settled(response, duration_ms) => {
                self.commit_steering().await?;
                self.settle_model(response, duration_ms).await
            }
            Round::Failed(message) => {
                self.commit_steering().await?;
                if !self.context_overflow_retried
                    && is_context_overflow_error(&message)
                    && TurnBudget::new(self.machine.limits())
                        .compaction_available(&self.machine.progress())
                {
                    self.context_overflow_retried = true;
                    self.note_context_overflow();
                    Ok(self.input_of(InputKind::ContextOverflow { message }))
                } else {
                    Ok(self.input_of(InputKind::ModelFailed { message }))
                }
            }
            Round::Aborted => {
                self.restore_steering();
                let reason = self.cancellation_reason("turn interrupted");
                Ok(self.interrupt_input(&reason))
            }
        }
    }

    fn stage_steering(&mut self) {
        let entries = self.steer.as_ref().map(|q| q.drain()).unwrap_or_default();
        let resolver = &self.steer_attachment_resolver;
        self.staged_steering
            .extend(entries.into_iter().map(|entry| {
                let attachments = if entry.attachment_ids.is_empty() {
                    SteerAttachments::default()
                } else {
                    resolver
                        .as_ref()
                        .map_or_else(SteerAttachments::default, |resolve| {
                            resolve(&entry.attachment_ids)
                        })
                };
                StagedSteering {
                    text: entry.text,
                    attachment_ids: entry.attachment_ids,
                    images: attachments.images,
                    outcomes: attachments.outcomes,
                }
            }));
    }

    /// Commit staged corrections to history + durable journal. Only called
    /// after the model request really carried them. Each correction becomes a
    /// `UserMessage` item; the attachments it referenced record their delivery
    /// outcome on the item (image/preview/degraded/…), so replay renders the
    /// same chips the live stream showed. A queue without ids produces the
    /// old bare item.
    async fn commit_steering(&mut self) -> Result<()> {
        // Keep each entry staged until its durable item is written. If an append
        // fails, finish() restores the current entry and every later one.
        while !self.staged_steering.is_empty() {
            let staged = self.staged_steering[0].clone();
            let mut message = ModelMessage::user(staged.text.clone());
            message.images = staged.images.clone();
            self.history.push(message);
            self.writer
                .append(self.events.turn_steered(&staged.text))
                .await?;
            let mut item = ThreadItem::new(self.events.turn_id, ItemKind::UserMessage)
                .with_text(staged.text)
                .completed();
            if let Some(label) = self.model_label.clone() {
                item = item.with_model(label);
            }
            if !staged.outcomes.is_empty() {
                item = item.with_attachments(staged.outcomes);
            }
            self.writer.append(self.events.item_created(item)).await?;
            self.staged_steering.remove(0);
        }
        Ok(())
    }

    /// Put staged corrections back in order so a retry can deliver them, with
    /// the attachment ids they were queued with (AG-02).
    fn restore_steering(&mut self) {
        let staged = std::mem::take(&mut self.staged_steering);
        if let Some(queue) = &self.steer {
            queue.restore(
                staged
                    .into_iter()
                    .map(|entry| SteerEntry {
                        text: entry.text,
                        attachment_ids: entry.attachment_ids,
                    })
                    .collect(),
            );
        }
    }

    fn has_pending_steering(&self) -> bool {
        self.steer.as_ref().is_some_and(|queue| !queue.is_empty())
    }

    /// A correction that lands during the *final* model round would otherwise be
    /// lost: the queue only drains at round starts, and a tool-less settle ends
    /// the turn without another round — while the server has already answered
    /// 202 to the steer. Convert the finish into a zero-batch dispatch so the
    /// correction is journaled and the next round consumes it, still bounded by
    /// the round budget. A cancelled or budget-exhausted turn keeps its original
    /// finish instead: journaling the correction there would claim a message
    /// the model never sees, because the rescue round would abort at the next
    /// cancel check or fail the budget check after `turn_steered` was written.
    async fn rescue_pending_steering(&mut self, outcome: TurnOutcome) -> Result<Action> {
        if outcome != TurnOutcome::Completed
            || !self.has_pending_steering()
            || self.cancel.is_cancelled()
            || !matches!(
                TurnBudget::new(self.machine.limits()).check(&self.machine.progress()),
                BudgetVerdict::Allow
            )
        {
            return Ok(Action::Finish { outcome });
        }
        // Leave the correction queued. The zero-batch dispatch routes the next
        // decision through the normal staging + context gate; committing here
        // would journal a message before knowing whether it can be delivered.
        Ok(Action::Dispatch(DispatchPlan::default()))
    }

    /// Stream one model round, folding deltas into one response.
    ///
    /// The wall-clock window covers the whole provider call (connect plus
    /// stream): it is the per-round duration the usage event records, so the
    /// session strip sums model time only — never tool execution.
    async fn pump(&mut self) -> Result<Round> {
        let (sender, mut receiver) = mpsc::channel(self.chunk_buffer.max(1));
        // Clone the Arc so the stream borrows a local, not `self`.
        let model = Arc::clone(&self.model);
        let request = self.request();
        let context = self
            .estimator()
            .estimate_request_breakdown_with_schema_costs(&request, &self.tools_schema_cost);
        self.last_prompt_estimate = context.estimated_prompt_tokens;
        self.last_context_usage = Some(context);
        let stream = model.stream(request, sender);
        tokio::pin!(stream);
        let started = tokio::time::Instant::now();
        let mut acc = Accumulator::default();
        let mut result: Option<Result<ModelResponse>> = None;
        let mut open = true;
        while !(!open && result.is_some()) {
            tokio::select! {
                _ = self.cancel.cancelled() => return Ok(Round::Aborted),
                settled = &mut stream, if result.is_none() => {
                    result = Some(settled);
                }
                chunk = receiver.recv(), if open => match chunk {
                    Some(chunk) => self.observe(chunk, &mut acc).await?,
                    None => open = false,
                },
            }
        }
        let duration_ms = started.elapsed().as_millis().try_into().ok();
        match result {
            Some(Ok(response)) => Ok(Round::Settled(acc.finish(response), duration_ms)),
            Some(Err(err)) => Ok(Round::Failed(err.to_string())),
            None => Ok(Round::Failed(
                "model stream ended without a response".into(),
            )),
        }
    }

    /// Write one delta to the journal and fold it into the accumulator.
    async fn observe(&mut self, chunk: ModelChunk, acc: &mut Accumulator) -> Result<()> {
        match chunk {
            ModelChunk::TextDelta { delta } => {
                let item = self.ensure_stream_item(ItemKind::AssistantMessage).await?;
                self.writer
                    .append(self.events.text_delta(item, delta.clone()))
                    .await?;
                self.stream_item_mut(ItemKind::AssistantMessage)?
                    .text
                    .push_str(&delta);
                acc.text.push_str(&delta);
            }
            ModelChunk::ReasoningDelta { delta } => {
                let item = self.ensure_stream_item(ItemKind::Reasoning).await?;
                self.writer
                    .append(self.events.reasoning_delta(item, delta.clone()))
                    .await?;
                self.stream_item_mut(ItemKind::Reasoning)?
                    .text
                    .push_str(&delta);
            }
            ModelChunk::ToolCall {
                call_id,
                tool,
                arguments,
            } => {
                acc.calls
                    .push(ToolCallRequest::new(call_id, tool, arguments));
            }
            ModelChunk::Usage { usage } => acc.usage = Some(usage),
        }
        Ok(())
    }

    async fn ensure_stream_item(&mut self, kind: ItemKind) -> Result<ItemId> {
        let missing = match kind {
            ItemKind::AssistantMessage => self.assistant_message_item.is_none(),
            ItemKind::Reasoning => self.reasoning_item.is_none(),
            _ => unreachable!("only streamed item kinds are requested"),
        };
        if missing {
            let item = ThreadItem::new(self.events.turn_id, kind);
            self.writer
                .append(self.events.item_created(item.clone()))
                .await?;
            match kind {
                ItemKind::AssistantMessage => {
                    self.assistant_message_item = Some(StreamItem::from(item))
                }
                ItemKind::Reasoning => self.reasoning_item = Some(StreamItem::from(item)),
                _ => unreachable!("only streamed item kinds are requested"),
            }
        }
        Ok(self.stream_item_mut(kind)?.item_id)
    }

    fn stream_item_mut(&mut self, kind: ItemKind) -> Result<&mut StreamItem> {
        let item = match kind {
            ItemKind::AssistantMessage => self.assistant_message_item.as_mut(),
            ItemKind::Reasoning => self.reasoning_item.as_mut(),
            _ => unreachable!("only streamed item kinds are requested"),
        };
        match item {
            Some(item) => Ok(item),
            None => Err(ArkError::internal("stream item was not created")),
        }
    }

    async fn reconcile_assistant_item(&mut self, final_text: &str) -> Result<()> {
        if self.assistant_message_item.is_none() && !final_text.is_empty() {
            self.ensure_stream_item(ItemKind::AssistantMessage).await?;
        }
        if let Some(item) = self.assistant_message_item.as_mut() {
            item.text = final_text.to_string();
        }
        Ok(())
    }

    /// Complete each item opened by the current model round exactly once.
    async fn complete_stream_items(&mut self) -> Result<()> {
        for item in [
            self.assistant_message_item.take(),
            self.reasoning_item.take(),
        ]
        .into_iter()
        .flatten()
        {
            let completed = ThreadItem {
                item_id: item.item_id,
                turn_id: self.events.turn_id,
                kind: item.kind,
                status: ark_contract::ItemStatus::Completed,
                created_at: chrono::Utc::now(),
                text: Some(item.text),
                tool: None,
                detail: None,
                // StreamItem only buffers assistant/reasoning text, which never
                // carries a marker, attachments or a model label.
                marker: None,
                attachments: None,
                model: None,
            };
            self.writer
                .append(self.events.item_completed(completed))
                .await?;
        }
        Ok(())
    }

    /// Fold the settled response into history and build the `ModelSettled` input.
    ///
    /// `duration_ms` is the round's measured model-call wall time; it rides
    /// the authoritative usage event so every downstream projection (session
    /// strip, turn total) sums model time without re-timing anything.
    async fn settle_model(
        &mut self,
        response: ModelResponse,
        duration_ms: Option<u64>,
    ) -> Result<TurnInput> {
        let mut usage = response.usage.clone();
        usage.duration_ms = duration_ms;
        self.calibrate_token_estimate(usage.prompt_tokens);
        let mut calls = Vec::new();
        let mut user_inputs = Vec::new();
        for (round_index, (call_id, tool, arguments)) in
            response.tool_calls.clone().into_iter().enumerate()
        {
            // The policy is consulted **once**, here, and the decision travels
            // with the call. The executor consumes it instead of asking again,
            // which is what makes an approved `bash` actually runnable
            // (design §7.3, P1-5).
            let decision = self.sandbox.decide(&tool, &ToolArgs(arguments.clone()));
            let call = ToolCallRequest::new(call_id, tool, arguments)
                .with_sandbox(decision)
                .with_round_index(round_index as u32);
            // The user-input tool is intercepted before the dispatch plan is
            // built: it answers by asking a human, never by executing.
            if call.tool == USER_INPUT_TOOL {
                let prompt = extract_user_input_prompt(&call.arguments);
                user_inputs.push(UserInputAsk::new(call.clone(), prompt));
            }
            calls.push(call);
        }
        self.reconcile_assistant_item(&response.text).await?;
        self.record_assistant_turn(&response.text, &calls);
        self.machine.note_usage(&usage);
        let context_usage = self.last_context_usage.take();
        self.writer.append(self.events.usage(usage.clone())).await?;
        if usage.prompt_tokens > 0 {
            if let Some(context) = context_usage {
                // Composition is diagnostic: a failed metadata append must not
                // turn an already-settled model call into a failed turn.
                if let Err(error) = self.writer.append(self.events.context_usage(context)).await {
                    tracing::warn!(%error, "failed to persist context usage estimate");
                }
            }
        }
        self.complete_stream_items().await?;

        self.pending_calls = calls.clone();
        self.pending_user_inputs = user_inputs.clone();
        self.approved.clear();
        self.denied.clear();
        self.pending_approvals = self.approval_asks(&calls);
        // Everything that is neither an approval ask nor a user-input ask
        // runs without a gate; it must survive the gate chain untouched,
        // otherwise its ids stay orphaned in the assistant row (A1).
        let gated: std::collections::HashSet<&str> = self
            .pending_approvals
            .iter()
            .map(|ask| ask.call.call_id.as_str())
            .chain(
                self.pending_user_inputs
                    .iter()
                    .map(|ask| ask.call.call_id.as_str()),
            )
            .collect();
        self.plain_calls = calls
            .iter()
            .filter(|call| !gated.contains(call.call_id.as_str()))
            .cloned()
            .collect();
        let repeats = self.machine.repeats_for(&calls);
        let approvals = self.pending_approvals.clone();
        Ok(self
            .input_of(InputKind::ModelSettled {
                text: response.text,
                tool_calls: calls,
                repeats,
                usage,
            })
            .with_approvals(approvals)
            .with_user_inputs(user_inputs))
    }

    /// Record what the model said. Tool calls are attached to the assistant
    /// row via `tool_calls` so the following `ToolRole` rows stay paired;
    /// providers reject orphan tool messages.
    fn record_assistant_turn(&mut self, text: &str, calls: &[ToolCallRequest]) {
        if calls.is_empty() {
            if !text.is_empty() {
                self.history.push(ModelMessage::assistant(text));
            }
            return;
        }
        let calls: Vec<ToolCallRef> = calls
            .iter()
            .map(|call| ToolCallRef {
                call_id: call.call_id.clone(),
                name: call.tool.clone(),
                arguments: call.arguments.clone(),
            })
            .collect();
        self.history
            .push(ModelMessage::assistant_with_tool_calls(text, calls));
    }

    /// Write the terminal event, then land on the terminal state.
    async fn finish(&mut self, outcome: TurnOutcome) -> Result<TurnOutcome> {
        // Staged corrections have not reached the model. Restore them before
        // every terminal or error finish so accepted steers are never dropped.
        self.restore_steering();
        // Rendering items are best-effort: their append must never cost the
        // turn its terminal event (the old ordering did exactly that, AG-01).
        let _ = self.complete_stream_items().await;
        self.writer.finish(&outcome).await?;
        if self.machine.state() == TurnState::Finalizing {
            self.machine
                .mark_terminal()
                .map_err(|err| ArkError::internal(err.to_string()))?;
        }
        self.machine
            .settle(&outcome)
            .map_err(|err| ArkError::internal(err.to_string()))?;
        self.terminal_outcome = Some(outcome.clone());
        Ok(outcome)
    }
}

/// Render a call for the approval prompt.
fn summarize(call: &ToolCallRequest) -> String {
    let arguments = call.arguments.to_string();
    let args = ark_common::text::truncate_utf8(&arguments, 240);
    format!("{} {args}", call.tool)
}

/// The question shown to the user. Contract: `{"prompt": string}`; `question`
/// is accepted as a legacy alias so a model that guessed the field name still
/// reaches the gate instead of surfacing an empty prompt.
fn extract_user_input_prompt(arguments: &serde_json::Value) -> String {
    ["prompt", "question"]
        .iter()
        .find_map(|key| arguments.get(key).and_then(|value| value.as_str()))
        .unwrap_or_default()
        .to_string()
}

/// Turn one raw tool result into a recorded execution.
pub(crate) fn execution_of(
    call: &ToolCallRequest,
    output: Result<ToolOutput>,
    duration_ms: u64,
) -> ToolExecution {
    match output {
        Ok(output) => {
            let mut execution = if output.ok {
                ToolExecution::ok(call, output.content, duration_ms)
            } else {
                ToolExecution::failed(call, output.content, duration_ms)
            };
            execution.detail = output.detail;
            execution
        }
        Err(err) => ToolExecution::failed(call, err.to_string(), duration_ms),
    }
}

#[cfg(test)]
#[path = "reactor/tests/reactor_stream_tests.rs"]
mod tests;
