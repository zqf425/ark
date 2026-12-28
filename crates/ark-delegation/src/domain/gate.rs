//! Concurrency budget for child runs (design §7.8).
//!
//! Two numbers decide what happens to a spawn:
//!
//! * `limit` — children allowed to *run* at once;
//! * `max_queued` — children allowed to *wait* for a slot.
//!
//! Anything beyond both fails fast instead of queueing without bound. That is the
//! mainline behaviour as well: an unbounded backlog turns one busy parent into a
//! memory leak plus a pile of model requests nobody is waiting for any more.
//!
//! The gate is generic rather than per-parent: the runtime passes the policy in
//! on every acquire, so a settings change applies to the next child without the
//! gate holding a stale copy of the limit.

use ark_common::{ArkError, ArkErrorCode, Result};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::oneshot;

/// Outcome of a failed acquire.
pub const ERR_QUEUE_FULL: &str = "delegation child-run queue is full";

/// Build the error a saturated spawn returns.
pub fn acquire_error(limit: usize, max_queued: usize) -> ArkError {
    ArkError::new(
        ArkErrorCode::Conflict,
        format!(
            "{ERR_QUEUE_FULL} (max_concurrency={limit}, max_queued={max_queued}); \
             wait for a running child to finish or raise the limit in Settings"
        ),
    )
}

#[derive(Default)]
struct Inner {
    active: usize,
    waiters: VecDeque<oneshot::Sender<SlotGuard>>,
}

impl Inner {
    fn live_queue_len(&mut self) -> usize {
        self.waiters.retain(|waiter| !waiter.is_closed());
        self.waiters.len()
    }
}

/// Slot gate shared by every child spawn in the process.
pub struct SlotGate {
    inner: Mutex<Inner>,
}

impl Default for SlotGate {
    fn default() -> Self {
        Self::new()
    }
}

impl SlotGate {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Children holding a slot right now.
    pub fn active(&self) -> usize {
        self.lock().active
    }

    /// Children waiting for a slot right now.
    pub fn queued(&self) -> usize {
        self.lock().live_queue_len()
    }

    /// Take a slot, waiting in the queue if all slots are busy.
    ///
    /// Returns [`ERR_QUEUE_FULL`]-shaped `Conflict` when both the slots and the
    /// queue are saturated, so a parent turn gets an actionable message instead
    /// of hanging.
    pub async fn acquire(self: &Arc<Self>, limit: usize, max_queued: usize) -> Result<SlotGuard> {
        let limit = limit.max(1);
        let waiter = {
            let mut inner = self.lock();
            if inner.active < limit {
                inner.active += 1;
                None
            } else {
                // Only scan for cancelled waiters when the queue looks full.
                if inner.waiters.len() >= max_queued && inner.live_queue_len() >= max_queued {
                    return Err(acquire_error(limit, max_queued));
                }
                let (tx, rx) = oneshot::channel();
                inner.waiters.push_back(tx);
                Some(rx)
            }
        };

        if let Some(rx) = waiter {
            // Ownership moves with the message. If this task is cancelled after
            // send but before polling rx again, dropping the receiver drops the
            // transferred guard and returns the slot.
            Ok(rx.await.map_err(|_| {
                ArkError::new(
                    ArkErrorCode::RuntimeUnavailable,
                    "delegation slot gate closed while waiting",
                )
            })?)
        } else {
            Ok(SlotGuard::new(Arc::clone(self)))
        }
    }

    /// Hand the slot to the next waiter, or free it.
    fn release(self: &Arc<Self>) {
        let mut inner = self.lock();
        while let Some(waiter) = inner.waiters.pop_front() {
            // A failed send returns the guard. Disarm it while keeping `active`
            // unchanged: this release call still owns the original slot.
            if let Err(returned) = waiter.send(SlotGuard::new(Arc::clone(self))) {
                returned.abandon();
                continue;
            }
            return;
        }
        inner.active = inner.active.saturating_sub(1);
    }
}

/// Holds one slot; releases on drop, including on cancel and panic.
pub struct SlotGuard {
    gate: Option<Arc<SlotGate>>,
}

impl SlotGuard {
    fn new(gate: Arc<SlotGate>) -> Self {
        Self { gate: Some(gate) }
    }

    fn abandon(mut self) {
        self.gate = None;
    }
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        if let Some(gate) = self.gate.take() {
            gate.release();
        }
    }
}

