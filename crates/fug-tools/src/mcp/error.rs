//! MCP wrapper 의 *error 표면*. 외부 사용자 (chat-cli / task-cli / 사용자
//! application) 가 connect / tool call 경로에서 *변환된 `ToolError`* 만 보도록
//! `McpError` → `ToolError` 변환을 단일화한다.
//!
//! - rmcp 내부 error (transport / service / auth) 는 본 모듈의 `From` impl 으로
//!   wrap.
//! - 변환 정책 (M8) — 모든 외부 변종은 `ToolError::execution(...)` 으로 흡수.
//!   `Cancelled` 만 `ToolError::Cancelled` 로 1:1 매핑 — kernel C4 grace + abort
//!   경로 정합.
//!
//! `#[non_exhaustive]` (FUG-60 정합) — 새 transport / auth variant 추가 시 외부
//! exhaustive match 가 깨지지 않는다. 단 본 crate 내부 변환 코드는 *exhaustive*
//! — 새 variant 가 들어오면 컴파일러가 매핑 누락을 잡는다.

use fug_types::ToolError;

/// MCP wrapper 내부 error.
///
/// 사용자 application 은 보통 [`ToolError`] 만 본다 — `McpError` 는 *변환 source*
/// 로 노출되며, registry 등록 / connect 경로에서 `From` impl 으로 흡수된다.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum McpError {
    /// transport 연결 실패 — stdio child spawn / HTTP TCP / DNS 등.
    #[error("MCP connect failed: {0}")]
    Connect(String),

    /// MCP protocol 위반 — JSON-RPC envelope / capability negotiation / 응답 형식.
    #[error("MCP protocol error: {0}")]
    Protocol(String),

    /// 인증 실패 — bearer token 거부 / OAuth2 token fetch / refresh.
    #[error("MCP auth error: {0}")]
    Auth(String),

    /// `tools/call` request 의 server-side 실패 — 서버가 `is_error: true` 또는
    /// transport 자체 fault 응답.
    #[error("MCP tool call failed: {0}")]
    ToolCall(String),

    /// cancel 신호로 중단 — `ToolExecCtx.cancel` 발동.
    #[error("MCP operation cancelled")]
    Cancelled,
}

impl From<McpError> for ToolError {
    fn from(err: McpError) -> Self {
        match err {
            McpError::Cancelled => ToolError::Cancelled,
            McpError::Connect(msg) => ToolError::execution(format!("MCP connect: {msg}")),
            McpError::Protocol(msg) => ToolError::execution(format!("MCP protocol: {msg}")),
            McpError::Auth(msg) => ToolError::execution(format!("MCP auth: {msg}")),
            McpError::ToolCall(msg) => ToolError::execution(format!("MCP tool call: {msg}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_error_maps_to_tool_execution_error() {
        // Arrange
        let err = McpError::Connect("ENOENT".into());

        // Act
        let tool_err: ToolError = err.into();

        // Assert
        assert!(matches!(tool_err, ToolError::Execution { ref msg } if msg.contains("MCP connect: ENOENT")));
    }

    #[test]
    fn cancelled_error_maps_to_tool_cancelled() {
        // Arrange
        let err = McpError::Cancelled;

        // Act
        let tool_err: ToolError = err.into();

        // Assert
        assert!(matches!(tool_err, ToolError::Cancelled));
    }

    #[test]
    fn error_variants_non_exhaustive_compile_fence() {
        // Arrange — 새 variant 추가 시 `From<McpError> for ToolError` 의 exhaustive
        // match 가 컴파일러로 강제된다 (본 list 도 같이 갱신 필요).
        let variants = [
            McpError::Connect("c".into()),
            McpError::Protocol("p".into()),
            McpError::Auth("a".into()),
            McpError::ToolCall("t".into()),
            McpError::Cancelled,
        ];

        // Act + Assert — 각 variant 가 ToolError 로 변환되는지 (panic 없음).
        for err in variants {
            let _: ToolError = err.into();
        }
    }
}
