//! `fug-tools::mcp` — MCP (Model Context Protocol) server wrapper.
//!
//! 외부 MCP server 의 tool 표면을 fug-kernel [`ErasedTool`] adapter 로 변환한다.
//! 사용자 application (chat-cli / task-cli) 이 [`McpConfig`] 를 제공하면
//! [`McpServer::connect`] 가 transport (stdio 또는 streamable HTTP) 를 spawn 한
//! 뒤 `tools/list` 응답을 [`McpTool`] 목록으로 변환한다.
//!
//! [`ErasedTool`]: fug_kernel::ErasedTool
//!
//! # 책임 분배 (ground-truth § 3 *얕은 책임*)
//!
//! - 본 sub-module 책임 = *MCP protocol 어댑팅* + *server lifecycle* + *config
//!   데이터 구조* 까지.
//! - **자동 register** (`.mcp.json` 로드 + ChatToolRegistry 등록) 은 FUG-65
//!   (별 task) 의 책임.
//! - **permission gate** 는 application 의 `ChatBehavior::before_tool` slot.
//! - **per-server `cancel_safety` override** 는 Future Work (모든 MCP tool 을
//!   현재 `Unsafe` 로 하드코딩 — 외부 서버 동작이 불투명).
//!
//! # `ErasedTool` 직접 구현 근거
//!
//! MCP tool 의 schema 는 *런타임* 에 결정된다 (server `tools/list` 응답). 따라서
//! [`fug_kernel::Tool`] 의 compile-time `type Args` / `type Details` associated
//! type 은 부적합 — `ErasedTool` 의 raw JSON in/out 표면이 자연스럽게 합류한다.
//! kernel `tool.rs` doc comment 의 *"직접 구현은 외부 API 호환 도구 (e.g. MCP)
//! 어댑터에 한정"* 정합 — 본 sub-module 이 최초 실증.
//!
//! # 토큰 효율
//!
//! MCP tool 의 output (예: filesystem MCP 의 large directory listing) 은 호출자
//! application 의 *output truncate* 정책으로 흡수 (chat-cli scope, 별 task).
//! 본 sub-module 은 raw `Content` → `serde_json::Value` 변환만 담당.

mod auth;
pub mod config;
pub mod error;
pub mod server;
pub mod tool;
mod transport;

// FUG-68 — stub MCP server fixture (`McpStubServer` + `spawn_stub_pair`).
// `testing` feature opt-in — production build 의 rmcp `server` /
// `transport-async-rw` feature 가 비활성 (binary 크기 자리 보호). 외부 사용자
// (chat-cli / task-cli 통합 test + fug-tools 자기 통합 test) 가
// `[dev-dependencies] fug-tools = { features = ["testing"] }` 활성 후 import.
#[cfg(feature = "testing")]
pub mod testing;

pub use config::{McpAuth, McpConfig, McpHttpConfig, McpStdioConfig, OAuth2Config};
pub use error::McpError;
pub use server::McpServer;
pub use tool::McpTool;
