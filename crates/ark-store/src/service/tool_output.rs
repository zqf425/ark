//! Thread-scoped range reader for durable tool output.

use std::sync::Arc;

use ark_common::{ArkError, ItemId, Result, ThreadId};
use ark_contract::item::{ItemKind, ItemStatus};
use ark_ports::{SessionStore, ToolOutputRange, ToolOutputReader};
use async_trait::async_trait;

const HARD_MAX_BYTES: u64 = 32_768;

/// Adapter that exposes one session store's tool results through the narrow
/// `ToolOutputReader` port. The thread id comes from `ToolContext`, never from
/// model-supplied arguments.
pub struct SessionStoreToolOutputReader {
    store: Arc<dyn SessionStore>,
}

impl SessionStoreToolOutputReader {
    pub fn new(store: Arc<dyn SessionStore>) -> Self {
        Self { store }
    }
}

#[async_trait]
impl ToolOutputReader for SessionStoreToolOutputReader {
    async fn read_tool_output(
        &self,
        thread_id: ThreadId,
        item_id: ItemId,
        offset_bytes: u64,
        max_bytes: u64,
    ) -> Result<ToolOutputRange> {
        if max_bytes == 0 {
            return Err(ArkError::validation("max_bytes must be greater than zero"));
        }
        let max_bytes = max_bytes.clamp(1, HARD_MAX_BYTES);
        let items = self.store.read_items(thread_id).await?;
        let item = items
            .into_iter()
            .find(|item| item.item_id == item_id)
            .ok_or_else(|| ArkError::not_found("tool output item not found in this thread"))?;
        if item.kind != ItemKind::ToolCall
            || !matches!(item.status, ItemStatus::Completed | ItemStatus::Failed)
        {
            return Err(ArkError::validation(
                "tool output item is not a terminal tool call",
            ));
        }
        let output = item.tool.and_then(|tool| tool.output).unwrap_or_default();
        read_range(item_id, &output, offset_bytes, max_bytes)
    }
}

fn read_range(
    item_id: ItemId,
    output: &str,
    offset_bytes: u64,
    max_bytes: u64,
) -> Result<ToolOutputRange> {
    let full_bytes = output.len() as u64;
    let offset = usize::try_from(offset_bytes)
        .map_err(|_| ArkError::validation("offset_bytes is outside the supported range"))?;
    if offset > output.len() || !output.is_char_boundary(offset) {
        return Err(ArkError::validation(
            "offset_bytes must be within the output and on a UTF-8 character boundary",
        ));
    }
    let requested_end = offset.saturating_add(max_bytes as usize);
    let mut end = requested_end.min(output.len());
    while end > offset && !output.is_char_boundary(end) {
        end -= 1;
    }
    if end == offset && offset < output.len() {
        return Err(ArkError::validation("range_too_small"));
    }
    let next_offset = end as u64;
    Ok(ToolOutputRange {
        item_id,
        full_bytes,
        offset_bytes,
        next_offset,
        truncated: next_offset < full_bytes,
        content: output[offset..end].to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_reads_respect_utf8_boundaries() {
        let output = "a中b";
        assert!(matches!(
            read_range(ItemId::new(), output, 1, 1),
            Err(error) if error.message == "range_too_small"
        ));

        let range = read_range(ItemId::new(), output, 1, 3).unwrap();
        assert_eq!(range.content, "中");
        assert_eq!(range.next_offset, 4);
        assert!(range.truncated);
    }

    #[test]
    fn range_at_end_is_empty_and_complete() {
        let output = "abc";
        let range = read_range(ItemId::new(), output, 3, 8_192).unwrap();
        assert_eq!(range.content, "");
        assert_eq!(range.next_offset, 3);
        assert!(!range.truncated);
    }

    #[test]
    fn range_rejects_mid_character_offsets() {
        assert!(read_range(ItemId::new(), "a中b", 2, 1).is_err());
    }
}
