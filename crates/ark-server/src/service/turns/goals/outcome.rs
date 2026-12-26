//! Interpret only the owning turn's final reply. Completion is an agent
//! declaration, never a replacement for a build result or user approval.
use ark_common::TurnId;
use ark_contract::{
    GoalRun, GoalStatus, ItemKind, ItemStatus, RuntimeEvent, ThreadItem, TodoStatus,
};

use crate::state::TurnEnd;

fn pending_todos(rows: &[RuntimeEvent]) -> bool {
    // A first turn can emit multiple snapshots. Only its initial ownership
    // transition separates this checklist from an older, unrelated plan.
    let mut first = None;
    let mut pending = false;
    for row in rows {
        match row {
            RuntimeEvent::TodosUpdated { todos, .. } => {
                pending = todos.iter().any(|t| t.status != TodoStatus::Completed)
            }
            RuntimeEvent::TodosCleared { .. } => pending = false,
            RuntimeEvent::GoalRunUpdated { run, .. }
                if run.turns == 1 && first != run.owner_turn_id =>
            {
                pending = false;
                first = run.owner_turn_id;
            }
            _ => {}
        }
    }
    pending
}

/// Update GoalRun for this TurnId from TurnEnd, item and plan slices and wait/interrupt flags.
/// Returns unit. Only a final assistant declaration can close the run.
pub(super) fn decide(
    run: &mut GoalRun,
    owner: TurnId,
    end: &TurnEnd,
    items: &[ThreadItem],
    rows: &[RuntimeEvent],
    waiting: bool,
    interrupted: bool,
) {
    let own = items.iter().rev().filter(|item| item.turn_id == owner);
    let signal = own
        .clone()
        .find(|item| {
            matches!(
                item.kind,
                ItemKind::AssistantMessage
                    | ItemKind::ToolCall
                    | ItemKind::ToolResult
                    | ItemKind::UserMessage
            )
        })
        .filter(|item| {
            item.kind == ItemKind::AssistantMessage && item.status == ItemStatus::Completed
        })
        .and_then(|item| item.text.as_deref())
        .and_then(|s| s.trim_end().lines().next_back())
        .map(str::trim);
    let progress = own
        .filter_map(|i| i.tool.as_ref())
        .any(|t| t.ok == Some(true));
    use GoalStatus::*;
    let (status, reason) = if interrupted || matches!(end, TurnEnd::Aborted(_)) {
        (Paused, Some("interrupted"))
    } else if matches!(end, TurnEnd::Failed { .. }) {
        (Blocked, Some("failed"))
    } else if signal == Some("[goal:blocked]") {
        (Blocked, Some("blocked"))
    } else if signal == Some("[goal:done]") && !waiting && !pending_todos(rows) {
        (Completed, None)
    } else if run.turns >= run.max_turns {
        (Blocked, Some("budget"))
    } else if waiting {
        (Active, Some("waiting"))
    } else if progress {
        (Active, None)
    } else if run.reason.as_deref() == Some("stalled") {
        (Blocked, Some("no_progress"))
    } else {
        (Active, Some("stalled"))
    };
    run.status = status;
    run.reason = reason.map(str::to_owned);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_contract::TodoEntry;

    fn active(owner: TurnId) -> GoalRun {
        GoalRun {
            status: GoalStatus::Active,
            turns: 1,
            max_turns: 8,
            reason: None,
            owner_turn_id: Some(owner),
        }
    }

    #[test]
    fn completion_requires_a_final_declaration_and_no_pending_children() {
        let id = TurnId::new();
        let mut run = active(id);
        let item = ThreadItem::new(id, ItemKind::AssistantMessage)
            .with_text("verified\n[goal:done]")
            .completed();
        let failed_call = ThreadItem::new(id, ItemKind::ToolCall).completed();
        let completed = TurnEnd::Completed;
        decide(
            &mut run,
            id,
            &completed,
            &[item.clone(), failed_call],
            &[],
            false,
            false,
        );
        assert_ne!(run.status, GoalStatus::Completed);
        decide(
            &mut run,
            id,
            &completed,
            std::slice::from_ref(&item),
            &[],
            true,
            false,
        );
        assert_eq!(run.reason.as_deref(), Some("waiting"));
        decide(&mut run, id, &completed, &[item], &[], false, false);
        assert_eq!(run.status, GoalStatus::Completed);
    }

    #[test]
    fn a_second_snapshot_of_the_first_turn_does_not_discard_its_pending_todos() {
        let id = TurnId::new();
        let thread_id = ark_common::ThreadId::new();
        let timestamp = chrono::Utc::now();
        let snapshot = RuntimeEvent::GoalRunUpdated {
            seq: 0,
            thread_id,
            timestamp,
            goal: "test".into(),
            run: active(id),
        };
        let todos = RuntimeEvent::TodosUpdated {
            seq: 0,
            thread_id,
            timestamp,
            todos: vec![TodoEntry {
                id: "1".into(),
                title: "check".into(),
                status: TodoStatus::Pending,
            }],
        };
        assert!(!pending_todos(&[todos.clone(), snapshot.clone()]));
        assert!(pending_todos(&[snapshot.clone(), todos, snapshot]));
    }
}
