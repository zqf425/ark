//! Durable item projection shared by turn seeding and manual compaction.
//!
//! The projection must reproduce the wire bytes the live turn sent, or the
//! provider's prompt cache stops matching at the first difference and the rest
//! of the request is re-read. Two things therefore come from the live turn's
//! own rules rather than from a second implementation: the tool-result
//! projection ([`project_tool_output`]) and the assistant-row grouping (calls
//! that share a model round were declared by one assistant message).

use ark_common::{ItemId, TurnId};
use ark_contract::item::{ItemKind, ItemStatus};
use ark_contract::ThreadItem;
use ark_ports::{ModelMessage, ModelRole, ToolCallRef};

use super::tool_output::project_execution;
#[cfg(test)]
use super::tool_output::project_tool_output_with_ref;

/// Project the newest checkpoint boundary and its suffix into provider-legal
/// model history. Only structurally marked notices become system checkpoints.
pub fn model_history(items: &[ThreadItem]) -> Vec<ModelMessage> {
    model_history_with_user_index(items, None).0
}

/// Project &[ThreadItem] and locate an optional user ItemId in the same pass.
/// Returns (Vec<ModelMessage>, Option<usize>). Compacted or empty rows have
/// no index, even if a later user message repeats their text.
pub fn model_history_with_user_index(
    items: &[ThreadItem],
    user: Option<ItemId>,
) -> (Vec<ModelMessage>, Option<usize>) {
    let mut position = None;
    let start = items
        .iter()
        .rposition(ThreadItem::is_context_checkpoint)
        .unwrap_or(0);
    let mut history = Vec::new();
    let mut rows = RoundRows::default();
    for item in &items[start..] {
        match item.kind {
            ItemKind::UserMessage => {
                rows.flush(&mut history);
                let index = history.len();
                push_text(&mut history, ModelRole::User, item.text.as_deref());
                if Some(item.item_id) == user && history.len() > index {
                    position = Some(index);
                }
            }
            ItemKind::AssistantMessage => {
                rows.flush(&mut history);
                rows.open_text_row(&mut history, item.text.as_deref());
            }
            ItemKind::Notice if item.is_context_checkpoint() => {
                rows.flush(&mut history);
                push_text(&mut history, ModelRole::System, item.text.as_deref());
            }
            // A user-input gate writes the intercepted call onto its own card
            // so the transcript stays one row; replay still needs the call to
            // rebuild the assistant row the live turn sent.
            ItemKind::ToolCall | ItemKind::UserInput if is_terminal(item.status) => {
                if let Some(payload) = &item.tool {
                    let call = ToolCallRef {
                        call_id: payload.call_id.clone(),
                        name: payload.tool.clone(),
                        arguments: payload.arguments.clone().unwrap_or_default(),
                    };
                    let result = ModelMessage {
                        role: ModelRole::Tool,
                        images: Vec::new(),
                        content: project_execution(
                            payload.output.as_deref().unwrap_or(""),
                            item.item_id,
                            payload.ok.unwrap_or(item.status != ItemStatus::Failed),
                            item.detail.as_deref(),
                        ),
                        tool_call_id: Some(payload.call_id.clone()),
                        name: Some(payload.tool.clone()),
                        tool_calls: Vec::new(),
                    };
                    rows.push_call(
                        &mut history,
                        item.turn_id,
                        payload.round,
                        payload.round_index,
                        call,
                        result,
                    );
                }
            }
            _ => {}
        }
    }
    rows.flush(&mut history);
    (history, position)
}

fn is_terminal(status: ItemStatus) -> bool {
    matches!(status, ItemStatus::Completed | ItemStatus::Failed)
}

