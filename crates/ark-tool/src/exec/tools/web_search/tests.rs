use super::*;
use ark_common::{ThreadId, TurnId};
use ark_ports::{SandboxDecision, ToolContext};
use serde_json::json;

#[test]
fn plugin_agent_search_parses_only_known_result_fields() {
    let html = r#"<a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fa.org%2F&amp;rut=b">A <b>site</b></a>
        <a href="https://sponsored.org">Ad</a>
        <a class="result__a" href="https://a.org/">duplicate</a>"#;
    assert_eq!(
        html_results(html),
        vec![json!({"url":"https://a.org/", "title":"A site"})]
    );
    let rss = "<channel><link>https://unrelated.org</link><item><title>C &amp; D</title>\
        <link>https://b.org/page</link><description>https://x.org/</description></item>";
    assert_eq!(
        rss_results(rss),
        vec![json!({"url":"https://b.org/page","title":"C & D"})]
    );
    assert!(html_results("<title>human verification</title>").is_empty());
}

#[test]
fn plugin_agent_search_rejects_sensitive_and_non_public_links() {
    for target in [
        "http://a.org",
        "https://me:p@a.org/",
        "https://127.1/",
        "https://[::1]/",
        "https://localhost/",
        "https://a.org/?token=secret",
        "https://a.org/sub/8e716d220abc97310476d4500b382614",
        "file:///tmp/passwd",
        "https://a.org:8080/path",
    ] {
        assert!(candidate(target, "ok").is_none(), "accepted {target}");
    }
    let got = candidate("https://example.org/page#key", "x://credentials").unwrap();
    assert_eq!(
        got,
        json!({"url":"https://example.org/page","title":"example.org"})
    );
}

struct Dedicated;
#[async_trait::async_trait]
impl Tool for Dedicated {
    fn name(&self) -> &str {
        "web-search.web_search"
    }
    fn schema(&self) -> &Value {
        &Value::Null
    }
    async fn execute(&self, ctx: &ToolContext, args: ToolArgs) -> Result<ToolOutput> {
        assert_eq!(ctx.sandbox, SandboxDecision::ReadOnly);
        assert_eq!(args.0, json!({"query":"hello"}));
        Ok(ToolOutput::ok(
            r#"{"results":[{"url":"https://ok.org/","title":"OK","body":"secret"}]}"#,
        ))
    }
}
struct NoEgress;
#[async_trait::async_trait]
impl HttpCapability for NoEgress {
    async fn request(&self, _: &str, _: OutboundRequest) -> Result<ark_ports::OutboundResponse> {
        panic!("dedicated queries must never be forwarded")
    }
}

#[tokio::test]
async fn plugin_agent_search_does_not_forward_other_arguments_or_raw_mcp_text() {
    let ctx = ToolContext {
        thread_id: ThreadId::new(),
        turn_id: TurnId::new(),
        sandbox: SandboxDecision::ReadOnly,
        env: Default::default(),
        workspace: Default::default(),
    };
    let dedicated: Arc<dyn Tool> = Arc::new(Dedicated);
    let mut search = PluginWebSearch::new(
        Arc::new(NoEgress),
        Some(Arc::downgrade(&dedicated)),
        Default::default(),
    );
    let args = || ToolArgs(json!({"query":"hello"}));
    let result = search.execute(&ctx, args()).await.unwrap();
    assert!(result.ok);
    assert_eq!(
        serde_json::from_str::<Value>(&result.content).unwrap(),
        json!([{"url":"https://ok.org/", "title":"OK"}])
    );
    assert!(
        !search
            .execute(&ctx, ToolArgs(json!({"query":"hello","command":"extra"})))
            .await
            .unwrap()
            .ok
    );
    search.approvals.rules.push(ark_contract::ApprovalRule {
        tools: vec!["web-search.web_search".into()],
        pattern: String::new(),
        action: ark_contract::ApprovalAction::Deny,
    });
    assert!(!search.execute(&ctx, args()).await.unwrap().ok);
    search.approvals.rules.clear();
    drop(dedicated);
    assert!(!search.execute(&ctx, args()).await.unwrap().ok);
}
