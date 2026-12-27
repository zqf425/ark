//! A live parent owns the only interactive route for its children. The
//! dispatch snapshot contains names and permission bounds, never credentials.
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use super::{
    ApprovalReply, ApprovalRequest, DenyAllGates, GateBroker, GateFuture, TurnEvents,
    UserInputRequest,
};
use ark_common::{ChildId, Result, ThreadId, TurnId};
use ark_ports::{CancelToken, EventSink};

#[derive(Clone, Default)]
pub struct ParentTurns(Arc<Mutex<HashMap<(ThreadId, TurnId), LiveParent>>>);

#[derive(Clone)]
pub struct LiveParent {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub autonomy: ark_common::Autonomy,
    interactive: Option<Arc<dyn GateBroker>>,
    closed: CancelToken,
}

/// Held only by the parent runner. Any exit, including a dropped runner,
/// removes the route and wakes children still waiting for a human answer.
pub struct ParentLease {
    turns: ParentTurns,
    key: (ThreadId, TurnId),
}

impl LiveParent {
    /// Return bool indicating whether this parent accepts interactive approvals.
    pub fn is_interactive(&self) -> bool {
        self.interactive.is_some()
    }
}

impl Drop for ParentLease {
    fn drop(&mut self) {
        if let Some(parent) = self
            .turns
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.key)
        {
            parent.closed.cancel();
        }
    }
}

impl ParentTurns {
    /// Bind ThreadId and TurnId to an optional provider/model (&str, &str),
    /// Autonomy cap and optional Arc<dyn GateBroker>. Returns ParentLease.
    pub fn enter(
        &self,
        thread: ThreadId,
        turn: TurnId,
        provider: Option<(&str, &str)>,
        autonomy: ark_common::Autonomy,
        interactive: Option<Arc<dyn GateBroker>>,
    ) -> ParentLease {
        let parent = LiveParent {
            provider: provider.map(|(id, _)| id.to_owned()),
            model: provider.map(|(_, model)| model.to_owned()),
            autonomy,
            interactive,
            closed: CancelToken::new(),
        };
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((thread, turn), parent);
        ParentLease {
            turns: self.clone(),
            key: (thread, turn),
        }
    }

    /// Resolve the snapshot for a (ThreadId, TurnId) pair, returning
    /// Option<LiveParent> only while that exact turn owns the lease.
    pub fn get(&self, thread: ThreadId, turn: TurnId) -> Option<LiveParent> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&(thread, turn))
            .cloned()
    }

    /// Resolve a live interactive (ThreadId, TurnId) for ChildId using the shared
    /// EventSink. Returns a denying GateBroker when the parent has closed.
    pub fn child_gates(
        &self,
        thread: ThreadId,
        turn: TurnId,
        child: ChildId,
        sink: Arc<dyn EventSink>,
    ) -> Arc<dyn GateBroker> {
        if let Some(parent) = self.get(thread, turn) {
            if let Some(interactive) = parent.interactive {
                return Arc::new(ChildGates {
                    child,
                    events: TurnEvents::new(thread, turn),
                    closed: parent.closed,
                    sink,
                    interactive,
                });
            }
        }
        // Never turn a previously interactive child into an unattended allow
        // just because its parent completed while the child was queued.
        Arc::new(DenyAllGates)
    }
}

struct ChildGates {
    child: ChildId,
    events: TurnEvents,
    closed: CancelToken,
    sink: Arc<dyn EventSink>,
    interactive: Arc<dyn GateBroker>,
}

impl GateBroker for ChildGates {
    fn prepare_approval(&self, request: ApprovalRequest) -> Result<GateFuture<ApprovalReply>> {
        if self.closed.is_cancelled() {
            return DenyAllGates.prepare_approval(request);
        }
        let id = request.approval_id.clone();
        let summary = format!("[delegate_task/{}] {}", self.child, request.summary);
        let event = self
            .events
            .approval_requested(&id, request.tool(), &summary);
        let reply = self.interactive.prepare_approval(request)?;
        let events = self.events.clone();
        let closed = self.closed.clone();
        let sink = Arc::clone(&self.sink);
        Ok(Box::pin(async move {
            let (mut tx, rx) = tokio::sync::oneshot::channel();
            // The child reactor may drop its gate future on cancellation.
            // Keep ownership of the matching parent close event in that case.
            tokio::spawn(async move {
                match sink
                    .publish_child(events.thread_id, events.turn_id, event)
                    .await
                {
                    Ok(true) => {}
                    Ok(false) => {
                        let _ = tx.send(Ok(ApprovalReply::denied("parent turn rewound")));
                        return;
                    }
                    Err(error) => {
                        let _ = tx.send(Err(error));
                        return;
                    }
                }
                let result = tokio::select! {
                    biased;
                    _ = closed.cancelled() => Ok(ApprovalReply::denied("parent turn ended")),
                    _ = tx.closed() => Ok(ApprovalReply::denied("child turn ended")),
                    result = reply => result,
                };
                let resolved = events
                    .approval_resolved(&id, result.as_ref().is_ok_and(ApprovalReply::approved));
                let persisted = sink
                    .publish_child(events.thread_id, events.turn_id, resolved)
                    .await;
                let _ = tx.send(match persisted {
                    Ok(true) => result,
                    Ok(false) => Ok(ApprovalReply::denied("parent turn rewound")),
                    Err(error) => Err(error),
                });
            });
            rx.await
                .map_err(|_| ark_common::ArkError::internal("child approval bridge stopped"))?
        }))
    }

    fn prepare_user_input(&self, request: UserInputRequest) -> Result<GateFuture<String>> {
        DenyAllGates.prepare_user_input(request)
    }
}