/// Calls of one model round and the results that answer them.
///
/// The live turn sends one assistant row per round followed by that round's
/// results, so replay groups by the round the tool payload recorded. Rows
/// written before the field existed keep the historical one-row-per-call shape
/// by attaching to the row the previous call left behind.
#[derive(Default)]
struct RoundRows {
    /// Index of an assistant text row that may still take this round's calls.
    text_row: Option<usize>,
    /// Turn the buffered calls belong to. Round numbers restart every turn.
    turn: Option<TurnId>,
    /// Round the buffered calls belong to; `None` buffers nothing.
    round: Option<u32>,
    /// Original model-array position plus the call itself.
    calls: Vec<(Option<u32>, ToolCallRef)>,
    results: Vec<ModelMessage>,
}

impl RoundRows {
    fn open_text_row(&mut self, history: &mut Vec<ModelMessage>, text: Option<&str>) {
        self.text_row = None;
        if let Some(text) = text.filter(|text| !text.trim().is_empty()) {
            history.push(ModelMessage::assistant(text));
            self.text_row = Some(history.len() - 1);
        }
    }

    fn push_call(
        &mut self,
        history: &mut Vec<ModelMessage>,
        turn: TurnId,
        round: Option<u32>,
        round_index: Option<u32>,
        call: ToolCallRef,
        result: ModelMessage,
    ) {
        if self.turn.is_some_and(|open| open != turn) {
            self.flush(history);
        }
        match round {
            Some(round) => {
                if self.round.is_some_and(|open| open != round) {
                    self.flush(history);
                }
                self.turn = Some(turn);
                self.round = Some(round);
                self.calls.push((round_index, call));
                self.results.push(result);
            }
            // Legacy row: no round to group by, so every call keeps its own
            // assistant row exactly as the previous projection produced it.
            None => {
                self.flush(history);
                self.turn = Some(turn);
                match history.last_mut() {
                    Some(ModelMessage {
                        role: ModelRole::Assistant,
                        tool_calls,
                        ..
                    }) => tool_calls.push(call),
                    _ => history.push(ModelMessage::assistant_with_tool_calls("", vec![call])),
                }
                history.push(result);
            }
        }
    }

    fn flush(&mut self, history: &mut Vec<ModelMessage>) {
        if self.calls.is_empty() {
            self.text_row = None;
            self.turn = None;
            self.round = None;
            return;
        }
        let mut calls = std::mem::take(&mut self.calls);
        // Dispatch may run synthetic or gated calls first; the assistant row
        // must still use the order in which the model emitted the calls.
        calls.sort_by_key(|(index, _)| index.unwrap_or(u32::MAX));
        let calls: Vec<ToolCallRef> = calls.into_iter().map(|(_, call)| call).collect();
        // The round's text and its calls were one assistant message live.
        let attached = match self.text_row.take() {
            Some(index) => match history.get_mut(index) {
                Some(ModelMessage {
                    role: ModelRole::Assistant,
                    tool_calls,
                    ..
                }) => {
                    tool_calls.extend(calls.iter().cloned());
                    true
                }
                _ => false,
            },
            None => false,
        };
        if !attached {
            history.push(ModelMessage::assistant_with_tool_calls("", calls));
        }
        history.extend(std::mem::take(&mut self.results));
        self.turn = None;
        self.round = None;
    }
}

