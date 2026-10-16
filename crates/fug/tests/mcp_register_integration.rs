//! `register_mcp_tools` / `register_mcp_server_tools` / `shutdown_mcp_servers`
//! 통합 test (FUG-65 + FUG-68 진입 자리).
//!
//! 본 test 는 *register 로직 정합* 의 본질 분기를 검증한다:
//! - empty path / shutdown empty (FUG-65 기본 case)
//! - spawn 실패 → warning collect (FUG-65 기본 case)
//! - **stub server + register_mcp_server_tools 진입 → tool register 회귀** (FUG-68)
//! - **duplicate tool name 충돌 → warning + 첫 등록 정합** (FUG-68)
//!
//! stub server 는 `fug_tools::mcp::testing::spawn_stub_pair()` 가 in-process
//! duplex pair 로 띄운다 — `McpServer::connect` 의 transport 변환 단계만 우회,
//! 이후 *serve_client + tools/list* 는 production 그대로 (FUG-62 정합).

use fug::app::shared::mcp::{register_mcp_server_tools, register_mcp_tools, shutdown_mcp_servers};
use fug_loop::chat::ChatToolRegistry;
use fug_tools::mcp::testing::spawn_stub_pair;
use fug_tools::mcp::{McpConfig, McpStdioConfig};

#[tokio::test]
async fn register_mcp_tools_with_empty_configs_returns_no_servers_no_warnings() {
    // Arrange
    let mut registry = ChatToolRegistry::new();

    // Act
    let (servers, warnings) = register_mcp_tools(&mut registry, Vec::new()).await;

    // Assert
    assert_eq!(0, servers.len());
    assert_eq!(0, warnings.len());
    assert!(registry.is_empty());
}

#[tokio::test]
async fn register_mcp_tools_with_invalid_commands_collects_warnings_and_returns_no_servers() {
    // Arrange — 2 server 모두 *실행 파일 부재* — stdio spawn 실패 path. real
    // OS spawn 으로 in-process 우회 0 (production 흐름 그대로).
    let mut registry = ChatToolRegistry::new();
    let configs = vec![
        (
            "broken-one".to_string(),
            McpConfig::Stdio(McpStdioConfig::new(
                "/nonexistent/fug-65-stub-binary-one",
            )),
        ),
        (
            "broken-two".to_string(),
            McpConfig::Stdio(McpStdioConfig::new(
                "/nonexistent/fug-65-stub-binary-two",
            )),
        ),
    ];

    // Act
    let (servers, warnings) = register_mcp_tools(&mut registry, configs).await;

    // Assert — 모두 실패 → server 0, warning 2 (각 server name 포함)
    assert_eq!(0, servers.len());
    assert_eq!(2, warnings.len());
    let joined = warnings.join("\n");
    assert!(joined.contains("broken-one"), "warning 에 broken-one: {joined}");
    assert!(joined.contains("broken-two"), "warning 에 broken-two: {joined}");
    assert!(joined.contains("spawn skip"), "spawn skip prefix: {joined}");
    assert!(registry.is_empty());
}

#[tokio::test]
async fn shutdown_mcp_servers_with_empty_vec_completes_silently() {
    // Act — empty path. panic / hang 부재가 invariant.
    shutdown_mcp_servers(Vec::new()).await;

    // Assert — 도달 자체가 PASS (panic 부재).
}

// ---- FUG-68 — stub server + register_mcp_server_tools 진입 자리 ----

#[tokio::test]
async fn register_mcp_server_tools_with_stub_registers_exported_tools() {
    // Arrange — in-process stub MCP server (echo + slow_echo 2 tool).
    let mut registry = ChatToolRegistry::new();
    let (server, _server_task) = spawn_stub_pair().await;

    // Act — production helper 진입 (register_mcp_tools 의 inner loop 자리).
    let warnings = register_mcp_server_tools(&mut registry, "stub", &server);

    // Assert — 2 tool 모두 정상 등록 + warning 0.
    assert_eq!(0, warnings.len(), "no warnings on success: {warnings:?}");
    assert!(registry.find("echo").is_some(), "echo registered");
    assert!(registry.find("slow_echo").is_some(), "slow_echo registered");
}

#[tokio::test]
async fn register_mcp_server_tools_duplicate_tool_name_collects_warning_per_duplicate() {
    // Arrange — 두 stub 가 *동일 tool name* (echo + slow_echo) export → 둘째
    // 등록 자리에서 모두 DuplicateName 충돌 (FUG-65 partial failure 정합).
    let mut registry = ChatToolRegistry::new();
    let (first, _first_task) = spawn_stub_pair().await;
    let (second, _second_task) = spawn_stub_pair().await;

    // Act — first 정상 등록 후 second 의 두 tool 모두 충돌.
    let first_warnings = register_mcp_server_tools(&mut registry, "first", &first);
    let second_warnings = register_mcp_server_tools(&mut registry, "second", &second);

    // Assert — first 는 warning 0, second 는 2 warning (echo + slow_echo).
    assert_eq!(0, first_warnings.len(), "first: no warnings");
    assert_eq!(2, second_warnings.len(), "second: 2 dup warnings");
    let joined = second_warnings.join("\n");
    assert!(joined.contains("second"), "warning 에 server name: {joined}");
    assert!(joined.contains("register skip"), "warning prefix: {joined}");
    // first 의 tool 은 registry 안 정합 유지 — duplicate 자리에서 *기존 정합 보존*.
    assert!(registry.find("echo").is_some(), "first's echo intact");
    assert!(registry.find("slow_echo").is_some(), "first's slow_echo intact");
}
