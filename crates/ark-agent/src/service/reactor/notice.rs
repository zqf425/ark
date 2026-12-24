//! Mid-turn system notices: child results delivered inside a running turn.
//!
//! A background child that finishes while the parent turn is still running used
//! to wait for the turn to end and then start a *new* automatic continuation
//! turn. The notice queue closes that gap: the completion is staged at the next
//! round boundary of the turn that is already running, so the model sees the
//! result in the span it is working in.
//!
//! Staging mirrors steering exactly: the notice joins the request, and only a
//! round the model actually consumed journals it and acknowledges the durable
//! notification. An aborted or failed round puts it back on the queue.

use super::*;

impl Reactor {
    /// Attach the notice queue so child results reach the running turn.
    pub fn with_notices(mut self, queue: Arc<NoticeQueue>) -> Self {
        self.notice = Some(queue);
        self
    }

    /// Notification ids the model actually received during this turn.
    pub fn delivered_notifications(&self) -> &[String] {
        &self.delivered_notifications
    }

    pub(super) fn has_pending_notices(&self) -> bool {
        self.notice.as_ref().is_some_and(|queue| !queue.is_empty())
    }

    /// Drain queued notices into staged entries for the in-flight round.
    ///
    /// Staged, not committed: the journal may only claim a notice the model
    /// actually received.
    pub(super) fn stage_notices(&mut self) {
        let entries = self
            .notice
            .as_ref()
            .map(|queue| queue.drain())
            .unwrap_or_default();
        self.staged_notices.extend(entries);
    }

    /// Staged notices ride the request as system context, never as user text.
    pub(super) fn staged_notice_messages(&self) -> Vec<ModelMessage> {
        self.staged_notices
            .iter()
            .map(|entry| ModelMessage::system(entry.text.clone()))
            .collect()
    }

    /// Journal delivered notices and record the ids they acknowledge.
    pub(super) async fn commit_notices(&mut self) -> Result<()> {
        while let Some(entry) = self.staged_notices.first().cloned() {
            let item = ThreadItem::new(self.events.turn_id, ItemKind::Notice)
                .with_text(entry.text.clone())
                .completed();
            self.writer.append(self.events.item_created(item)).await?;
            // Keep the result visible after a tool call. Ordinary notices
            // remain outside the next turn's durable history projection.
            self.history.push(ModelMessage::system(entry.text));
            self.delivered_notifications.extend(entry.notification_ids);
            self.staged_notices.remove(0);
        }
        Ok(())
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
    pub(super) async fn rescue_pending_inputs(&mut self, outcome: TurnOutcome) -> Result<Action> {
        if outcome != TurnOutcome::Completed
            || !(self.has_pending_steering() || self.has_pending_notices())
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
    /// Return notices the model never saw to the queue.
    pub(super) fn restore_notices(&mut self) {
        let staged = std::mem::take(&mut self.staged_notices);
        if let Some(queue) = &self.notice {
            queue.restore(staged);
        }
    }
}
