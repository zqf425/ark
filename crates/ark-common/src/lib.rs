//! ark-common: cross-module pure primitives.
//!
//! Per design §5.1 this crate mirrors the `qdc-common` layer: errors, ids,
//! stable serialization helpers and byte-accurate text utilities. It owns no
//! I/O and no async runtime, so every module here is unit-testable in isolation.

#![deny(clippy::all)]

pub mod autonomy;
pub mod cancel;
pub mod child_run;
pub mod context;
pub mod encoding;
pub mod error;
pub mod ids;
mod network;
pub mod path;
pub mod process;
pub mod text;
pub mod usage;

pub use autonomy::Autonomy;
pub use cancel::CancelReason;
pub use child_run::ChildRunStatus;
pub use context::{compaction_threshold, DEFAULT_CONTEXT_WINDOW_TOKENS};
pub use encoding::{
    decode, decode_to_string, read_json_file, read_json_file_opt, read_text, read_text_file,
    read_text_opt, strip_bom_bytes, strip_bom_str, try_stream_utf8_lines, utf8_bytes_no_bom,
    write_json_file, write_text, write_text_atomic, DecodedText, TextEncoding, UTF8_BOM_BYTES,
    UTF8_BOM_CHAR,
};
pub use error::{ArkError, ArkErrorCode, ArkErrorPayload, Result};
pub use ids::{
    keyed_item_id, AttachmentId, ChildId, ItemId, RunId, ThreadId, TurnId, TurnRequestId,
};
pub use network::is_public_ip;
pub use process::{isolate, ProcessTree};
pub use text::truncate_utf8;
pub use usage::Usage;
