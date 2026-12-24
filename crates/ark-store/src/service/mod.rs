//! Service layer: the `SessionStore` implementation the runtime calls.
//!
//! Composition only: each service module owns one concern and the store facade
//! wires them together (design 5.1 api/service/domain/store layering).

pub mod attachments;
pub mod child_service;
pub mod delegation;
#[cfg(test)]
mod derived_recovery_tests;
pub mod im;
#[cfg(test)]
mod index_throttle_tests;
pub mod memory;
#[cfg(test)]
mod recovery_blocker_tests;
#[cfg(test)]
mod rewind_facade_recovery_tests;
#[cfg(test)]
mod writer_derived_recovery_tests;

pub use memory::MemoryFileStore;
pub mod reconcile;
pub mod schedule;
pub mod store;
pub mod thread_ops;
pub mod tool_output;
pub mod writer_registry;

pub use attachments::{AttachmentStore, DEFAULT_MAX_ATTACHMENT_BYTES};
pub use child_service::ChildStore;
pub use delegation::{DelegateError, DelegationPolicy, MAX_DEPTH};
pub use im::ImFileStore;
pub use reconcile::{reconcile_index, ReconcileReport};
pub use schedule::ScheduleFileStore;
pub use store::FileSessionStore;
pub use tool_output::SessionStoreToolOutputReader;
pub use writer_registry::WriterRegistry;
