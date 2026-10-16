//! transport 생성 helper.
//!
//! 각 [`McpConfig`](super::McpConfig) variant 를 rmcp transport 로 변환한다.
//! 본 모듈의 진입점은 *transport 객체 반환만* — 실 `serve_client` 호출 +
//! `tools/list` fetch 는 [`super::server::McpServer::connect_with_transport`]
//! 가 담당한다 (production code path 와 in-process 통합 test 의 *공통 진입점*).
//!
//! HTTP transport 는 `connect_http` 를 분리하지 않고
//! [`super::server::McpServer::connect`] 안에 inline 한다 — rmcp 1.7 의
//! `transport::common::reqwest` 모듈이 private 이라 `StreamableHttpClientTransport<reqwest::Client>`
//! 반환 type 을 함수 시그니처에 노출할 수 없다. fug-tools 가 production
//! `[dependencies]` 에 reqwest 를 *type alias 노출용*으로만 의존하지 않도록
//! 해당 type 사용을 server.rs 의 `let` 추론으로 가둔다 (ground-truth § 4 정합).

use rmcp::transport::TokioChildProcess;

use super::config::McpStdioConfig;
use super::error::McpError;

/// stdio child process 를 spawn 한 뒤 rmcp 의 `TokioChildProcess` transport 를 반환.
///
/// `kill_on_drop` 는 [`TokioChildProcess`] 가 내부적으로 처리한다 — `Drop` 시점에
/// `tokio::spawn(child.kill())` 자체 호출.
pub(crate) fn connect_stdio(cfg: &McpStdioConfig) -> Result<TokioChildProcess, McpError> {
    let mut command = tokio::process::Command::new(&cfg.command);
    command.args(&cfg.args);
    // env 를 clear 하지 않는다 — 호출자 (FUG-65) 가 정책 결정. fug-tools 는
    // application 측 env 를 그대로 inherit 한 위에 cfg.env 를 추가한다.
    for (key, value) in &cfg.env {
        command.env(key, value);
    }

    TokioChildProcess::new(command)
        .map_err(|err| McpError::Connect(format!("stdio spawn {}: {err}", cfg.command)))
}
