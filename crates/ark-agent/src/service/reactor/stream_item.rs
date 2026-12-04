use ark_common::ItemId;
use ark_contract::{item::ItemKind, ThreadItem};

/// A streamed render item kept until its model round reaches a terminal edge.
pub(super) struct StreamItem {
    pub(super) item_id: ItemId,
    pub(super) kind: ItemKind,
    pub(super) text: String,
}

impl From<ThreadItem> for StreamItem {
    fn from(item: ThreadItem) -> Self {
        Self {
            item_id: item.item_id,
            kind: item.kind,
            text: item.text.unwrap_or_default(),
        }
    }
}
