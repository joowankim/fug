//! MCP HTTP transport 의 인증 통합 test (FUG-62).
//!
//! - Bearer: fug `McpHttpConfig.with_auth(McpAuth::Bearer)` 가 axum 위 rmcp
//!   MCP server 측 `Authorization` header 로 정확 부착되는지 회귀.
//! - OAuth2 client_credentials: wiremock 안 token endpoint mock 응답을 fug 가
//!   client_credentials grant 로 받은 뒤 같은 header 로 합류하는지 회귀.

use std::borrow::Cow;
use std::sync::Arc;

use axum::{
    extract::{Request, State},
    http::HeaderMap,
    middleware::{self, Next},
    response::Response,
};
use fug_tools::mcp::{McpAuth, McpConfig, McpHttpConfig, McpServer, OAuth2Config};
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, Content, ListToolsResult, PaginatedRequestParams,
    RawContent, ServerCapabilities, ServerInfo, Tool,
};
use rmcp::service::{NotificationContext, RequestContext, RoleServer};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use serde_json::json;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

type CapturedAuth = Arc<Mutex<Option<String>>>;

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
        let schema = json!({"type":"object","properties":{}}).as_object().cloned().unwrap();
        let mut tool = Tool::default();
        tool.name = Cow::Borrowed("echo");
        tool.input_schema = Arc::new(schema);
        Ok(ListToolsResult {
            next_cursor: None,
            meta: None,
            tools: vec![tool],
        })
    }

    async fn call_tool(
        &self,
        _request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        Ok(CallToolResult::success(vec![Content::new(
            RawContent::text("ok".to_string()),
            None,
        )]))
    }

    async fn on_initialized(&self, _context: NotificationContext<RoleServer>) {}
}

/// 받은 `Authorization` header 를 captured slot 에 저장하는 middleware.
async fn capture_authorization(
    State(captured): State<CapturedAuth>,
    headers: HeaderMap,
    request: Request,
    next: Next,
) -> Response {
    if let Some(value) = headers.get("authorization") {
        if let Ok(s) = value.to_str() {
            *captured.lock().await = Some(s.to_string());
        }
    }
    next.run(request).await
}

/// MCP server (axum + StreamableHttpService) 띄우고 `Authorization` header
/// 를 캡쳐하는 storage 와 함께 반환.
async fn spawn_mcp_with_auth_capture() -> (String, CapturedAuth, CancellationToken) {
    let ct = CancellationToken::new();
    let captured: CapturedAuth = Arc::new(Mutex::new(None));

    let service: StreamableHttpService<EchoServer, LocalSessionManager> =
        StreamableHttpService::new(
            || Ok(EchoServer),
            Default::default(),
            StreamableHttpServerConfig::default().with_cancellation_token(ct.child_token()),
        );

    let router = axum::Router::new()
        .nest_service("/mcp", service)
        .layer(middleware::from_fn_with_state(
            captured.clone(),
            capture_authorization,
        ));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("local_addr");

    let shutdown_ct = ct.child_token();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move { shutdown_ct.cancelled_owned().await })
            .await;
    });

    let url = format!("http://{addr}/mcp");
    (url, captured, ct)
}

#[tokio::test]
async fn http_bearer_auth_header_set() {
    // Arrange
    let (url, captured, _ct) = spawn_mcp_with_auth_capture().await;
    let config = McpConfig::Http(
        McpHttpConfig::new(url).with_auth(McpAuth::Bearer {
            token: "static-bearer-xyz".into(),
        }),
    );

    // Act — connect → initialize + tools/list 가 자동으로 server 에 GET/POST.
    let server = McpServer::connect(config).await.expect("HTTP bearer connect");
    drop(server); // Drop 자동 cancel.

    // Assert — captured 에 Bearer header 가 들어왔다.
    let captured = captured.lock().await;
    let header = captured.as_deref().expect("server 가 Authorization header 수신");
    assert_eq!("Bearer static-bearer-xyz", header);
}

#[tokio::test]
async fn oauth2_client_credentials_token_fetch_and_use() {
    // Arrange — wiremock token endpoint + 별도 axum MCP server.
    let token_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "minted-oauth2-token",
            "token_type": "Bearer",
            "expires_in": 3600,
        })))
        .mount(&token_server)
        .await;

    let (mcp_url, captured, _ct) = spawn_mcp_with_auth_capture().await;
    let cfg = OAuth2Config::new(
        format!("{}/token", token_server.uri()),
        "fug-client",
        "fug-secret",
    )
    .with_scope("mcp:read");
    let config = McpConfig::Http(McpHttpConfig::new(mcp_url).with_auth(McpAuth::OAuth2(cfg)));

    // Act
    let server = McpServer::connect(config)
        .await
        .expect("OAuth2 client_credentials connect");
    drop(server);

    // Assert — wiremock token endpoint 가 1회 호출됨 (mount 후 wiremock 의 Drop
    // 이 미충족 expectation 에서 panic) + captured 에 fetched token.
    let captured = captured.lock().await;
    let header = captured
        .as_deref()
        .expect("MCP server 가 Authorization header 수신");
    assert_eq!("Bearer minted-oauth2-token", header);
}
