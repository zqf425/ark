use ark_common::Usage;
use ark_ports::ModelResponse;

use crate::domain::tool::ToolCallRequest;

/// Streamed state folded into a final response.
#[derive(Debug, Default)]
pub(super) struct Accumulator {
    pub(super) text: String,
    pub(super) calls: Vec<ToolCallRequest>,
    pub(super) usage: Option<Usage>,
}

impl Accumulator {
    pub(super) fn finish(self, mut response: ModelResponse) -> ModelResponse {
        if response.text.is_empty() {
            response.text = self.text;
        }
        if response.tool_calls.is_empty() {
            response.tool_calls = self
                .calls
                .into_iter()
                .map(|call| (call.call_id, call.tool, call.arguments))
                .collect();
        }
        if let Some(usage) = self.usage {
            if response.usage.total_tokens == 0 {
                response.usage = usage;
            }
        }
        response
    }
}
