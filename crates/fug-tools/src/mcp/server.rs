//! 연결된 MCP server 의 lifecycle handle.
//!
//! [`McpServer::connect`] 는 [`McpConfig`] variant 를 분기해 transport 를 생성한
//! 뒤 rmcp `serve_client` 를 호출하고 `tools/list` 응답을 캐싱한다. tool 목록은
//! [`McpTool`] adapter 로 변환되어 [`McpServer::tools`] 로 노출된다.
//!
//! # lifecycle
//!
//! - `Arc<McpServer>` 가 외부 owner. 다중 ref 가 자연스럽다 (peer 는 cheap clone).
//! - `shutdown(self: Arc<Self>)` 는 마지막 ref 일 때만 호출 가능 — 다른 ref 가
//!   남아 있으면 `McpError::Connect("shutdown: still shared")` 반환.
//! - Drop 경로에서는 rmcp `RunningService::Drop` 이 자동 cancel — 명시 cleanup
//!   생략해도 zombie 없음.

use std::collections::HashMap;
use std::sync::Arc;

use reqwest::header::{HeaderName, HeaderValue};
use rmcp::Peer;
use rmcp::ServiceExt;
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use tokio::sync::Mutex;

use super::auth;
use super::config::McpConfig;
use super::error::McpError;
use super::tool::McpTool;
use super::transport;

/// 연결된 MCP server 의 handle.
///
/// 본 struct 는 `Arc` 안에 감싸 사용하는 것이 표준 — peer 는 cheap clone, tool
/// 목록은 connect 시 1회 fetch + [`McpTool`] adapter 로 변환된 후 불변. tool
/// 변경 (`tools/list_changed`) 처리는 M1 범위 밖 (Future Work).
///
/// `peer` 는 `running` 에서도 접근 가능하지만 별도 필드로 캐싱한다 —
/// `running` 은 `Mutex<Option<...>>` 안에 있어 hot path (peer / tool call)
/// 에서 lock 을 피하기 위함. shutdown 시 `running.take()` 후에도 peer 자체는
/// 유효 (rmcp 측 channel 은 cancel 후 closed 상태).
#[non_exhaustive]
pub struct McpServer {
    peer: Peer<RoleClient>,
    tools: Vec<Arc<McpTool>>,
    running: Mutex<Option<RunningService<RoleClient, ()>>>,
}

impl McpServer {
    /// [`McpConfig`] variant 를 분기해 transport 를 생성한 뒤 rmcp client 를
    /// 초기화하고 `tools/list` 응답을 캐싱한다.
    pub async fn connect(config: McpConfig) -> Result<Arc<Self>, McpError> {
        match config {
            McpConfig::Stdio(cfg) => {
                let transport = transport::connect_stdio(&cfg)?;
                Self::connect_with_transport(transport).await
            }
            McpConfig::Http(cfg) => {
                let mut http_config =
                    StreamableHttpClientTransportConfig::with_uri(cfg.url.clone());

                if !cfg.headers.is_empty() {
                    http_config = http_config.custom_headers(build_header_map(&cfg.headers)?);
                }

                if let Some(auth) = &cfg.auth {
                    let token = auth::resolve_bearer_token(auth).await?;
                    http_config = http_config.auth_header(token);
                }

                let transport = StreamableHttpClientTransport::from_config(http_config);
                Self::connect_with_transport(transport).await
            }
        }
    }

    /// 사전에 준비한 rmcp transport 로 client 를 초기화한다. [`Self::connect`]
    /// 와 통합 test (`tokio::io::duplex` pair) 의 *공통 진입점*. FUG-65 의
    /// 사용자 정의 transport (예: unix socket) 도 본 entry 로 합류할 수 있다.
    ///
    /// `#[doc(hidden)]` — semver 보호가 아닌 *discoverability* 차단만 의도.
    /// 외부 호출자는 `connect(McpConfig)` 진입을 권장.
    #[doc(hidden)]
    pub async fn connect_with_transport<T, E, A>(transport: T) -> Result<Arc<Self>, McpError>
    where
        T: rmcp::transport::IntoTransport<RoleClient, E, A>,
        E: std::error::Error + Send + Sync + 'static,
        A: 'static,
    {
        let running = ()
            .serve(transport)
            .await
            .map_err(|err| McpError::Connect(format!("rmcp client initialize: {err}")))?;

        let raw_tools = running
            .peer()
            .list_all_tools()
            .await
            .map_err(|err| McpError::Protocol(format!("tools/list: {err}")))?;

        let peer = running.peer().clone();
        let tools: Vec<Arc<McpTool>> = raw_tools
            .iter()
            .map(|raw| Arc::new(McpTool::from_rmcp(peer.clone(), raw)))
            .collect();

        Ok(Arc::new(Self {
            peer,
            tools,
            running: Mutex::new(Some(running)),
        }))
    }

    /// MCP peer handle — `tools/call` 등 request 진입점.
    pub fn peer(&self) -> &Peer<RoleClient> {
        &self.peer
    }

    /// connect 시점에 캐싱된 tool adapter 목록 (Arc clone — zero-cost).
    ///
    /// 외부 application (FUG-65) 가 본 목록을 `ToolRegistry::register_erased`
    /// 로 합류시킨다.
    pub fn tools(&self) -> Vec<Arc<McpTool>> {
        self.tools.clone()
    }

    /// 마지막 ref 일 때만 graceful cancel 가능. shared `Arc` 인 경우
    /// [`McpError::Connect`] 반환.
    pub async fn shutdown(self: Arc<Self>) -> Result<(), McpError> {
        let server = Arc::try_unwrap(self)
            .map_err(|_| McpError::Connect("shutdown: still shared".into()))?;

        let mut guard = server.running.lock().await;
        let Some(running) = guard.take() else {
            return Ok(());
        };
        drop(guard);

        running
            .cancel()
            .await
            .map_err(|err| McpError::Connect(format!("rmcp cancel: {err}")))?;
        Ok(())
    }
}

fn build_header_map(
    src: &HashMap<String, String>,
) -> Result<HashMap<HeaderName, HeaderValue>, McpError> {
    let mut headers = HashMap::with_capacity(src.len());
    for (key, value) in src {
        let name = HeaderName::from_bytes(key.as_bytes())
            .map_err(|err| McpError::Connect(format!("invalid header name '{key}': {err}")))?;
        let val = HeaderValue::from_str(value)
            .map_err(|err| McpError::Connect(format!("invalid header value for '{key}': {err}")))?;
        headers.insert(name, val);
    }
    Ok(headers)
}
