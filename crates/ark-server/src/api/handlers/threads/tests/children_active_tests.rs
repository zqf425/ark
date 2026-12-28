//! `children_active` projection tests.
//!
//! A background sub-agent outlives its parent turn: the parent's
//! `turn_completed` can land an hour before the child's terminal row. The rail
//! must keep such a thread looking busy, so `children_active` is projected from
//! the sub-agent registry independently of `running` (which stays the
//! in-flight-turn verdict). These tests pin that separation at the two read
//! boundaries (list and detail).

use super::*;
use ark_common::{ChildId, ChildRunStatus, TurnId};
use ark_ports::{ChildRunRecord, SubagentRegistry};
use chrono::Utc;

/// Registry double holding exactly the records a test hands it, so the tests
/// exercise the projection instead of the real delegation runtime.
struct FixedRegistry {
    records: Vec<ChildRunRecord>,
}

#[async_trait::async_trait]
impl SubagentRegistry for FixedRegistry {
    fn list(&self, parent: Option<ThreadId>) -> Vec<ChildRunRecord> {
        self.records
            .iter()
            .filter(|record| parent.is_none_or(|id| record.parent_thread_id == id))
            .cloned()
            .collect()
    }

    fn get(&self, child: ChildId) -> Option<ChildRunRecord> {
        self.records
            .iter()
            .find(|record| record.child_id == child)
            .cloned()
    }

    fn abort(&self, _child: ChildId) -> bool {
        false
    }

    fn steer(&self, _child: ChildId, _text: &str) -> bool {
        false
    }

    async fn destroy_child(&self, _parent: ThreadId, _child: ChildId) -> ark_common::Result<bool> {
        Ok(false)
    }

    fn active_count(&self) -> u32 {
        self.records
            .iter()
            .filter(|record| record.is_active())
            .count() as u32
    }

    fn is_enabled(&self) -> bool {
        true
    }
}

/// A child run row in `status`; terminal statuses carry `ended_at`, which is
/// what `ChildRunRecord::is_active` keys on.
fn record(parent: ThreadId, status: ChildRunStatus) -> ChildRunRecord {
    let mut record = ChildRunRecord::queued(
        ChildId::new(),
        parent,
        TurnId::new(),
        "background scan",
        Utc::now(),
    );
    record.status = status;
    if !matches!(status, ChildRunStatus::Queued | ChildRunStatus::Running) {
        record.ended_at = Some(Utc::now());
    }
    record
}

pub(super) fn attach(state: &mut AppState, records: Vec<ChildRunRecord>) {
    state.subagents.registry = Some(Arc::new(FixedRegistry { records }));
}

async fn list_response(state: AppState, query: ThreadListQuery) -> Vec<ThreadSummary> {
    list(State(state), Query(query)).await.expect("list").0
}

#[tokio::test]
async fn list_marks_a_thread_with_an_active_child_without_claiming_a_running_turn() {
    let dir = test_dir("children-list");
    let mut state = state(dir.path());
    let parent = state.store.create_thread("parent").await.expect("thread");
    let settled = state.store.create_thread("settled").await.expect("thread");
    // The parent's own turn already finished; only the child is still going.
    attach(
        &mut state,
        vec![
            record(parent.thread_id, ChildRunStatus::Running),
            record(settled.thread_id, ChildRunStatus::Completed),
        ],
    );

    let summaries = list_response(state, ThreadListQuery::default()).await;
    let row = |id: ThreadId| {
        summaries
            .iter()
            .find(|summary| summary.thread_id == id)
            .expect("row is listed")
    };

    assert!(
        row(parent.thread_id).children_active,
        "an active child keeps the thread busy"
    );
    assert!(
        !row(parent.thread_id).running,
        "no turn is in flight: the child signal must not leak into `running`"
    );
    assert!(
        !row(settled.thread_id).children_active,
        "a terminal child record settles the marker"
    );
}

#[tokio::test]
async fn list_reports_no_active_children_when_the_registry_is_absent() {
    // `arkd` always assembles a registry, but the state must degrade to "not
    // busy" instead of panicking when a build (or a test host) has none.
    let dir = test_dir("children-none");
    let state = state(dir.path());
    assert!(state.subagents.registry.is_none());
    let thread = state.store.create_thread("solo").await.expect("thread");

    let summaries = list_response(state, ThreadListQuery::default()).await;

    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].thread_id, thread.thread_id);
    assert!(!summaries[0].children_active);
    assert!(!summaries[0].running);
}

#[tokio::test]
async fn detail_projects_the_same_child_verdict_as_the_list() {
    let dir = test_dir("children-detail");
    let mut state = state(dir.path());
    let parent = state.store.create_thread("parent").await.expect("thread");
    let idle = state.store.create_thread("idle").await.expect("thread");
    attach(
        &mut state,
        vec![
            record(parent.thread_id, ChildRunStatus::Queued),
            record(idle.thread_id, ChildRunStatus::Failed),
        ],
    );

    let busy = load_detail(&state, parent.thread_id).await.expect("detail");
    assert!(busy.summary.children_active);
    assert!(!busy.summary.running);

    let quiet = load_detail(&state, idle.thread_id).await.expect("detail");
    assert!(!quiet.summary.children_active);
}

#[tokio::test]
async fn active_child_thread_ids_only_names_parents_of_active_children() {
    let dir = test_dir("children-helper");
    let busy = ThreadId::new();
    let done = ThreadId::new();
    let mut state = state(dir.path());
    attach(
        &mut state,
        vec![
            record(busy, ChildRunStatus::Running),
            record(done, ChildRunStatus::Aborted),
        ],
    );

    let ids = crate::service::threads::active_child_thread_ids(&state);

    assert!(ids.contains(&busy));
    assert!(!ids.contains(&done));
    assert!(crate::service::threads::thread_has_active_children(
        &state, busy
    ));
    assert!(!crate::service::threads::thread_has_active_children(
        &state, done
    ));
}
