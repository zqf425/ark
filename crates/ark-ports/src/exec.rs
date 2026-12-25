//! Turn control primitives shared by the agent loop and the delegation runtime
//! (design §7.1).
//!
//! These are concrete types, not traits, on purpose: both sides of the child-run
//! boundary need the *same* handle — the reactor awaits/drains it while the
//! runtime aborts/steers through it — and a trait would force the executor to
//! downcast or bridge-copy between two objects wrapping one signal.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use ark_common::AttachmentId;
use tokio::sync::watch;

#[derive(Debug)]
struct Inner {
    sender: watch::Sender<Option<String>>,
}

/// A cloneable cancellation handle. Cloning shares the same signal.
#[derive(Debug, Clone)]
pub struct CancelToken {
    inner: Arc<Inner>,
}

impl Default for CancelToken {
    fn default() -> Self {
        Self::new()
    }
}

impl CancelToken {
    pub fn new() -> Self {
        let (sender, _receiver) = watch::channel(None);
        Self {
            inner: Arc::new(Inner { sender }),
        }
    }

    /// Trip the signal with the ordinary user-interrupt reason.
    pub fn cancel(&self) {
        self.cancel_with_reason(ark_common::CancelReason::UserInterrupt.as_durable_str());
    }

    /// Trip the signal with a durable reason. The first cancellation wins so a
    /// later shutdown cannot rewrite an earlier explicit user interrupt.
    pub fn cancel_with_reason(&self, reason: impl Into<String>) {
        let reason = reason.into();
        // `send_modify` holds the watch value's write lock while checking and
        // updating it, so concurrent interrupt/shutdown callers cannot replace
        // whichever reason arrived first. Unlike `send`, it also updates the
        // value when no receiver has subscribed yet.
        self.inner.sender.send_modify(|current| {
            if current.is_none() {
                *current = Some(reason);
            }
        });
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.sender.borrow().is_some()
    }

    /// The durable cancellation reason, when cancelled.
    pub fn reason(&self) -> Option<String> {
        self.inner.sender.borrow().clone()
    }

    /// Resolve when the token is cancelled. Cancel-safe: dropping this future
    /// never loses the signal, because the flag lives in the channel.
    pub async fn cancelled(&self) {
        let mut receiver = self.inner.sender.subscribe();
        if receiver.borrow().is_some() {
            return;
        }
        // Keep waiting while the channel is alive without a reason.
        while receiver.changed().await.is_ok() {
            if receiver.borrow().is_some() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::time::timeout;

    #[tokio::test]
    async fn token_starts_intact() {
        assert!(!CancelToken::new().is_cancelled());
    }

    #[tokio::test]
    async fn cancelled_future_resolves_after_cancel() {
        let token = CancelToken::new();
        let waiter = token.clone();
        let handle = tokio::spawn(async move { waiter.cancelled().await });
        token.cancel();
        timeout(Duration::from_secs(1), handle)
            .await
            .expect("waiter resolved")
            .unwrap();
        assert!(token.is_cancelled());
    }

    #[tokio::test]
    async fn cancelled_future_returns_immediately_when_already_cancelled() {
        let token = CancelToken::new();
        token.cancel();
        timeout(Duration::from_millis(50), token.cancelled())
            .await
            .expect("returns at once");
    }

    #[tokio::test]
    async fn cancel_is_idempotent() {
        let token = CancelToken::new();
        token.cancel();
        token.cancel();
        assert!(token.is_cancelled());
    }

    #[tokio::test]
    async fn clones_share_the_signal() {
        let token = CancelToken::new();
        let clone = token.clone();
        clone.cancel_with_reason("runtime shutting down");
        assert!(token.is_cancelled());
        assert_eq!(token.reason().as_deref(), Some("runtime shutting down"));
    }

    #[test]
    fn first_cancellation_reason_wins() {
        let token = CancelToken::new();
        token.cancel();
        token.cancel_with_reason("runtime shutting down");
        assert_eq!(token.reason().as_deref(), Some("turn interrupted"));
    }

    #[tokio::test]
    async fn pending_token_does_not_resolve_early() {
        let token = CancelToken::new();
        assert!(timeout(Duration::from_millis(20), token.cancelled())
            .await
            .is_err());
    }

    #[test]
    fn drains_in_arrival_order() {
        let queue = SteerQueue::new();
        assert!(queue.push("first"));
        assert!(queue.push("second"));
        let drained = queue.drain();
        let texts: Vec<&str> = drained.iter().map(|entry| entry.text.as_str()).collect();
        assert_eq!(texts, vec!["first", "second"]);
        assert!(queue.is_empty());
    }

    #[test]
    fn restore_puts_drained_texts_back_in_order() {
        let queue = SteerQueue::new();
        assert!(queue.push("first"));
        assert!(queue.push("second"));
        let drained = queue.drain();
        assert!(queue.is_empty());
        queue.restore(drained);
        let drained = queue.drain();
        let texts: Vec<&str> = drained.iter().map(|entry| entry.text.as_str()).collect();
        assert_eq!(texts, vec!["first", "second"]);
    }

    #[test]
    fn restore_keeps_newer_texts_after_the_restored_ones() {
        let queue = SteerQueue::new();
        assert!(queue.push("old"));
        let drained = queue.drain();
        assert!(queue.push("new"));
        queue.restore(drained);
        let drained = queue.drain();
        let texts: Vec<&str> = drained.iter().map(|entry| entry.text.as_str()).collect();
        assert_eq!(texts, vec!["old", "new"]);
    }

    #[test]
    fn blank_text_is_rejected() {
        let queue = SteerQueue::new();
        assert!(!queue.push("   "));
        assert!(queue.is_empty());
    }

    #[test]
    fn a_full_queue_reports_instead_of_dropping_silently() {
        let queue = SteerQueue::with_capacity(1);
        assert!(queue.push("a"));
        assert!(!queue.push("b"), "the caller must learn the queue is full");
        assert_eq!(queue.len(), 1);
    }

    #[test]
    fn attachments_ride_with_their_texts() {
        let id = AttachmentId::new();
        let queue = SteerQueue::new();
        assert!(queue.push_with_attachments("look at this", vec![id]));
        let drained = queue.drain();
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].text, "look at this");
        assert_eq!(drained[0].attachment_ids, vec![id]);
    }

