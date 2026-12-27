//! Bounded, process-local receipts for queued starts. Keys have the lifetime
//! of the renderer queue and are independent of server-assigned turn IDs.
use super::{start_turn, validate_turn_text};
use crate::state::AppState;
use ark_common::{ArkError, Result, ThreadId, TurnRequestId};
use ark_contract::{TurnRequest, TurnSummary};
use std::collections::{hash_map::RandomState, VecDeque};
use std::hash::BuildHasher;
use std::sync::{Mutex, PoisonError};
use tokio::sync::watch;

type StartResult = Option<Result<TurnSummary>>;
struct Subscription {
    receiver: watch::Receiver<StartResult>,
    owner: Option<watch::Sender<StartResult>>,
}

const MAX_RECEIPTS: usize = 2048;

#[derive(Default)]
pub(crate) struct TurnReceipts {
    entries: Mutex<VecDeque<Receipt>>,
    hash: RandomState,
}

struct Receipt {
    thread: ThreadId,
    id: TurnRequestId,
    fingerprint: u64,
    receiver: watch::Receiver<StartResult>,
}

impl TurnReceipts {
    /// Release all cached starts for a durably deleted ThreadId.
    pub(crate) fn forget(&self, thread: ThreadId) {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|r| r.thread != thread);
    }

    fn reserve(
        &self,
        thread: ThreadId,
        id: TurnRequestId,
        body: &TurnRequest,
    ) -> Result<Subscription> {
        let fingerprint = self.hash.hash_one((&body.text, &body.attachment_ids));
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(r) = entries.iter().find(|r| r.thread == thread && r.id == id) {
            if r.fingerprint != fingerprint {
                return Err(ArkError::validation(
                    "request_id already used with different turn data",
                ));
            }
            return Ok(Subscription {
                receiver: r.receiver.clone(),
                owner: None,
            });
        }
        if entries.len() >= MAX_RECEIPTS {
            // An in-flight start must never be evicted. A completed
            // subscription remains readable by its original waiters.
            let oldest = entries
                .iter()
                .position(|r| r.receiver.borrow().is_some() || r.receiver.has_changed().is_err())
                .ok_or_else(|| ArkError::conflict("too many concurrent turn requests"))?;
            entries.remove(oldest);
        }
        let (sender, receiver) = watch::channel(None);
        entries.push_back(Receipt {
            thread,
            id,
            fingerprint,
            receiver: receiver.clone(),
        });
        Ok(Subscription {
            receiver,
            owner: Some(sender),
        })
    }

    fn remove_failed(&self, receiver: &watch::Receiver<StartResult>) {
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        entries.retain(|r| !r.receiver.same_channel(receiver));
    }
}

/// Accept a TurnRequest once per (ThreadId, TurnRequestId), returning its
/// TurnSummary on retry. Failed registrations such as 409 remain retryable.
pub(crate) async fn start_user_request(
    state: &AppState,
    thread: ThreadId,
    body: TurnRequest,
) -> Result<TurnSummary> {
    let Some(id) = body.request_id else {
        return start_turn(state, thread, body.text, body.attachment_ids).await;
    };
    validate_turn_text(&body.text)?;
    let Subscription {
        mut receiver,
        owner,
    } = state.turns.receipts.reserve(thread, id, &body)?;
    if let Some(sender) = owner {
        // Own registration through publication even if the HTTP client
        // disconnects during the title write, before the worker is spawned.
        let app = state.clone();
        let key = receiver.clone();
        tokio::spawn(async move {
            let result = start_turn(&app, thread, body.text, body.attachment_ids).await;
            if result.is_err() {
                app.turns.receipts.remove_failed(&key);
            }
            sender.send_replace(Some(result));
        });
    }
    let result = receiver
        .wait_for(Option::is_some)
        .await
        .map_err(|_| ArkError::internal("turn registration stopped without a receipt"))?;
    result.as_ref().expect("received turn start").clone()
}
