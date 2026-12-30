//! One module per route group, mirroring the table in `routes.rs`.
//!
//! Handlers stay thin: parse the request, call a port, map the error. Business
//! rules live behind the ports, which is what keeps the HTTP layer testable with
//! fakes and prevents a second copy of a domain rule here.

pub mod apps;
pub mod attachments;
pub mod base;
pub mod child_runs;
pub mod config;
pub mod config_view;
pub mod diagnostics;
pub mod events;
pub mod export;
pub mod export_zip;
pub mod gates;
pub mod health;
pub mod im;
pub mod mcp_info;
pub mod memory;
pub mod pending;
pub mod plugin_center;
pub mod review;
pub mod rewind;
pub mod runtime;
pub mod schedules;
pub mod sessions;
pub mod subagents;
pub mod threads;
pub mod trace_stats;
pub mod trace_timeline;
pub mod turns;
pub mod workbench;

#[cfg(test)]
pub(crate) mod test_support;
