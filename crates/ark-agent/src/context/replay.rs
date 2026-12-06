//! Durable item projection shared by turn seeding and manual compaction.
//!
//! The projection must reproduce the wire bytes the live turn sent, or the
//! provider's prompt cache stops matching at the first difference and the rest
//! of the request is re-read. Two things therefore come from the live turn's
//! own rules rather than from a second implementation: the tool-result
//! projection ([`project_tool_output`]) and the assistant-row grouping (calls
//! that share a model round were declared by one assistant message).

use ark_contract::item::{ItemKind, ItemStatus};
use ark_contract::ThreadItem;
use ark_ports::{ModelMessage, ModelRole, ToolCallRef};

use super::tool_output::project_tool_output;

/// Project the newest checkpoint boundary and its suffix into provider-legal
/// model history. Only structurally marked notices become system checkpoints.
pub fn model_history(items: &[ThreadItem]) -> Vec<ModelMessage> {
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
                push_text(&mut history, ModelRole::User, item.text.as_deref());
            }
            ItemKind::AssistantMessage => {
                rows.flush(&mut history);
                rows.open_text_row(&mut history, item.text.as_deref());
            }
            ItemKind::Notice if item.is_context_checkpoint() => {
                rows.flush(&mut history);
                push_text(&mut history, ModelRole::System, item.text.as_deref());
            }
            ItemKind::ToolCall if is_terminal(item.status) => {
                if let Some(payload) = &item.tool {
                    let call = ToolCallRef {
                        call_id: payload.call_id.clone(),
                        name: payload.tool.clone(),
                        arguments: payload.arguments.clone().unwrap_or_default(),
                    };
                    let result = ModelMessage {
                        role: ModelRole::Tool,
                        images: Vec::new(),
                        content: project_tool_output(payload.output.as_deref().unwrap_or("")),
                        tool_call_id: Some(payload.call_id.clone()),
                        name: Some(payload.tool.clone()),
                        tool_calls: Vec::new(),
                    };
                    rows.push_call(&mut history, payload.round, call, result);
                }
            }
            _ => {}
        }
    }
    rows.flush(&mut history);
    history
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
    /// Round the buffered calls belong to; `None` buffers nothing.
    round: Option<u32>,
    calls: Vec<ToolCallRef>,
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
        round: Option<u32>,
        call: ToolCallRef,
        result: ModelMessage,
    ) {
        match round {
            Some(round) => {
                if self.round.is_some_and(|open| open != round) {
                    self.flush(history);
                }
                self.round = Some(round);
                self.calls.push(call);
                self.results.push(result);
            }
            // Legacy row: no round to group by, so every call keeps its own
            // assistant row exactly as the previous projection produced it.
            None => {
                self.flush(history);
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
            self.round = None;
            return;
        }
        let calls = std::mem::take(&mut self.calls);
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
        let mut row = ThreadItem::new(TurnId::new(), ItemKind::ToolCall).completed();
        row.tool = Some(ToolPayload {
            call_id: call_id.to_string(),
            tool: "read".to_string(),
            arguments: Some(serde_json::json!({ "path": "a.rs" })),
            output: Some(output.to_string()),
            ok: Some(true),
            duration_ms: Some(1),
            round,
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
        let history = model_history(&[
            item(ItemKind::UserMessage, "read three files"),
            tool_item("c1", "one", Some(1)),
            tool_item("c2", "two", Some(1)),
            tool_item("c3", "three", Some(1)),
            tool_item("c4", "four", Some(2)),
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
        let history = model_history(&[
            item(ItemKind::UserMessage, "read two files"),
            item(ItemKind::AssistantMessage, "reading them now"),
            tool_item("c1", "one", Some(1)),
            tool_item("c2", "two", Some(1)),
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
        let history = model_history(&[tool_item("c1", &output, Some(1))]);
        assert_eq!(history[1].content, project_tool_output(&output));
        assert!(history[1].content.len() < output.len());
    }
}
