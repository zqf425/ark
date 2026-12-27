//! Resume tests for child runs: a resumed child continues its own session.
//!
//! The child seed used to carry no history, so a resume appended the new prompt
//! after nothing and lost every earlier turn. These tests pin the opposite: the
//! replayed session sits between the seed prefix and the new message.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ark_common::ChildId;
use ark_ports::{ModelClient, ModelRequest, ModelResponse, ModelRole};

use super::*;

fn usage(total_tokens: u64) -> Usage {
    let mut value = Usage::default();
    value.total_tokens = total_tokens;
    value
}

/// Records every request so a test can read what the child actually saw.
struct RecordingModel {
    requests: Mutex<Vec<Vec<ark_ports::ModelMessage>>>,
    calls: AtomicUsize,
}

impl RecordingModel {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            requests: Mutex::new(Vec::new()),
            calls: AtomicUsize::new(0),
        })
    }

    fn requests(&self) -> Vec<Vec<ark_ports::ModelMessage>> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl ModelClient for RecordingModel {
    fn provider_id(&self) -> &str {
        "test"
    }

    fn model(&self) -> &str {
        "test"
    }

    async fn stream(
        &self,
        request: ModelRequest,
        _sink: tokio::sync::mpsc::Sender<ark_ports::ModelChunk>,
    ) -> Result<ModelResponse> {
        self.requests.lock().unwrap().push(request.messages);
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ModelResponse {
            text: format!("answer {call}"),
            usage: usage(5),
            ..ModelResponse::default()
        })
    }
}

fn executor_with_model(
    store: Arc<ark_store::FileSessionStore>,
    dir: &std::path::Path,
    model: Arc<dyn ModelClient>,
) -> ChildTurnExecutorImpl {
    let providers = ark_provider::ProviderStore::new(dir.to_path_buf());
    let skills = Arc::new(ark_skills::SkillRuntime::new(
        Arc::new(ark_skills::SkillsConfig::default),
        dir.to_path_buf(),
    ));
    let roots = Arc::new(WorkspaceRoots::new(dir.to_path_buf(), dir).unwrap());
    ChildTurnExecutorImpl::new(
        Arc::new(ark_config::ConfigStore::new(RuntimeConfig::default())),
        Arc::new(providers),
        Arc::new(UsageRecorder::new()),
        model,
        Arc::new(ToolRegistry::new()),
        Arc::clone(&store) as Arc<dyn EventSink>,
        store,
        Arc::new(ark_tool::BuiltinSandboxPolicy::new(
            ark_tool::Autonomy::WorkspaceWrite,
        )),
        roots,
        skills,
        Arc::new(ark_ports::NoHooks),
    )
}

fn child_context(parent: ThreadId, child: ChildId, prompt: &str) -> ChildTurnContext {
    ChildTurnContext {
        child_id: child,
        parent_thread_id: parent,
        parent_turn_id: TurnId::new(),
        prompt: prompt.to_string(),
        workspace: None,
        model: None,
        provider_id: None,
        autonomy: None,
        interactive: false,
        cancel: Arc::new(ark_ports::CancelToken::new()),
        steer: Arc::new(ark_ports::SteerQueue::new()),
    }
}

/// Index of the one message with this role and content, so ordering is an
/// assertion instead of a coincidence of list shape.
fn position(messages: &[ark_ports::ModelMessage], role: ModelRole, text: &str) -> usize {
    messages
        .iter()
        .position(|message| message.role == role && message.content == text)
        .unwrap_or_else(|| panic!("missing {role:?} message {text:?}"))
}

#[tokio::test]
async fn a_resumed_child_replays_its_session_before_the_new_message() {
    use ark_ports::SessionStore;

    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        ark_store::FileSessionStore::open(ark_store::StoreConfig::new(dir.path())).unwrap(),
    );
    let parent = store.create_thread("parent").await.unwrap().thread_id;
    let child = ChildId::new();
    store
        .create_child_run(parent, child, "child")
        .await
        .unwrap();

    let model = RecordingModel::new();
    let executor = executor_with_model(Arc::clone(&store), dir.path(), model.clone());
    let ctx = child_context(parent, child, "first task");
    executor.run_child_turn(ctx.clone()).await.unwrap();
    let resumed = ChildTurnContext {
        prompt: "now only the parser".to_string(),
        ..ctx
    };
    executor.run_child_turn(resumed).await.unwrap();

    let requests = model.requests();
    assert_eq!(requests.len(), 2, "one model request per turn");
    let second = &requests[1];
    let earlier = position(second, ModelRole::User, "first task");
    let answer = position(second, ModelRole::Assistant, "answer 0");
    let new_message = position(second, ModelRole::User, "now only the parser");
    assert!(earlier < answer && answer < new_message);
    assert_eq!(
        second
            .iter()
            .filter(|message| message.content == "first task")
            .count(),
        1,
        "the resumed run must not replay the first task twice"
    );
}