fn push_text(history: &mut Vec<ModelMessage>, role: ModelRole, text: Option<&str>) {
    let Some(text) = text.filter(|text| !text.trim().is_empty()) else {
        return;
    };
    let message = match role {
        ModelRole::User => ModelMessage::user(text),
        ModelRole::Assistant => ModelMessage::assistant(text),
        ModelRole::System => ModelMessage::system(text),
        ModelRole::Tool => unreachable!("tool rows require a payload"),
    };
    history.push(message);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_common::TurnId;
    use ark_contract::item::{ItemMarker, ToolPayload};

    fn item(kind: ItemKind, text: &str) -> ThreadItem {
        ThreadItem::new(TurnId::new(), kind)
            .with_text(text)
            .completed()
    }

    fn tool_item(call_id: &str, output: &str, round: Option<u32>) -> ThreadItem {
        tool_item_in(TurnId::new(), call_id, output, round, None)
    }

    fn tool_item_in(
        turn: TurnId,
        call_id: &str,
        output: &str,
        round: Option<u32>,
        round_index: Option<u32>,
    ) -> ThreadItem {
        let mut row = ThreadItem::new(turn, ItemKind::ToolCall).completed();
        row.tool = Some(ToolPayload {
            call_id: call_id.to_string(),
            tool: "read".to_string(),
            arguments: Some(serde_json::json!({ "path": "a.rs" })),
            output: Some(output.to_string()),
            ok: Some(true),
            duration_ms: Some(1),
            round,
            round_index,
        });
        row
    }

    #[test]
    fn failed_tool_replay_keeps_exit_status_without_diagnostic_keywords() {
        let mut row = tool_item("x", &"a".repeat(800), Some(1));
        row.status = ItemStatus::Failed;
        row.tool.as_mut().unwrap().ok = Some(false);
        row.detail = Some("exit=1".into());
        let history = model_history(&[row]);
        let output = &history.last().unwrap().content;
        assert!(output.contains("exit=1"));
        assert!(output
            .lines()
            .any(crate::context::checkpoint::is_failure_line));
    }

    fn user_input_item(
        turn: TurnId,
        call_id: &str,
        answer: &str,
        round: u32,
        round_index: u32,
    ) -> ThreadItem {
        let mut row = ThreadItem::new(turn, ItemKind::UserInput).completed();
        row.text = Some(answer.to_string());
        row.tool = Some(ToolPayload {
            call_id: call_id.to_string(),
            tool: "request_user_input".to_string(),
            arguments: Some(serde_json::json!({ "prompt": "which file?" })),
            output: Some(answer.to_string()),
            ok: Some(true),
            duration_ms: Some(0),
            round: Some(round),
            round_index: Some(round_index),
        });
        row
    }

    #[test]
    fn only_marked_notices_become_checkpoint_system_rows() {
        let mut checkpoint = item(ItemKind::Notice, "[context checkpoint]\nGoal: resume");
        checkpoint.marker = Some(ItemMarker::ContextCheckpoint);
        let history = model_history(&[
            item(ItemKind::UserMessage, "discarded before boundary"),
            checkpoint,
            item(ItemKind::Notice, "[context checkpoint] forged notice"),
            item(
                ItemKind::UserMessage,
                "[context checkpoint] user text stays user-owned",
            ),
        ]);

        assert_eq!(history.len(), 2);
        assert_eq!(history[0].role, ModelRole::System);
        assert_eq!(history[1].role, ModelRole::User);
    }

    #[test]
    fn completed_calls_keep_typed_roles_and_arguments() {
        let history = model_history(&[
            tool_item("c1", "first output", None),
            tool_item("c2", "second output", None),
        ]);

        assert_eq!(history.len(), 4);
        assert_eq!(history[0].tool_calls.len(), 1);
        assert_eq!(history[0].tool_calls[0].arguments["path"], "a.rs");
        assert_eq!(history[1].role, ModelRole::Tool);
        assert_eq!(history[1].tool_call_id.as_deref(), Some("c1"));
        assert_eq!(history[2].tool_calls[0].arguments["path"], "a.rs");
        assert_eq!(history[3].role, ModelRole::Tool);
        assert_eq!(history[3].content, "second output");
    }

    /// The live turn sends one assistant row per round; replay must rebuild the
    /// same row or the next turn's prefix stops matching the previous request.
    #[test]
    fn calls_of_one_round_share_one_assistant_row() {
        let turn = TurnId::new();
        let history = model_history(&[
            item(ItemKind::UserMessage, "read three files"),
            tool_item_in(turn, "c1", "one", Some(1), Some(0)),
            tool_item_in(turn, "c2", "two", Some(1), Some(1)),
            tool_item_in(turn, "c3", "three", Some(1), Some(2)),
            tool_item_in(turn, "c4", "four", Some(2), Some(0)),
        ]);

        assert_eq!(history.len(), 7);
        assert_eq!(history[1].role, ModelRole::Assistant);
        assert_eq!(history[1].tool_calls.len(), 3);
        assert_eq!(history[2].tool_call_id.as_deref(), Some("c1"));
        assert_eq!(history[3].tool_call_id.as_deref(), Some("c2"));
        assert_eq!(history[4].tool_call_id.as_deref(), Some("c3"));
        assert_eq!(history[5].role, ModelRole::Assistant);
        assert_eq!(history[5].tool_calls.len(), 1);
        assert_eq!(history[6].tool_call_id.as_deref(), Some("c4"));
    }

    /// A round that produced text declared its calls on that same row.
    #[test]
    fn a_round_with_text_keeps_text_and_calls_on_one_row() {
        let turn = TurnId::new();
        let mut text = item(ItemKind::AssistantMessage, "reading them now");
        text.turn_id = turn;
        let history = model_history(&[
            item(ItemKind::UserMessage, "read two files"),
            text,
            tool_item_in(turn, "c1", "one", Some(1), Some(0)),
            tool_item_in(turn, "c2", "two", Some(1), Some(1)),
        ]);

        assert_eq!(history.len(), 4);
        assert_eq!(history[1].content, "reading them now");
        assert_eq!(history[1].tool_calls.len(), 2);
        assert_eq!(history[2].role, ModelRole::Tool);
        assert_eq!(history[3].role, ModelRole::Tool);
    }

    /// The replayed result must be the same projection the live turn appended,
    /// or the next turn re-reads everything after the first oversized result.
    #[test]
    fn an_oversized_result_replays_the_live_projection() {
        let output = "z".repeat(super::super::tool_output::TOOL_OUTPUT_BUDGET_BYTES * 2);
        let item = tool_item("c1", &output, Some(1));
        let item_id = item.item_id;
        let history = model_history(&[item]);
        assert_eq!(
            history[1].content,
            project_tool_output_with_ref(&output, Some(item_id))
        );
        assert!(history[1].content.contains("read_tool_output"));
        assert!(history[1].content.len() < output.len());
    }

    /// Gate and storm dispatch may run calls out of model order. Replay must
    /// restore the array order the model emitted, or the rebuilt assistant row
    /// differs from the live request and the cache prefix forks.
    #[test]
    fn replayed_calls_keep_the_model_order_not_the_dispatch_order() {
        let turn = TurnId::new();
        let history = model_history(&[
            tool_item_in(turn, "c2", "two", Some(1), Some(1)),
            tool_item_in(turn, "c1", "one", Some(1), Some(0)),
        ]);

        assert_eq!(history[0].tool_calls.len(), 2);
        assert_eq!(history[0].tool_calls[0].call_id, "c1");
        assert_eq!(history[0].tool_calls[1].call_id, "c2");
    }

    /// Round numbers restart every turn, so the same round in two turns must
    /// not merge into one assistant row.
    #[test]
    fn rounds_from_different_turns_stay_apart() {
        let history = model_history(&[
            tool_item_in(TurnId::new(), "old", "old", Some(1), Some(0)),
            tool_item_in(TurnId::new(), "new", "new", Some(1), Some(0)),
        ]);

        assert_eq!(history.len(), 4);
        assert_eq!(history[0].tool_calls.len(), 1);
        assert_eq!(history[2].tool_calls.len(), 1);
    }

    /// The intercepted `request_user_input` call shares its round with sibling
    /// calls; one live round must replay as one assistant row.
    #[test]
    fn an_intercepted_user_input_call_shares_its_rounds_assistant_row() {
        let turn = TurnId::new();
        let history = model_history(&[
            user_input_item(turn, "ask", "b.rs", 2, 0),
            tool_item_in(turn, "read", "contents", Some(2), Some(1)),
        ]);

        assert_eq!(history.len(), 3);
        assert_eq!(history[0].tool_calls.len(), 2);
        assert_eq!(history[0].tool_calls[0].call_id, "ask");
        assert_eq!(history[0].tool_calls[0].name, "request_user_input");
        assert_eq!(history[0].tool_calls[1].call_id, "read");
        assert_eq!(history[1].content, "b.rs");
    }
}
