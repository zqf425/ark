//! Explicit compaction orchestration (design §7.1 compaction semantics).
//!
//! The checkpoint *rendering* lives in `ark-agent`; this module rebuilds it
//! from the durable items and persists a fresh notice. Kept out of the HTTP
//! handler so the route stays transport-only.

use std::sync::Arc;

use ark_common::{ThreadId, TurnId};
use ark_contract::{ItemKind, ItemMarker, ThreadItem, ThreadRuntimeSettings};
use ark_ports::SessionStore;

use crate::state::AppState;

/// What one compaction invocation did.
#[derive(Debug)]
pub enum CompactionOutcome {
    /// A fresh checkpoint notice was created for `turn_id`.
    Created { turn_id: TurnId, checkpoint: String },
}

/// Rebuild and persist a checkpoint from the thread's durable items.
///
/// A valid summary appends a *fresh* boundary: `conversation_history` replays only the
/// rows after the newest checkpoint, so a new note is what actually advances
/// the boundary. Returning the existing note would leave manual compaction a
/// no-op forever. The old rows stay on disk for rewind / export.
pub async fn ensure_checkpoint(
    state: &AppState,
    thread_id: ThreadId,
) -> ark_common::Result<CompactionOutcome> {
    let workspace_guard = state.workspace_gate.lock().await;
    let Some(_reservation) = state.turns.reserve_compaction(thread_id) else {
        return Err(ark_common::ArkError::new(
            ark_common::ArkErrorCode::Conflict,
            "thread already has a running turn or compaction",
        ));
    };
    drop(workspace_guard);

    let thread = state.store.get_thread(thread_id).await?;
    let threshold = manual_compaction_threshold(state, &thread.runtime);
    rebuild_checkpoint(&state.store, thread_id, threshold).await
}

async fn rebuild_checkpoint(
    store: &Arc<dyn SessionStore>,
    thread_id: ThreadId,
    context_limit_tokens: u64,
) -> ark_common::Result<CompactionOutcome> {
    let items = store.read_items(thread_id).await?;
    let messages = ark_agent::model_history(&items);
    let checkpoint = ark_agent::ContextCheckpoint::from_compaction_history(&messages);
    let checkpoint = checkpoint
        .render_for_compaction(
            context_limit_tokens.saturating_sub(1_024),
            &ark_agent::TokenEstimator::new(),
        )
        .ok_or_else(|| {
            ark_common::ArkError::validation(
                "cannot compact: no usable summary fits the model budget; history is unchanged",
            )
        })?;
    let turn_id = TurnId::new();
    let item = ThreadItem::new(turn_id, ItemKind::Notice)
        .with_text(checkpoint.clone())
        .with_marker(ItemMarker::ContextCheckpoint)
        .completed();
    store
        .append_event(
            thread_id,
            ark_contract::RuntimeEvent::ItemCreated {
                seq: 0,
                thread_id,
                turn_id,
                timestamp: chrono::Utc::now(),
                item,
            },
        )
        .await?;
    Ok(CompactionOutcome::Created {
        turn_id,
        checkpoint,
    })
}

fn manual_compaction_threshold(state: &AppState, runtime: &ThreadRuntimeSettings) -> u64 {
    state
        .base
        .providers
        .as_ref()
        .and_then(|providers| {
            providers.context_window_for(runtime.provider_id.as_deref(), runtime.model.as_deref())
        })
        .and_then(|window| window.compaction_threshold_tokens)
        .unwrap_or_else(|| {
            ark_common::compaction_threshold(ark_common::DEFAULT_CONTEXT_WINDOW_TOKENS, 0)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn manual_compaction_never_persists_a_header_or_discards_the_goal() {
        let dir = tempfile::tempdir().unwrap();
        let store: Arc<dyn SessionStore> = Arc::new(
            ark_store::FileSessionStore::open(ark_store::StoreConfig::new(dir.path())).unwrap(),
        );
        let thread_id = store.create_thread("compact").await.unwrap().thread_id;
        assert!(rebuild_checkpoint(&store, thread_id, 20_000).await.is_err());
        assert!(store.read_items(thread_id).await.unwrap().is_empty());

        let turn_id = TurnId::new();
        for text in ["core request ".repeat(20), "continue".into()] {
            let item = ThreadItem::new(turn_id, ItemKind::UserMessage)
                .with_text(text)
                .completed();
            store
                .append_event(
                    thread_id,
                    ark_contract::RuntimeEvent::ItemCreated {
                        seq: 0,
                        thread_id,
                        turn_id,
                        timestamp: chrono::Utc::now(),
                        item,
                    },
                )
                .await
                .unwrap();
        }
        for budget in [0, 10, 22] {
            let error = rebuild_checkpoint(&store, thread_id, 1024 + budget)
                .await
                .unwrap_err();
            assert_eq!(error.code, ark_common::ArkErrorCode::ValidationError);
            let items = store.read_items(thread_id).await.unwrap();
            assert_eq!(items.len(), 2);
            assert_eq!(ark_agent::model_history(&items).len(), 2);
        }
    }
}
