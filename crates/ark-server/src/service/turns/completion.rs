//! Completion belongs to the admitted turn, independent of the short HTTP
//! registry history. Only a lost supervisor notification requires a replay.
use crate::state::{AppState, TurnEnd, TurnSource};
use ark_common::{ArkError, ArkErrorCode, Result, ThreadId, TurnId};
use ark_contract::{ItemKind, RuntimeEvent, TurnSummary};
use ark_ports::SessionStore;
use std::future::Future;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

const RECOVERY_TIMEOUT: Duration = Duration::from_secs(5);

/// The scheduler and IM pipeline need no access to the registry, runtime
/// configuration, interactive gates or provider credentials to run a turn.
#[async_trait::async_trait]
pub(crate) trait BackgroundTurns: Sync {
    /// Accept one TurnSource on a ThreadId. Returns a StartedTurn receipt.
    async fn start_observed(&self, thread: ThreadId, source: TurnSource) -> Result<StartedTurn>;

    /// Consume a StartedTurn and optional live RuntimeEvent receiver. Returns
    /// the final TurnReply or an error if the outcome cannot be established.
    async fn wait_observed(
        &self,
        turn: StartedTurn,
        live: Option<mpsc::Receiver<RuntimeEvent>>,
    ) -> Result<TurnReply>;

    /// Return whether the service is shutting down as a bool.
    fn is_shutting_down(&self) -> bool;
}

#[async_trait::async_trait]
impl BackgroundTurns for AppState {
    async fn start_observed(&self, thread: ThreadId, source: TurnSource) -> Result<StartedTurn> {
        super::start_turn_as_at_epoch(self, thread, source, Vec::new(), None).await
    }

    async fn wait_observed(
        &self,
        turn: StartedTurn,
        live: Option<mpsc::Receiver<RuntimeEvent>>,
    ) -> Result<TurnReply> {
        turn.wait(self.store.as_ref(), live, self.shutdown_started())
            .await
    }

    fn is_shutting_down(&self) -> bool {
        AppState::is_shutting_down(self)
    }
}

pub(crate) struct StartedTurn {
    pub(crate) summary: TurnSummary,
    pub(super) done: oneshot::Receiver<Result<TurnEnd>>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum TurnReply {
    Completed(Option<String>),
    /// Execution is durably complete. A failed text read must not cause the
    /// channel to redeliver the user's request and repeat side effects.
    ReplyUnavailable,
    Failed(String),
    Aborted(String),
}

impl StartedTurn {
    /// Await a TurnReply using SessionStore, an optional live RuntimeEvent
    /// receiver and a shutdown future. An unknown verdict returns an error.
    async fn wait(
        self,
        store: &dyn SessionStore,
        live: Option<mpsc::Receiver<RuntimeEvent>>,
        shutdown: impl Future<Output = ()>,
    ) -> Result<TurnReply> {
        tokio::select! {
            biased;
            _ = shutdown => Err(ArkError::new(
                ArkErrorCode::RuntimeUnavailable, "runtime shut down before the turn finished"
            )),
            result = self.wait_inner(store, live) => result,
        }
    }

    async fn wait_inner(
        mut self,
        store: &dyn SessionStore,
        mut live: Option<mpsc::Receiver<RuntimeEvent>>,
    ) -> Result<TurnReply> {
        let thread = self.summary.thread_id;
        let turn = self.summary.turn_id;
        let end = loop {
            tokio::select! {
                biased;
                result = &mut self.done => break match result {
                    Ok(result) => result?,
                    Err(_) => durable_end(store, thread, turn).await?,
                },
                event = async { live.as_mut().expect("live receiver").recv().await }, if live.is_some() => {
                    let Some(event) = event else {
                        live = None;
                        continue;
                    };
                    if let Some(end) = terminal(event, thread, turn) {
                        break end;
                    }
                }
            }
        };
        match end {
            TurnEnd::Completed | TurnEnd::CompletedWithPendingCompletions => {
                match final_reply(store, thread, turn).await {
                    Ok(text) => Ok(TurnReply::Completed(text)),
                    Err(error) => {
                        tracing::warn!(%thread, %turn, code = ?error.code, "completed turn reply unavailable");
                        Ok(TurnReply::ReplyUnavailable)
                    }
                }
            }
            TurnEnd::Failed { message, .. } => Ok(TurnReply::Failed(message)),
            TurnEnd::Aborted(reason) => Ok(TurnReply::Aborted(reason)),
        }
    }
}

fn terminal(event: RuntimeEvent, thread: ThreadId, turn: TurnId) -> Option<TurnEnd> {
    if event.thread_id() != thread {
        return None;
    }
    match event {
        RuntimeEvent::TurnCompleted { turn_id, .. } if turn_id == turn => Some(TurnEnd::Completed),
        RuntimeEvent::TurnFailed {
            turn_id,
            message,
            model_request_failed,
            ..
        } if turn_id == turn => Some(TurnEnd::Failed {
            message,
            model_request_failed,
        }),
        RuntimeEvent::TurnAborted {
            turn_id, reason, ..
        } if turn_id == turn => Some(TurnEnd::Aborted(reason)),
        _ => None,
    }
}

async fn durable_end(store: &dyn SessionStore, thread: ThreadId, turn: TurnId) -> Result<TurnEnd> {
    let events = tokio::time::timeout(RECOVERY_TIMEOUT, store.replay_interaction_events(thread))
        .await
        .map_err(|_| ArkError::store("timed out recovering the turn outcome"))??;
    events
        .into_iter()
        .rev()
        .find_map(|event| terminal(event, thread, turn))
        .ok_or_else(|| ArkError::store("turn finished without a durable outcome"))
}

async fn final_reply(
    store: &dyn SessionStore,
    thread: ThreadId,
    turn: TurnId,
) -> Result<Option<String>> {
    let items = store.read_items(thread).await?;
    Ok(items
        .iter()
        .rev()
        .filter(|item| item.turn_id == turn && item.kind == ItemKind::AssistantMessage)
        .filter_map(|item| item.text.as_deref().map(str::trim))
        .find(|text| !text.is_empty())
        .map(str::to_owned))
}