    #[test]
    fn plain_steers_drain_no_attachment_ids() {
        let queue = SteerQueue::new();
        assert!(queue.push("text only"));
        let drained = queue.drain();
        assert_eq!(drained.len(), 1);
        assert!(drained[0].attachment_ids.is_empty());
        assert_eq!(drained[0].text, "text only");
    }

    #[test]
    fn a_cancelled_round_restores_queued_attachments() {
        let id = AttachmentId::new();
        let queue = SteerQueue::new();
        assert!(queue.push_with_attachments("retry this", vec![id]));
        let drained = queue.drain();
        assert!(queue.is_empty());
        queue.restore(drained);
        // The restored round must still carry the ids it was queued with.
        let restored = queue.drain();
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].attachment_ids, vec![id]);
        assert_eq!(restored[0].text, "retry this");
    }

    #[test]
    fn restore_keeps_accepted_entries_even_when_the_queue_is_full() {
        let queue = SteerQueue::with_capacity(1);
        assert!(queue.push("accepted"));
        let drained = queue.drain();
        assert!(queue.push("newer"));
        queue.restore(drained);
        let texts: Vec<String> = queue.drain().into_iter().map(|entry| entry.text).collect();
        assert_eq!(texts, vec!["accepted", "newer"]);
    }

    #[test]
    fn concurrent_pushes_all_survive() {
        let queue = std::sync::Arc::new(SteerQueue::with_capacity(64));
        let mut handles = Vec::new();
        for index in 0..8 {
            let queue = std::sync::Arc::clone(&queue);
            handles.push(std::thread::spawn(move || {
                for round in 0..4 {
                    queue.push(format!("{index}-{round}"));
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(queue.len(), 32);
        assert_eq!(queue.drain().len(), 32);
    }
}

/// A bounded queue of steering corrections for one turn.
///
/// Bounded on purpose: an unbounded queue lets a caller grow a turn's context
/// without limit, which is exactly the failure mode `context_pressure` exists to
/// prevent.
#[derive(Debug, Default)]
pub struct SteerQueue {
    /// One entry per queued correction. Text and its attachment ids live in
    /// the same entry so they drain, restore and drop together — never a text
    /// without the ids the user sent it with.
    pending: Mutex<VecDeque<SteerEntry>>,
    capacity: usize,
}

/// One queued correction: the instruction text plus the attachment ids the
/// user referenced with it (empty for a text-only steer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteerEntry {
    pub text: String,
    pub attachment_ids: Vec<AttachmentId>,
}

impl SteerQueue {
    /// Default capacity: enough for a few corrections, far below a context window.
    pub const DEFAULT_CAPACITY: usize = 16;

    pub fn new() -> Self {
        Self::with_capacity(Self::DEFAULT_CAPACITY)
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            pending: Mutex::new(VecDeque::new()),
            capacity: capacity.max(1),
        }
    }

    /// Queue `text`. Returns `false` when the queue is full, so the caller can
    /// report back instead of silently dropping the instruction.
    pub fn push(&self, text: impl Into<String>) -> bool {
        self.push_with_attachments(text, Vec::new())
    }

    /// Queue a correction that carries attachment ids. The ids must already be
    /// authorized for the turn's thread; the queue only transports them. The
    /// text is still required: a steer is an instruction, never bytes alone.
    pub fn push_with_attachments(
        &self,
        text: impl Into<String>,
        attachment_ids: Vec<AttachmentId>,
    ) -> bool {
        let text = text.into();
        let text = text.trim().to_string();
        if text.is_empty() {
            return false;
        }
        let Ok(mut pending) = self.pending.lock() else {
            return false;
        };
        if pending.len() >= self.capacity {
            return false;
        }
        pending.push_back(SteerEntry {
            text,
            attachment_ids,
        });
        true
    }

    /// Take everything queued so far, in arrival order.
    pub fn drain(&self) -> Vec<SteerEntry> {
        let Ok(mut pending) = self.pending.lock() else {
            return Vec::new();
        };
        pending.drain(..).collect()
    }

    /// Put drained corrections back at the front, preserving their order. Used
    /// when a model round is cancelled after draining but before the request
    /// was sent: a 202-accepted correction must not be silently lost (AG-02).
    ///
    /// Restore may temporarily exceed `capacity`: those entries were already
    /// accepted. New `push` calls still refuse once the queue is full.
    pub fn restore(&self, entries: Vec<SteerEntry>) {
        let Ok(mut pending) = self.pending.lock() else {
            return;
        };
        for (index, entry) in entries.into_iter().enumerate() {
            let len = pending.len();
            pending.insert(index.min(len), entry);
        }
    }

    pub fn len(&self) -> usize {
        self.pending
            .lock()
            .map(|pending| pending.len())
            .unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A bounded queue of mid-turn system notices for one turn.
///
/// Notices differ from [`SteerQueue`] entries in two ways: they are *system*
/// context (never a user message), and each one carries the durable
/// notification ids it delivers so the turn can acknowledge exactly what the
/// model was shown. Bounded for the same reason as steering: an unbounded queue
/// grows one turn's context without limit.
#[derive(Debug)]
pub struct NoticeQueue {
    pending: Mutex<VecDeque<NoticeEntry>>,
    /// Notification ids this turn already owns: the seed inbox plus everything
    /// queued since. A completion that arrives twice (at-least-once delivery)
    /// must not reach the model twice in one turn.
    seen: Mutex<std::collections::HashSet<String>>,
    capacity: usize,
}

/// One queued notice: the rendered system text plus the durable notification
/// ids it delivers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeEntry {
    pub text: String,
    pub notification_ids: Vec<String>,
}

impl Default for NoticeQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl NoticeQueue {
    /// Default capacity: one turn cannot be handed more notices than a single
    /// completion batch delivers.
    pub const DEFAULT_CAPACITY: usize = 8;

    pub fn new() -> Self {
        Self::with_capacity(Self::DEFAULT_CAPACITY)
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            pending: Mutex::new(VecDeque::new()),
            seen: Mutex::new(std::collections::HashSet::new()),
            capacity: capacity.max(1),
        }
    }

    /// Record notifications this turn already carries in its seed inbox.
    ///
    /// Without it a completion still unacknowledged at turn start would be
    /// injected a second time mid-turn, because the durable inbox cannot tell
    /// "delivered" from "acknowledged".
    /// Takes a slice of String ids and returns ().
    pub fn mark_seen(&self, notification_ids: &[String]) {
        if notification_ids.is_empty() {
            return;
        }
        // Match push's lock order. A completion may already have been queued
        // while the parent was reading the durable seed.
        let Ok(mut pending) = self.pending.lock() else {
            return;
        };
        let Ok(mut seen) = self.seen.lock() else {
            return;
        };
        pending.retain(|entry| {
            entry.notification_ids.is_empty()
                || entry
                    .notification_ids
                    .iter()
                    .any(|id| !notification_ids.contains(id))
        });
        seen.extend(notification_ids.iter().cloned());
    }

    /// Queue one notice. Returns `false` when it is blank, already owned by this
    /// turn, or the queue is full, so the caller can fall back to the
    /// turn-boundary delivery path instead of dropping the notification.
    pub fn push(&self, entry: NoticeEntry) -> bool {
        if entry.text.trim().is_empty() {
            return false;
        }
        let Ok(mut pending) = self.pending.lock() else {
            return false;
        };
        if pending.len() >= self.capacity {
            return false;
        }
        let Ok(mut seen) = self.seen.lock() else {
            return false;
        };
        let mut entry = entry;
        if !entry.notification_ids.is_empty() {
            entry
                .notification_ids
                .retain(|id| !seen.contains(id.as_str()));
            if entry.notification_ids.is_empty() {
                return false;
            }
        }
        seen.extend(entry.notification_ids.iter().cloned());
        pending.push_back(entry);
        true
    }

    /// Notification ids this turn already owns, including seed inbox entries.
    pub fn seen_ids(&self) -> std::collections::HashSet<String> {
        self.seen
            .lock()
            .map(|seen| seen.clone())
            .unwrap_or_default()
    }

    /// Take everything queued so far, in arrival order.
    pub fn drain(&self) -> Vec<NoticeEntry> {
        let Ok(mut pending) = self.pending.lock() else {
            return Vec::new();
        };
        pending.drain(..).collect()
    }

    /// Put drained notices back at the front, preserving their order. Used when
    /// a round ends without the model consuming them (abort or model-request
    /// failure): they stay unacknowledged in the durable inbox.
    ///
    /// Restore may temporarily exceed `capacity` so an already-staged notice is
    /// never dropped. New `push` calls still refuse once the queue is full.
    pub fn restore(&self, entries: Vec<NoticeEntry>) {
        let Ok(mut pending) = self.pending.lock() else {
            return;
        };
        for (index, entry) in entries.into_iter().enumerate() {
            let len = pending.len();
            pending.insert(index.min(len), entry);
        }
    }

    pub fn len(&self) -> usize {
        self.pending
            .lock()
            .map(|pending| pending.len())
            .unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod notice_queue_tests {
    use super::{NoticeEntry, NoticeQueue};

    fn entry(text: &str, ids: &[&str]) -> NoticeEntry {
        NoticeEntry {
            text: text.to_string(),
            notification_ids: ids.iter().map(|id| id.to_string()).collect(),
        }
    }

    #[test]
    fn blank_notices_are_rejected() {
        let queue = NoticeQueue::new();
        assert!(!queue.push(entry("   ", &["n1"])));
        assert!(queue.is_empty());
    }

    #[test]
    fn a_full_queue_reports_instead_of_dropping_silently() {
        let queue = NoticeQueue::with_capacity(1);
        assert!(queue.push(entry("first", &["n1"])));
        assert!(!queue.push(entry("second", &["n2"])));
        assert_eq!(queue.len(), 1);
    }

    #[test]
    fn a_failed_round_restores_notices_ahead_of_newer_ones() {
        let queue = NoticeQueue::new();
        assert!(queue.push(entry("first", &["n1"])));
        let drained = queue.drain();
        assert!(queue.is_empty());
        assert!(queue.push(entry("second", &["n2"])));
        queue.restore(drained);
        let texts: Vec<String> = queue.drain().into_iter().map(|item| item.text).collect();
        assert_eq!(texts, vec!["first", "second"]);
    }

    #[test]
    fn a_repeated_notification_is_not_queued_twice() {
        let queue = NoticeQueue::new();
        assert!(queue.push(entry("child finished", &["n1"])));
        assert!(!queue.push(entry("child finished", &["n1"])));
        assert_eq!(queue.len(), 1);
    }

    #[test]
    fn a_seeded_notification_is_never_injected_again() {
        let queue = NoticeQueue::new();
        queue.mark_seen(&["n1".to_string()]);
        assert!(!queue.push(entry("child finished", &["n1"])));
        assert!(queue.push(entry("another child", &["n2"])));
        assert_eq!(queue.len(), 1);
    }

    #[test]
    fn the_seed_claims_already_queued_notifications_without_dropping_others() {
        let queue = NoticeQueue::new();
        assert!(queue.push(entry("already seeded", &["n1"])));
        assert!(queue.push(entry("new arrival", &["n2"])));
        queue.mark_seen(&["n1".to_string()]);
        assert!(!queue.push(entry("duplicate", &["n1"])));
        let notices = queue.drain();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].text, "new arrival");
    }

    #[test]
    fn notification_ids_ride_with_their_text() {
        let queue = NoticeQueue::new();
        assert!(queue.push(entry("child finished", &["n1", "n2"])));
        let drained = queue.drain();
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].notification_ids, vec!["n1", "n2"]);
    }

    #[test]
    fn restore_keeps_accepted_notices_even_when_the_queue_is_full() {
        let queue = NoticeQueue::with_capacity(1);
        assert!(queue.push(entry("first", &["n1"])));
        let drained = queue.drain();
        assert!(queue.push(entry("second", &["n2"])));
        queue.restore(drained);
        let ids: Vec<String> = queue
            .drain()
            .into_iter()
            .flat_map(|item| item.notification_ids)
            .collect();
        assert_eq!(ids, vec!["n1", "n2"]);
    }

    #[test]
    fn a_partial_duplicate_notice_only_injects_unseen_ids() {
        let queue = NoticeQueue::new();
        queue.mark_seen(&["n1".to_string()]);
        assert!(queue.push(entry("mixed", &["n1", "n2"])));
        let drained = queue.drain();
        assert_eq!(drained[0].notification_ids, vec!["n2"]);
    }
}
