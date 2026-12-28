//! Seed a transcript and its resume cursor from one command to the session writer.
//! The child run log and process-owned controls have separate lifetimes.

use super::{summary_of, thread_has_active_children};
use crate::service::attachment_auth::attachment_ids;
use crate::state::{closes_turn, AppState};
use ark_common::{Result, ThreadId};
use ark_contract::{
    ChildCompletionNotice, EventKind, PendingApprovalView, PendingUserInputView, RuntimeEvent,
    ThreadDetail, ThreadRuntimeSnapshot, TurnSummary,
};
use ark_ports::{ItemSnapshot, ThreadMeta};
use std::collections::{HashMap, HashSet};

const MAX_CHILD_COMPLETION_NOTICES: usize = 50;
const PARENT_KINDS: &[EventKind] = &[EventKind::AttachmentAssociated, EventKind::ChildCompleted];
const GATE_KINDS: &[EventKind] = &[
    EventKind::TurnCompleted,
    EventKind::TurnFailed,
    EventKind::TurnAborted,
    EventKind::ApprovalRequested,
    EventKind::ApprovalResolved,
    EventKind::UserInputRequested,
    EventKind::UserInputResolved,
];

/// Read ThreadDetail for a parent ThreadId, including its live controls and child log.
pub(crate) async fn parent_detail(state: &AppState, id: ThreadId) -> Result<ThreadDetail> {
    let meta = state.store.get_thread(id).await?;
    let snapshot = parent_snapshot(state, id).await?;
    let records = state.store.list_child_runs(id).await?;
    let controls = live_controls(state, id, &snapshot.replay.events).await;
    let mut detail = transcript(meta, snapshot);
    detail.child_ids = ark_ports::latest_child_runs(records)
        .into_iter()
        .map(|record| record.child_id)
        .collect();
    detail.summary.running = controls.active_turn.is_some();
    detail.summary.children_active = thread_has_active_children(state, id);
    detail.runtime_snapshot = controls;
    Ok(detail)
}

async fn parent_snapshot(state: &AppState, id: ThreadId) -> Result<ItemSnapshot> {
    if state.turns.dispatched_for(id).is_none() {
        let seed = state.store.read_item_snapshot(id, PARENT_KINDS).await?;
        if state.turns.dispatched_for(id).is_none() {
            return Ok(seed);
        }
        // A turn may register and open a gate while an idle read is queued.
        // Replace the whole snapshot once so the client never skips its request.
    }
    let kinds = [PARENT_KINDS, GATE_KINDS].concat();
    state.store.read_item_snapshot(id, &kinds).await
}

/// Read ThreadDetail for an already authorized child ThreadId from its own writer.
pub(crate) async fn child_detail(state: &AppState, id: ThreadId) -> Result<ThreadDetail> {
    let meta = state.store.get_thread(id).await?;
    let snapshot = state
        .store
        .read_item_snapshot(id, &[EventKind::AttachmentAssociated])
        .await?;
    Ok(transcript(meta, snapshot))
}

fn transcript(meta: ThreadMeta, snapshot: ItemSnapshot) -> ThreadDetail {
    let mut summary = summary_of(&meta);
    summary.last_seq = Some(snapshot.replay.watermark);
    ThreadDetail {
        summary,
        items: snapshot.items,
        child_ids: Vec::new(),
        child_completions: recent_child_completions(&snapshot.replay.events),
        attachment_ids: attachment_ids(&snapshot.replay.events),
        runtime: meta.runtime,
        runtime_snapshot: ThreadRuntimeSnapshot::default(),
    }
}

fn recent_child_completions(events: &[RuntimeEvent]) -> Vec<ChildCompletionNotice> {
    let mut ids = HashSet::new();
    let mut notices: Vec<_> = events
        .iter()
        .rev()
        .filter_map(RuntimeEvent::child_completion_notice)
        .filter(|notice| ids.insert(notice.notification_id.clone()))
        .take(MAX_CHILD_COMPLETION_NOTICES)
        .collect();
    notices.reverse();
    notices
}

async fn live_controls(
    state: &AppState,
    id: ThreadId,
    events: &[RuntimeEvent],
) -> ThreadRuntimeSnapshot {
    let Some(active) = state.turns.dispatched_for(id) else {
        return ThreadRuntimeSnapshot::default();
    };
    let turn = active.turn_id;
    if events.iter().any(|event| closes_turn(event, turn)) {
        return ThreadRuntimeSnapshot::default();
    }
    let mut snapshot = pending_requests(active, events);
    if snapshot.pending_approvals.is_empty() && snapshot.pending_user_inputs.is_empty() {
        return snapshot;
    }

    // Registration normally precedes publication. Recheck a missing waiter
    // once, without a lock or another replay that could move the cursor.
    let mut approvals = state.gates.pending_approval_ids();
    let mut inputs = state.gates.pending_user_input_ids();
    if snapshot
        .pending_approvals
        .iter()
        .any(|row| !approvals.contains(&row.approval_id))
        || snapshot
            .pending_user_inputs
            .iter()
            .any(|row| !inputs.contains(&row.request_id))
    {
        tokio::task::yield_now().await;
        approvals = state.gates.pending_approval_ids();
        inputs = state.gates.pending_user_input_ids();
    }
    if state
        .turns
        .dispatched_for(id)
        .map(|current| current.turn_id)
        != Some(turn)
    {
        return ThreadRuntimeSnapshot::default();
    }
    snapshot
        .pending_approvals
        .retain(|row| approvals.contains(&row.approval_id));
    snapshot
        .pending_user_inputs
        .retain(|row| inputs.contains(&row.request_id));
    snapshot
}

fn pending_requests(active: TurnSummary, events: &[RuntimeEvent]) -> ThreadRuntimeSnapshot {
    let mut approvals = HashMap::new();
    let mut inputs = HashMap::new();
    for event in events {
        match event {
            RuntimeEvent::ApprovalRequested {
                approval_id,
                turn_id,
                tool,
                summary,
                timestamp,
                ..
            } if *turn_id == active.turn_id => {
                approvals.insert(
                    approval_id,
                    PendingApprovalView {
                        approval_id: approval_id.clone(),
                        turn_id: *turn_id,
                        tool: tool.clone(),
                        summary: summary.clone(),
                        requested_at: *timestamp,
                    },
                );
            }
            RuntimeEvent::ApprovalResolved {
                approval_id,
                turn_id,
                ..
            } if *turn_id == active.turn_id => {
                approvals.remove(approval_id);
            }
            RuntimeEvent::UserInputRequested {
                request_id,
                turn_id,
                prompt,
                timestamp,
                ..
            } if *turn_id == active.turn_id => {
                inputs.insert(
                    request_id,
                    PendingUserInputView {
                        request_id: request_id.clone(),
                        turn_id: *turn_id,
                        prompt: prompt.clone(),
                        requested_at: *timestamp,
                    },
                );
            }
            RuntimeEvent::UserInputResolved {
                request_id,
                turn_id,
                ..
            } if *turn_id == active.turn_id => {
                inputs.remove(request_id);
            }
            _ => {}
        }
    }
    let mut pending_approvals: Vec<_> = approvals.into_values().collect();
    pending_approvals.sort_by_key(|row| row.requested_at);
    let mut pending_user_inputs: Vec<_> = inputs.into_values().collect();
    pending_user_inputs.sort_by_key(|row| row.requested_at);
    ThreadRuntimeSnapshot {
        active_turn: Some(active),
        pending_approvals,
        pending_user_inputs,
    }
}

#[cfg(test)]
mod tests;
