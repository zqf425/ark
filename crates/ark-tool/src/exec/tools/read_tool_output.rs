//! `read_tool_output`: bounded, thread-scoped access to a durable tool result.

use std::sync::Arc;

use ark_ports::{Tool, ToolArgs, ToolConcurrency, ToolContext, ToolOutput, ToolOutputReader};
use async_trait::async_trait;

use crate::domain::{args, schema};

const DEFAULT_MAX_BYTES: u64 = 8_192;
const HARD_MAX_BYTES: u64 = 32_768;

/// Read one byte range from a previous tool call in the same thread.
#[derive(Clone)]
pub struct ReadToolOutputTool {
    reader: Arc<dyn ToolOutputReader>,
}

impl ReadToolOutputTool {
    pub fn new(reader: Arc<dyn ToolOutputReader>) -> Self {
        Self { reader }
    }
}

#[async_trait]
impl Tool for ReadToolOutputTool {
    fn name(&self) -> &'static str {
        "read_tool_output"
    }

    fn schema(&self) -> &'static serde_json::Value {
        schema::read_tool_output()
    }

    fn concurrency(&self) -> ToolConcurrency {
        ToolConcurrency::ReadOnly
    }

    async fn execute(&self, ctx: &ToolContext, raw: ToolArgs) -> ark_common::Result<ToolOutput> {
        let parsed: args::ReadToolOutputArgs = args::parse("read_tool_output", &raw)?;
        let offset = parsed.offset_bytes.unwrap_or(0);
        let max_bytes = parsed
            .max_bytes
            .unwrap_or(DEFAULT_MAX_BYTES)
            .clamp(1, HARD_MAX_BYTES);
        let range = self
            .reader
            .read_tool_output(ctx.thread_id, parsed.item_id, offset, max_bytes)
            .await?;
        Ok(ToolOutput::ok(format!(
            "[tool output range item_id={} bytes={} offset={} next_offset={} truncated={}]\n{}",
            range.item_id,
            range.full_bytes,
            range.offset_bytes,
            range.next_offset,
            range.truncated,
            range.content
        )))
    }
}
