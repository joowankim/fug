//! MCP stub server fixture — *fug-tools 자기 통합 test* + *외부 application
//! (chat-cli / task-cli) 통합 test* 의 공유 진입 자리 (FUG-68).
//!
//! `#[cfg(feature = "testing")]` opt-in — production build 의 rmcp `server` /
//! `transport-async-rw` feature 가 비활성 (binary 크기 자리 보호). 외부 사용자는
//! `[dev-dependencies] fug-tools = { features = ["testing"] }` 활성 후 import.
//!
//! 본 fixture 는 [`McpStubServer`] (`ServerHandler` impl, echo + slow_echo 2
//! tool) + [`spawn_stub_pair`] (in-process `tokio::io::duplex` pair +
//! `serve_server` + `connect_with_transport`) 두 자리만 노출. 사용자 정의 tool
//! 묶음은 Future Work (D3 — 본 진입 자리는 *고정 2 tool* 만).
//!
//! `McpServer::connect` 의 transport 변환 단계만 우회 — 이후 *serve_client +
//! tools/list + shutdown* 은 production code path 그대로.

use std::borrow::Cow;
use std::sync::Arc;

use rmcp::ServiceExt;
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, Content, ListToolsResult, PaginatedRequestParams,
    RawContent, ServerCapabilities, ServerInfo, Tool,
};
use rmcp::service::{NotificationContext, RequestContext, RoleServer};
use serde_json::json;
use tokio::io::DuplexStream;

use super::McpServer;

/// MCP stub server — `ServerHandler` impl 의 *고정 2 tool* (echo + slow_echo)
/// fixture. 외부 통합 test 가 *실 stdio transport 우회* + *MCP 프로토콜 정합*
/// 자리만 검증할 때 진입.
///
/// - `echo` — 입력 `text` 그대로 반환 (success path 회귀)
/// - `slow_echo` — 5s sleep 후 반환 (cancel race fixture)
///
/// `Clone` — `serve` 가 `self` 소비 자리 라 `Clone` 필요.
#[derive(Clone)]
pub struct McpStubServer;

impl ServerHandler for McpStubServer {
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
        let schema_obj = schema.as_object().cloned().expect("object schema");

        let mut echo = Tool::default();
        echo.name = Cow::Borrowed("echo");
        echo.description = Some(Cow::Borrowed("echo input text back to caller"));
        echo.input_schema = Arc::new(schema_obj.clone());

        let mut slow_echo = Tool::default();
        slow_echo.name = Cow::Borrowed("slow_echo");
        slow_echo.description = Some(Cow::Borrowed("sleep 5s then echo — cancel race fixture"));
        slow_echo.input_schema = Arc::new(schema_obj);

        Ok(ListToolsResult {
            next_cursor: None,
            meta: None,
            tools: vec![echo, slow_echo],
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
            "slow_echo" => {
                // cancel race fixture — 5s sleep 후 응답. fug 측 cancel 이 발화
                // 하면 본 await 보다 먼저 `ToolError::Cancelled` 가 반환되어야
                // 한다 (tool.rs::execute_erased_value 의 `tokio::select!`).
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                Ok(CallToolResult::success(vec![Content::new(
                    RawContent::text("slow".to_string()),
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

/// in-process duplex pair 한 쌍으로 server + client 를 띄운다.
///
/// 반환 = `(Arc<McpServer>, JoinHandle)`. caller 는 `McpServer` 로 `tools()` /
/// `peer()` / `shutdown()` 진입 + `JoinHandle` 로 server task 종료 대기 (또는
/// drop — `server.shutdown()` 호출 시 transport 닫힘으로 task 종료 자연).
///
/// # Panics
///
/// stub server initialize 실패 또는 client connect 실패 시 panic — fixture 자리
/// (test infra) 라 panic 자연.
pub async fn spawn_stub_pair() -> (Arc<McpServer>, tokio::task::JoinHandle<()>) {
    let (client_io, server_io): (DuplexStream, DuplexStream) = tokio::io::duplex(8192);

    let handler = tokio::spawn(async move {
        let running = McpStubServer
            .serve(server_io)
            .await
            .expect("stub server initialize");
        let _ = running.waiting().await;
    });

    let server = McpServer::connect_with_transport(client_io)
        .await
        .expect("client connect");
    (server, handler)
}
