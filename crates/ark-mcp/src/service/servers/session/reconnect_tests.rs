use super::*;
use crate::domain::jsonrpc::{JsonRpcNotification, JsonRpcRequest};
use crate::service::servers::tool::McpToolAdapter;
use crate::service::transport::{McpTransport, TransportKind};
use ark_ports::{SandboxDecision, Tool, ToolArgs, ToolContext};
use async_trait::async_trait;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy)]
enum CallMode {
    Ok,
    Closed,
    RemoteError,
}

struct ScriptedTransport {
    closed: AtomicBool,
    close_count: AtomicU32,
    initialize_count: AtomicU32,
    mode: CallMode,
}

impl ScriptedTransport {
    fn new(mode: CallMode) -> Arc<Self> {
        Arc::new(Self {
            closed: AtomicBool::new(false),
            close_count: AtomicU32::new(0),
            initialize_count: AtomicU32::new(0),
            mode,
        })
    }
}

#[async_trait]
impl McpTransport for ScriptedTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::Stdio
    }

    async fn request(&self, req: JsonRpcRequest) -> Result<JsonRpcResponse> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(
                ArkError::new(ArkErrorCode::RuntimeUnavailable, "mcp transport closed")
                    .with_detail("mcp_transport_closed"),
            );
        }
        match req.method.as_str() {
            METHOD_INITIALIZE => {
                self.initialize_count.fetch_add(1, Ordering::SeqCst);
                Ok(JsonRpcResponse::ok(
                    req.id,
                    json!({
                        "protocolVersion": "2025-06-18",
                        "capabilities": {},
                        "serverInfo": { "name": "scripted", "version": "0" }
                    }),
                ))
            }
            METHOD_TOOLS_CALL => match self.mode {
                CallMode::Ok => Ok(JsonRpcResponse::ok(
                    req.id,
                    json!({ "content": [{ "type": "text", "text": "ok" }], "isError": false }),
                )),
                CallMode::Closed => Err(ArkError::new(
                    ArkErrorCode::RuntimeUnavailable,
                    "mcp server closed stdout",
                )
                .with_detail("mcp_transport_closed")),
                CallMode::RemoteError => Ok(JsonRpcResponse::err(
                    req.id,
                    crate::domain::jsonrpc::JsonRpcError::new(-32603, "remote boom"),
                )),
            },
            _ => Ok(JsonRpcResponse::ok(req.id, json!({ "tools": [] }))),
        }
    }

    async fn notify(&self, _note: JsonRpcNotification) -> Result<()> {
        Ok(())
    }

    async fn close(&self) -> Result<()> {
        self.closed.store(true, Ordering::SeqCst);
        self.close_count.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

fn test_entry() -> McpServerEntry {
    McpServerEntry {
        id: "scripted".into(),
        transport: McpTransportKind::Stdio,
        enabled: true,
        command: Some("unused".into()),
        args: vec![],
        url: None,
        allow_tools: vec![],
        env: Default::default(),
        headers: Default::default(),
    }
}

fn tool_ctx() -> ToolContext {
    ToolContext {
        thread_id: ark_common::ThreadId::new(),
        turn_id: ark_common::TurnId::new(),
        workspace: std::env::temp_dir(),
        sandbox: SandboxDecision::ReadOnly,
        env: BTreeMap::new(),
    }
}

#[tokio::test]
async fn transport_closed_degrades_and_the_next_call_reconnects_without_deadlock() {
    let first = ScriptedTransport::new(CallMode::Closed);
    let session = ServerSession::for_test(test_entry(), first.clone());
    let adapter = McpToolAdapter::new("scripted", "echo", None, session.clone());
    let failed = adapter
        .execute(&tool_ctx(), ToolArgs(json!({})))
        .await
        .unwrap();
    assert!(!failed.ok, "{}", failed.content);
    assert!(session.is_degraded());
    assert!(first.close_count.load(Ordering::SeqCst) >= 1);

    let next = ScriptedTransport::new(CallMode::Ok);
    session.set_reconnect_transport(next.clone()).await;
    let recovered = tokio::time::timeout(
        Duration::from_secs(2),
        adapter.execute(&tool_ctx(), ToolArgs(json!({}))),
    )
    .await
    .expect("reconnect must not deadlock on the session gate")
    .unwrap();
    assert!(recovered.ok, "{}", recovered.content);
    assert!(!session.is_degraded());
    assert_eq!(next.initialize_count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn remote_tool_error_does_not_degrade_the_session() {
    let transport = ScriptedTransport::new(CallMode::RemoteError);
    let session = ServerSession::for_test(test_entry(), transport.clone());
    let adapter = McpToolAdapter::new("scripted", "boom", None, session.clone());
    let failed = adapter
        .execute(&tool_ctx(), ToolArgs(json!({})))
        .await
        .unwrap();
    assert!(!failed.ok, "{}", failed.content);
    assert!(failed.content.contains("remote boom"), "{}", failed.content);
    assert!(!session.is_degraded());
    assert_eq!(transport.close_count.load(Ordering::SeqCst), 0);
}
