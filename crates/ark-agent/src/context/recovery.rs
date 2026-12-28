//! Retry history projection. No storage or attachment access occurs here.
use ark_common::TurnId;
use ark_ports::ModelMessage;
use std::collections::HashSet;

/// One retry chain, reconstructed from turn lifecycle facts.
pub struct Recovery {
    origin: Option<TurnId>,
    pub attempt: u32,
    pub reason: String,
    completed: Option<HashSet<TurnId>>,
}

/// Whether some assistant row after the newest user row belongs to a turn that
/// really completed.
///
/// Item status cannot answer this: the reactor flushes every open stream item
/// as `Completed` on the failure path too, so a turn cut down mid-stream still
/// leaves a "completed" assistant row. Judging by that row alone marked all 14
/// recoveries of one thread as answered and re-persisted the same request as a
/// new user bubble — the reason one question looked like four.
///
/// `completed_turns == None` means the interaction log could not be read; the
/// caller then falls back to the status rule, which can only re-persist a
/// bubble and never drop a user message.
fn answered_after_last_user(
    items: &[ark_contract::ThreadItem],
    completed_turns: Option<&HashSet<TurnId>>,
) -> bool {
    let Some(start) = items
        .iter()
        .rposition(|item| item.kind == ark_contract::ItemKind::UserMessage)
    else {
        return false;
    };
    items[start + 1..].iter().any(|item| {
        item.kind == ark_contract::ItemKind::AssistantMessage
            // The projection drops empty assistant rows; keep the two views
            // answering the same question.
            && item
                .text
                .as_deref()
                .is_some_and(|text| !text.trim().is_empty())
            && match completed_turns {
                None => true,
                Some(turns) => turns.contains(&item.turn_id),
            }
    })
}

impl Recovery {
    /// Resolve one retry chain from the attempt number and optional lifecycle
    /// events. Returns Recovery, with no origin if the log is unavailable.
    pub fn from_events(attempt: u32, events: Option<Vec<ark_contract::RuntimeEvent>>) -> Self {
        let mut reason = None;
        let mut origin = None;
        let completed = events.map(|events| {
            let mut turns = HashSet::new();
            for event in events {
                match event {
                    ark_contract::RuntimeEvent::TurnStarted {
                        turn_id,
                        auto_recovery: 0,
                        auto_continuation,
                        ..
                    } => {
                        origin = (!auto_continuation).then_some(turn_id);
                    }
                    ark_contract::RuntimeEvent::TurnCompleted { turn_id, .. } => {
                        turns.insert(turn_id);
                    }
                    ark_contract::RuntimeEvent::TurnFailed { message, .. } => {
                        reason = Some(message)
                    }
                    _ => {}
                }
            }
            turns
        });
        Self {
            origin,
            attempt,
            completed,
            reason: reason.unwrap_or_else(|| "previous model request failed".to_string()),
        }
    }

    fn opening_item(&self, items: &[ark_contract::ThreadItem]) -> Option<ark_common::ItemId> {
        let turn = self.origin?;
        if answered_after_last_user(items, self.completed.as_ref()) {
            return None;
        }
        // The reactor persists the opening request before any steered rows.
        items
            .iter()
            .find(|item| item.turn_id == turn && item.kind == ark_contract::ItemKind::UserMessage)
            .map(|item| item.item_id)
    }
}

/// Project thread items, optional recovery, input text and a newly authorized
/// message into model history plus an optional user message to persist.
pub fn project_user_message(
    items: &[ark_contract::ThreadItem],
    recovery: Option<&Recovery>,
    text: &str,
    message: ModelMessage,
) -> (Vec<ModelMessage>, Option<ModelMessage>) {
    let Some(item_id) = recovery.and_then(|r| r.opening_item(items)) else {
        return (super::model_history(items), Some(message));
    };
    let (mut history, position) = super::model_history_with_user_index(items, Some(item_id));
    if let Some(index) = position {
        if !message.images.is_empty() || message.content != text {
            history[index] = message;
        }
    } else {
        // A checkpoint can hide the original item while later corrections
        // remain visible. Restore only in memory, ahead of those corrections.
        let after_checkpoint = usize::from(
            history
                .first()
                .is_some_and(|row| row.role == ark_ports::ModelRole::System),
        );
        history.insert(after_checkpoint, message);
    }
    (history, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A failed turn still leaves a `completed` assistant row: the reactor flushes
    /// every open stream item on the failure path. Counting that row as an answer
    /// suppressed nothing, so every recovery re-persisted the same request (one
    /// thread showed one question four times). Only a turn that reached
    /// `turn_completed` answers the request.
    #[test]
    fn a_failed_turns_assistant_fragment_does_not_count_as_an_answer() {
        let failed_turn = TurnId::new();
        let items = vec![
            ark_contract::ThreadItem::new(failed_turn, ark_contract::ItemKind::UserMessage)
                .with_text("same question")
                .completed(),
            ark_contract::ThreadItem::new(failed_turn, ark_contract::ItemKind::AssistantMessage)
                .with_text("text flushed mid-stream")
                .completed(),
        ];
        // The turn died on a model-request failure, so only other turns completed.
        let completed: HashSet<TurnId> = HashSet::new();
        assert!(!answered_after_last_user(&items, Some(&completed)));
    }

    /// The positive case keeps working: a completed turn's answer ends the request.
    #[test]
    fn a_completed_turns_answer_counts() {
        let answered_turn = TurnId::new();
        let items = vec![
            ark_contract::ThreadItem::new(answered_turn, ark_contract::ItemKind::UserMessage)
                .with_text("same question")
                .completed(),
            ark_contract::ThreadItem::new(answered_turn, ark_contract::ItemKind::AssistantMessage)
                .with_text("the answer")
                .completed(),
        ];
        let completed: HashSet<TurnId> = [answered_turn].into_iter().collect();
        assert!(answered_after_last_user(&items, Some(&completed)));
    }

    /// An unreadable interaction log falls forward: the status-only rule may
    /// re-persist a bubble, but it never drops the user's request.
    #[test]
    fn an_unreadable_log_falls_back_to_the_status_rule() {
        let turn = TurnId::new();
        let items = vec![
            ark_contract::ThreadItem::new(turn, ark_contract::ItemKind::UserMessage)
                .with_text("question")
                .completed(),
            ark_contract::ThreadItem::new(turn, ark_contract::ItemKind::AssistantMessage)
                .with_text("an answer")
                .completed(),
        ];
        assert!(answered_after_last_user(&items, None));
    }
}
