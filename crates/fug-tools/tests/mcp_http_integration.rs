//! MCP streamable HTTP transport 통합 test (FUG-62 commit 4).
//!
//! rmcp 1.7 의 `StreamableHttpService` (tower service) 를 axum Router 에 mount
//! 한 뒤 ephemeral TCP port 에 bind 하고 fug 의 `McpServer::connect` 가
//! production code path (`StreamableHttpClientTransport::from_config`) 가
//! 연결되는지 회귀 검증한다.
//!
//! custom headers / auth 회귀는 `tests/mcp_auth_integration.rs` 에서 별도 — 본
//! test 는 `McpHttpConfig::new(url)` 만 검증.

use std::borrow::Cow;
use std::sync::Arc;

use fug_kernel::{ErasedTool, ToolExecCtx};
use fug_tools::mcp::{McpConfig, McpHttpConfig, McpServer};
use fug_types::ToolCallId;
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, Content, ListToolsResult, PaginatedRequestParams,
    RawContent, ServerCapabilities, ServerInfo, Tool,
};
use rmcp::service::{NotificationContext, RequestContext, RoleServer};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
struct EchoServer;

impl ServerHandler for EchoServer {
    fn get_info(&self) -> ServerInfo {
        let mut info = ServerInfo::default();
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, rmcp::ErrorData> {
        let schema = json!({
            "type": "object",
            "properties": {
                "text": { "type": "string" }
            },
            "required": ["text"]
        });
        let schema = schema.as_object().cloned().expect("object schema");

        let mut tool = Tool::default();
        tool.name = Cow::Borrowed("echo");
        tool.description = Some(Cow::Borrowed("echo input text back to caller"));
        tool.input_schema = Arc::new(schema);

        Ok(ListToolsResult {
            next_cursor: None,
            meta: None,
            tools: vec![tool],
        })
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        match request.name.as_ref() {
            "echo" => {
                let text = request
                    .arguments
                    .as_ref()
                    .and_then(|args| args.get("text"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                Ok(CallToolResult::success(vec![Content::new(
                    RawContent::text(text.to_string()),
                    None,
                )]))
            }
            other => Ok(CallToolResult::error(vec![Content::new(
                RawContent::text(format!("unknown tool: {other}")),
                None,
            )])),
        }
    }

    async fn on_initialized(&self, _context: NotificationContext<RoleServer>) {}
}

/// axum + StreamableHttpService 를 ephemeral port 에 띄운 뒤 fug-side
/// `McpServer::connect(McpConfig::Http(...))` 로 합류.
async fn spawn_http_stub_server() -> (Arc<McpServer>, CancellationToken) {
    let ct = CancellationToken::new();
    let service: StreamableHttpService<EchoServer, LocalSessionManager> =
        StreamableHttpService::new(
            || Ok(EchoServer),
            Default::default(),
            StreamableHttpServerConfig::default().with_cancellation_token(ct.child_token()),
        );

    let router = axum::Router::new().nest_service("/mcp", service);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("ephemeral port bind");
    let addr = listener.local_addr().expect("local_addr");

    let shutdown_ct = ct.child_token();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move { shutdown_ct.cancelled_owned().await })
            .await;
    });

    let url = format!("http://{addr}/mcp");
    let server = McpServer::connect(McpConfig::Http(McpHttpConfig::new(url)))
        .await
        .expect("HTTP MCP connect");

    (server, ct)
}

#[tokio::test]
async fn http_streamable_connect_lists_one_echo_tool() {
    // Arrange + Act
    let (server, _ct) = spawn_http_stub_server().await;

    // Assert
    let tools = server.tools();
    assert_eq!(1, tools.len());
    assert_eq!("echo", tools[0].name());
    let schema = tools[0].schema();
    assert_eq!("echo input text back to caller", schema.description);
}

#[tokio::test]
async fn http_streamable_tool_call_returns_echo_result() {
    // Arrange
    let (server, _ct) = spawn_http_stub_server().await;
    let tool = server.tools().into_iter().next().expect("echo tool");
    let cancel = CancellationToken::new();
    let id = ToolCallId("call_http_echo".into());
    let ctx = ToolExecCtx::new(&cancel, &id);

    // Act
    let result = tool
        .execute_erased_value(json!({ "text": "hello over HTTP" }), &ctx)
        .await
        .expect("echo 호출 성공");

    // Assert
    assert_eq!(Value::String("hello over HTTP".into()), result);
}
