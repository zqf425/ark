use super::*;
use ark_ports::{ModelChunk, ModelRequest, ModelResponse};
use serde_json::Value;
use tokio::sync::mpsc;

struct Model {
    tool: Option<&'static str>,
    search: bool,
}

#[async_trait::async_trait]
impl ModelClient for Model {
    fn provider_id(&self) -> &str {
        "fixture"
    }
    fn model(&self) -> &str {
        "fixture"
    }

    async fn stream(
        &self,
        request: ModelRequest,
        _: mpsc::Sender<ModelChunk>,
    ) -> Result<ModelResponse> {
        assert_eq!(request.tools.len(), usize::from(self.search));
        if self.search {
            assert_eq!(request.tools[0]["name"], SEARCH);
        }
        assert!(!request
            .messages
            .iter()
            .any(|m| m.content.contains("private workspace")));
        assert_eq!(request.max_tokens, Some(2048));
        if let Some(tool) = self.tool {
            if !request.messages.iter().any(|m| m.role == ModelRole::Tool) {
                return Ok(ModelResponse {
                    tool_calls: vec![("call_1".into(), tool.into(), json!({"query":"from-model"}))],
                    ..Default::default()
                });
            }
        }
        Ok(ModelResponse {
            text: "https://not-from-search.org".into(),
            ..Default::default()
        })
    }
}

struct Search(&'static str);
#[async_trait::async_trait]
impl Tool for Search {
    fn name(&self) -> &str {
        SEARCH
    }
    fn schema(&self) -> &Value {
        &Value::Null
    }
    async fn execute(&self, ctx: &ToolContext, args: ToolArgs) -> Result<ToolOutput> {
        assert!(ctx.workspace.as_os_str().is_empty());
        assert!(ctx.env.is_empty());
        assert_eq!(ctx.sandbox, SandboxDecision::ReadOnly);
        assert_eq!(args.get_str("query"), Some(self.0));
        Ok(ToolOutput::ok(
            r#"[{"url":"https://source.org/","title":"source"}]"#,
        ))
    }
}

fn agent(tool: Option<&'static str>, expected_query: Option<&'static str>) -> PluginAgent {
    PluginAgent {
        model: Some(Arc::new(Model {
            tool,
            search: expected_query.is_some(),
        })),
        seed: ModelSeed {
            messages: vec![ModelMessage::system("private workspace")],
            dynamic_tail: vec![ModelMessage::system("private workspace")],
            tools: vec![json!({"name":"bash"})],
            ..Default::default()
        },
        limits: TurnLimits::default(),
        search: expected_query.map(|q| Arc::new(Search(q)) as Arc<dyn Tool>),
    }
}

async fn run_fixture(agent: PluginAgent, query: &str, cancel: CancelToken) -> Result<AgentResult> {
    agent
        .execute(
            TurnEvents::new(ThreadId::new(), TurnId::new()),
            "prompt".into(),
            query.into(),
            cancel,
            Arc::new(|_| {}),
        )
        .await
}

#[tokio::test]
async fn model_search_returns_only_adapter_evidence() {
    let result = run_fixture(
        agent(Some(SEARCH), Some("from-model")),
        "fallback",
        CancelToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(result.sources.len(), 1);
    assert_eq!(result.sources[0].url, "https://source.org/");
    assert_eq!(result.text, "https://not-from-search.org");
}

#[tokio::test]
async fn text_task_is_isolated_and_denies_arbitrary_tool_calls() {
    let result = run_fixture(agent(Some("bash"), None), "fallback", CancelToken::new())
        .await
        .unwrap();
    assert_eq!(result.text, "https://not-from-search.org");
    assert!(result.sources.is_empty());
    let mut unavailable = agent(None, None);
    unavailable.model = None;
    assert!(run_fixture(unavailable, "", CancelToken::new())
        .await
        .is_err());
}

#[tokio::test]
async fn absent_or_non_searching_model_uses_declared_query_only() {
    for offline in [true, false] {
        let mut plugin = agent(None, Some("fallback"));
        if offline {
            plugin.model = None;
        }
        let result = run_fixture(plugin, "fallback", CancelToken::new())
            .await
            .unwrap();
        assert_eq!(result.sources[0].title, "source");
        assert!(result.text.is_empty());
    }
}

#[tokio::test]
async fn no_evidence_or_cancelled_task_never_returns_model_claims() {
    let missing = run_fixture(agent(None, Some("unused")), "", CancelToken::new()).await;
    assert!(missing.is_err());
    let cancel = CancelToken::new();
    cancel.cancel();
    let result = run_fixture(agent(None, Some("unused")), "fallback", cancel).await;
    assert_eq!(result.unwrap_err().code, ArkErrorCode::Conflict);
}
