//! Context compaction: fold the middle of the history into one checkpoint
//! note while keeping the system prefix and the recent tail verbatim.

use super::*;
use crate::context::checkpoint::{is_failure_line, retained_tail_fingerprint};

/// Prefix of the in-memory plan restate row pushed by `compact_history`.
/// Marker identity for the retain that deduplicates restates across repeated
/// compactions; the restate is never journalled, so this prefix is only ever
/// matched inside the live history. The trailing newline is part of the
/// marker on purpose: the turn-seed header is
/// `[thread plan - current objective and progress]`, which does NOT match —
/// the retain must never delete a seed row that `keep_recent` kept in the
/// retained window (review M1). The restate render always emits
/// `[thread plan]\n<rows>`, so a header-less line cannot exist.
pub(super) const PLAN_RESTATE_PREFIX: &str = "[thread plan]\n";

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
pub(super) fn is_context_overflow_error(message: &str) -> bool {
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

impl Reactor {
    pub(super) fn estimator(&self) -> TokenEstimator {
        TokenEstimator::new().with_scale(self.token_scale)
    }

    /// Estimate one request with the cached tool-schema costs, so neither a
    /// round nor a compaction re-serialises the catalogue.
    pub(super) fn estimate_request(&self, request: &ModelRequest) -> u64 {
        self.estimator()
            .estimate_request_with_schema_costs(request, &self.tools_schema_cost)
    }

    pub(super) fn refresh_prompt_estimate(&mut self) {
        let estimate = self.estimate_live_prompt();
        self.machine.set_prompt_estimate(estimate);
    }

    /// Estimate the live prompt without cloning tool schemas or the request envelope.
    pub(super) fn estimate_live_prompt(&self) -> u64 {
        let messages = self.request_messages(&self.history);
        self.estimator()
            .estimate_messages_with_schema_costs(&messages, &self.tools_schema_cost)
    }

    /// Fold one provider prompt-token reading into the turn-local calibration.
    ///
    /// The heuristic error is systematic (characters per token), not random, so
    /// one reading of a large prompt already pins the multiplier. Smoothing it
    /// left a quarter of the error per round, which a two- or three-round turn
    /// never converges — the gate kept deciding on an estimate the provider had
    /// already contradicted. Tiny requests are still ignored so mock providers
    /// and one-token probes cannot dominate the multiplier.
    pub(super) fn calibrate_token_estimate(&mut self, actual_prompt_tokens: u64) {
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
    pub(super) fn note_context_overflow(&mut self) {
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
        let recalculated = self.estimate_live_prompt();
        self.machine.set_prompt_estimate(recalculated.max(limit));
    }

    pub(super) fn failure_input(&mut self, message: String) -> TurnInput {
        if !is_context_overflow_error(&message) {
            return self.input_of(InputKind::ModelFailed { message });
        }
        let retried = self.context_overflow_retried;
        if !retried {
            self.context_overflow_retried = true;
            self.note_context_overflow();
        }
        self.input_of(InputKind::ContextOverflow { message, retried })
    }

    /// Compact the prefix. The in-memory history is replaced immediately; the
    /// journal records a checkpoint item that becomes the durable boundary for
    /// the next turn (`arkd::wiring::history::conversation_history`).
    pub(super) async fn compact(&mut self, keep_recent: usize) -> Result<TurnInput> {
        self.writer.append(self.events.compaction_started()).await?;
        // One request snapshot serves both estimates: rebuilding it deep-clones
        // the whole history, and only the messages change across the fold.
        let mut request = self.request();
        let prompt_tokens_before = self.estimate_request(&request);
        let (removed, checkpoint, microcompacted_tool_outputs) = self.compact_history(keep_recent);
        // Only the provider can confirm the new prefix fits. A local fold
        // cannot refund the turn's single forced overflow retry.
        // Measure the *shortened* history so the budget can decide whether one
        // more compaction is needed. Only a fold that left the prefix above the
        // threshold spends the retry budget: that is the case that can loop
        // (nothing foldable is left, or the kept tail alone overflows), while a
        // fold that brought the prefix back under the limit is the threshold
        // working as designed and may repeat as the turn grows.
        let estimator = self.estimator();
        request.messages = self.request_messages(&self.history);
        let estimate = self.estimate_request(&request);
        self.machine.set_prompt_estimate(estimate);
        if estimate >= self.machine.limits().context_limit_tokens {
            self.machine.note_compaction(removed);
        }
        let checkpoint_chars = checkpoint
            .as_ref()
            .map_or(0, |text| text.chars().count() as u32);
        if let Some(text) = checkpoint {
            let item = ThreadItem::new(self.events.turn_id, ItemKind::Notice)
                .with_text(text)
                .with_marker(ark_contract::item::ItemMarker::ContextCheckpoint)
                .completed();
            self.writer.append(self.events.item_created(item)).await?;
        }
        self.writer
            .append(self.events.compaction_completed(CompactionReport {
                removed_items: removed,
                checkpoint_chars,
                prompt_tokens_before,
                prompt_tokens_after: estimate,
                actual_prompt_tokens: self.last_actual_prompt_tokens,
                token_scale: estimator.scale(),
                microcompacted_tool_outputs,
            }))
            .await?;
        Ok(self.input_of(InputKind::CompactionSettled {
            removed_items: removed,
        }))
    }

    /// Keep every non-generated system row, then fold the oldest dialogue under
    /// a complete request budget. The durable checkpoint includes the retained
    /// tail because the next turn replays only rows after its boundary.
    ///
    /// Returns `(removed, checkpoint, microcompacted tool results)`.
    pub(super) fn compact_history(&mut self, keep_recent: usize) -> (u32, Option<String>, u32) {
        let mut parts = partition_history(&self.history);
        // A previous checkpoint can itself exceed a smaller model's budget
        // even with only the new request after it. Keep that suffix verbatim.
        let resize = parts.foldable.len() < 2;
        let previous = self
            .history
            .iter()
            .rfind(|row| is_generated_checkpoint(row));
        if resize && previous.is_none() {
            return (0, None, 0);
        }
        // Extraction reads the untouched history on purpose: the retained-tail
        // fingerprint it records must match what the next boundary sees, and its
        // typed evidence must describe the original tool output rather than a
        // truncation marker. Shortening stale output first breaks both.
        let checkpoint = crate::context::ContextCheckpoint::from_compaction_history(&self.history);
        let plan = checkpoint.plan_restate();
        let estimator = self.estimator();
        let Some((checkpoint_text, tail_budget)) =
            self.budget_checkpoint(&parts, &checkpoint, plan.as_deref(), &estimator)
        else {
            return (0, None, 0);
        };
        let requested = keep_recent.max(1);
        let maximum = max_tail_count(&parts.foldable, requested);
        let mut retained = if resize {
            Some(parts.foldable.len())
        } else {
            legal_tail_count(&parts.foldable, requested, tail_budget, &estimator)
        };
        let mut microcompacted = 0;
        if !matches!(retained, Some(count) if count >= maximum) {
            // The budget cannot hold the tail the caller asked for. Shortening
            // stale tool output keeps more rows verbatim than folding them into
            // the checkpoint would, and the journal still holds every byte.
            microcompacted = microcompact_tool_outputs(&mut parts.foldable);
            retained = legal_tail_count(&parts.foldable, requested, tail_budget, &estimator);
        }
        let Some(retained) = retained else {
            return (0, None, 0);
        };
        let removed = parts.foldable.len() - retained;
        let rendered = format!(
            "{checkpoint_text}\n{}",
            checkpoint_bookkeeping(
                removed,
                retained,
                retained_tail_fingerprint(&parts.foldable[parts.foldable.len() - retained..])
            )
        );
        if resize
            && previous.is_some_and(|old| {
                estimator.estimate_text(&rendered) >= estimator.estimate_text(&old.content)
            })
        {
            return (0, None, 0);
        }
        self.history = parts.protected;
        self.history.push(ModelMessage::system(rendered.clone()));
        self.history
            .extend_from_slice(&parts.foldable[parts.foldable.len() - retained..]);
        if let Some(plan) = plan {
            self.history.push(ModelMessage::system(plan));
        }
        (removed as u32, Some(rendered), microcompacted)
    }

    fn budget_checkpoint(
        &self,
        parts: &CompactionParts,
        checkpoint: &crate::context::ContextCheckpoint,
        plan: Option<&str>,
        estimator: &TokenEstimator,
    ) -> Option<(String, u64)> {
        // The same builder feeds the real model request and both estimates,
        // so newly staged child notices, steering and dynamic context agree.
        let mut fixed = self.request_messages(&parts.protected);
        if let Some(plan) = plan {
            fixed.push(ModelMessage::system(plan));
        }
        let fixed_tokens =
            estimator.estimate_messages_with_schema_costs(&fixed, &self.tools_schema_cost);
        let target = self
            .machine
            .limits()
            .context_limit_tokens
            .saturating_sub(COMPACTION_SAFETY_TOKENS);
        // A suffix starting with a tool result must keep the declaration.
        // Reserve that entire last group before sizing the checkpoint.
        let start = if parts.foldable.is_empty() {
            0
        } else {
            parts
                .foldable
                .iter()
                .rposition(|row| row.role != ModelRole::Tool)?
        };
        let minimum_tail: u64 = parts.foldable[start..]
            .iter()
            .map(|row| estimator.estimate_message(row))
            .sum();
        let ledger = checkpoint_bookkeeping(parts.foldable.len(), parts.foldable.len(), 0);
        let note_reserve = estimator.estimate_message(&ModelMessage::system(format!("\n{ledger}")));
        let available = target.checked_sub(fixed_tokens + minimum_tail)?;
        let text =
            checkpoint.render_for_compaction(available.checked_sub(note_reserve)?, estimator)?;
        let cost = estimator.estimate_message(&ModelMessage::system(format!("{text}\n{ledger}")));
        // Calibrated token counts can round when joining text and bookkeeping.
        if cost > available {
            return None;
        }
        Some((text, target - fixed_tokens - cost))
    }
}

/// Shorten stale successful tool results in place.
///
/// Only called when the budget cannot hold the tail the caller asked for, so
/// output the budget would have kept anyway is never truncated. The newest
/// results stay verbatim: they are what the model is reasoning about right now,
/// and that bound is independent of `keep_recent`, which counts messages rather
/// than evidence. Failures stay verbatim too — a diagnostic is the one output a
/// later round must not have to reconstruct.
fn microcompact_tool_outputs(messages: &mut [ModelMessage]) -> u32 {
    const KEEP_RECENT_TOOL_RESULTS: usize = 3;
    const MAX_TOOL_RESULT_CHARS: usize = 512;
    const MARKER: &str = "[tool output microcompacted; original remains in thread events]";

    let tool_indices: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter_map(|(index, message)| (message.role == ModelRole::Tool).then_some(index))
        .collect();
    let stale = tool_indices.len().saturating_sub(KEEP_RECENT_TOOL_RESULTS);
    let mut changed = 0;
    for index in tool_indices.into_iter().take(stale) {
        let message = &mut messages[index];
        if message.content.chars().count() <= MAX_TOOL_RESULT_CHARS
            || message
                .content
                .lines()
                .find(|line| !line.trim().is_empty())
                .is_some_and(is_failure_line)
            || message.content.contains(MARKER)
        {
            continue;
        }
        let chars: Vec<char> = message.content.chars().collect();
        let head: String = chars.iter().take(MAX_TOOL_RESULT_CHARS / 2).collect();
        let tail: String = chars
            .iter()
            .rev()
            .take(MAX_TOOL_RESULT_CHARS / 2)
            .rev()
            .collect();
        message.content = format!("{head}\n[... truncated ...]\n{tail}\n{MARKER}");
        changed += 1;
    }
    changed
}

const COMPACTION_SAFETY_TOKENS: u64 = 1_024;

fn checkpoint_bookkeeping(removed: usize, retained: usize, fingerprint: u64) -> String {
    format!(
        "[{removed} earlier messages compacted]\n[retained tail already summarized: {retained}; fingerprint: {fingerprint:016x}]"
    )
}

struct CompactionParts {
    protected: Vec<ModelMessage>,
    foldable: Vec<ModelMessage>,
}

fn partition_history(history: &[ModelMessage]) -> CompactionParts {
    let checkpoint_start = history
        .iter()
        .rposition(is_generated_checkpoint)
        .map_or(0, |index| index + 1);
    let mut parts = CompactionParts {
        protected: history[..checkpoint_start]
            .iter()
            .filter(|message| {
                message.role == ModelRole::System
                    && !is_generated_checkpoint(message)
                    && !message.content.starts_with(PLAN_RESTATE_PREFIX)
            })
            .cloned()
            .collect(),
        foldable: Vec::new(),
    };
    for message in &history[checkpoint_start..] {
        if is_generated_checkpoint(message) {
            continue;
        }
        if message.role == ModelRole::System {
            if !message.content.starts_with(PLAN_RESTATE_PREFIX) {
                parts.protected.push(message.clone());
            }
        } else {
            parts.foldable.push(message.clone());
        }
    }
    parts
}

/// Upper bound on the retained tail: the requested count, never the whole
/// foldable region — a fold that removes nothing is not a fold.
fn max_tail_count(messages: &[ModelMessage], requested: usize) -> usize {
    requested.min(messages.len().saturating_sub(1))
}

fn legal_tail_count(
    messages: &[ModelMessage],
    requested: usize,
    budget: u64,
    estimator: &TokenEstimator,
) -> Option<usize> {
    let maximum = max_tail_count(messages, requested);
    if maximum == 0 {
        return None;
    }
    // One pass over the foldable region builds both tables the walk below
    // reads: the cost of every suffix and the nearest non-tool row at or before
    // each index. Re-estimating the whole candidate tail per count it tries is
    // quadratic in the tail, and this picks exactly the same tail.
    let len = messages.len();
    let mut suffix_costs = vec![0u64; len + 1];
    for index in (0..len).rev() {
        suffix_costs[index] =
            suffix_costs[index + 1] + estimator.estimate_message(&messages[index]);
    }
    let mut nearest_non_tool = vec![usize::MAX; len];
    let mut last = usize::MAX;
    for (index, message) in messages.iter().enumerate() {
        if message.role != ModelRole::Tool {
            last = index;
        }
        nearest_non_tool[index] = last;
    }
    for count in (1..=maximum).rev() {
        // A tail may not start on a tool result: back the cut up to the row
        // that declares the call. `usize::MAX` means the region is tools only,
        // which is the same dead end as a cut at index 0.
        let start = nearest_non_tool[len - count];
        if start == 0 || start == usize::MAX {
            continue;
        }
        if suffix_costs[start] <= budget {
            return Some(len - start);
        }
    }
    None
}