impl std::fmt::Debug for SlotGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SlotGuard")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn slots_are_reused_after_drop() {
        let gate = Arc::new(SlotGate::new());
        let first = gate.acquire(1, 4).await.unwrap();
        assert_eq!(gate.active(), 1);
        drop(first);
        assert_eq!(gate.active(), 0);
        let second = gate.acquire(1, 4).await.unwrap();
        assert_eq!(gate.active(), 1);
        drop(second);
    }

    #[tokio::test]
    async fn a_saturated_gate_and_queue_fail_fast() {
        let gate = Arc::new(SlotGate::new());
        let _held = gate.acquire(1, 0).await.unwrap();
        let err = gate.acquire(1, 0).await.unwrap_err();
        assert_eq!(err.code, ArkErrorCode::Conflict);
        assert!(err.message.contains("queue is full"), "{}", err.message);
    }

    #[tokio::test]
    async fn a_waiter_is_woken_when_a_slot_frees() {
        let gate = Arc::new(SlotGate::new());
        let held = gate.acquire(1, 4).await.unwrap();

        let waiting = {
            let gate = Arc::clone(&gate);
            tokio::spawn(async move {
                let guard = gate.acquire(1, 4).await.unwrap();
                // Hold briefly so the assertion below sees a transferred slot.
                tokio::time::sleep(Duration::from_millis(20)).await;
                drop(guard);
            })
        };

        // Let the waiter register, then free the slot.
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(gate.queued(), 1);
        drop(held);

        waiting.await.unwrap();
        assert_eq!(gate.active(), 0);
    }

    #[tokio::test]
    async fn a_cancelled_waiter_does_not_swallow_the_slot() {
        // A parent turn that is interrupted while queued must not leak the slot.
        let gate = Arc::new(SlotGate::new());
        let held = gate.acquire(1, 4).await.unwrap();

        let waiting = {
            let gate = Arc::clone(&gate);
            tokio::spawn(async move { gate.acquire(1, 4).await })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
        waiting.abort();
        let _ = waiting.await;
        tokio::time::sleep(Duration::from_millis(20)).await;

        drop(held);
        // The dead waiter must be skipped and the slot returned to the pool.
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(gate.active(), 0);
        let again = gate.acquire(1, 4).await.unwrap();
        assert_eq!(gate.active(), 1);
        drop(again);
    }

    #[tokio::test]
    async fn cancelled_waiters_free_queue_capacity_before_any_slot_is_released() {
        let gate = Arc::new(SlotGate::new());
        let _held = gate.acquire(1, 1).await.unwrap();
        // Poll each acquire to Pending, then drop it without releasing the slot.
        // The second waiter must fit even if nobody queried the queue length.
        for _ in 0..2 {
            tokio::select! {
                biased;
                result = gate.acquire(1, 1) => panic!("expected to queue, got {result:?}"),
                _ = std::future::ready(()) => {}
            }
        }
        assert_eq!(gate.queued(), 0);
    }

    #[tokio::test]
    async fn a_waiter_cancelled_after_slot_transfer_still_releases_it() {
        let gate = Arc::new(SlotGate::new());
        let held = gate.acquire(1, 4).await.unwrap();
        let waiting = {
            let gate = Arc::clone(&gate);
            tokio::spawn(async move { gate.acquire(1, 4).await })
        };
        while gate.queued() == 0 {
            tokio::task::yield_now().await;
        }

        // Transfer the slot, then cancel before the waiter is polled again. The
        // receiver owns the slot as soon as send succeeds, even if it never runs.
        drop(held);
        waiting.abort();
        assert!(waiting.await.unwrap_err().is_cancelled());

        assert_eq!(
            gate.active(),
            0,
            "an abandoned transfer must not leak a slot"
        );
        let again = gate.acquire(1, 4).await.unwrap();
        drop(again);
    }

    #[tokio::test]
    async fn concurrent_acquires_respect_the_limit() {
        let gate = Arc::new(SlotGate::new());
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let gate = Arc::clone(&gate);
            tasks.push(tokio::spawn(async move {
                let guard = gate.acquire(2, 32).await.unwrap();
                assert!(gate.active() <= 2, "limit must hold: {}", gate.active());
                tokio::time::sleep(Duration::from_millis(5)).await;
                drop(guard);
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }
        assert_eq!(gate.active(), 0);
    }
}
