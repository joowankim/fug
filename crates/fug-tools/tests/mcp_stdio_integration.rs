//! MCP stdio transport 통합 test (FUG-62, FUG-68 fixture pub 이전 후).
//!
//! `TokioChildProcess` 자체의 child spawn path 는 실제 binary fixture 가 필요해
//! 별 e2e 로 미루고, 본 test 는 *protocol 회귀* 만 검증한다. fixture
//! ([`McpStubServer`] + [`spawn_stub_pair`]) 는 FUG-68 에서 `fug-tools::mcp::testing`
//! 으로 pub 노출 — chat-cli / task-cli 통합 test 도 동일 fixture 진입 자리.

use fug_kernel::ErasedTool;
use fug_tools::mcp::testing::spawn_stub_pair;
use fug_types::CancelSafety;
use serde_json::json;

#[tokio::test]
async fn stdio_server_connect_lists_echo_and_slow_echo_tools() {
    // Arrange + Act
    let (server, _server_task) = spawn_stub_pair().await;

    // Assert
    let tools = server.tools();
    assert_eq!(2, tools.len(), "stub 은 echo + slow_echo 2 tool export");
    assert_eq!("echo", tools[0].name());
    let schema = tools[0].schema();
    assert_eq!("echo", schema.name);
    assert_eq!("echo input text back to caller", schema.description);
    assert_eq!(CancelSafety::Unsafe, tools[0].cancel_safety());
    assert_eq!("slow_echo", tools[1].name());
}

#[tokio::test]
async fn stdio_server_tool_validate_args_empty_string_returns_empty_object() {
    use serde_json::Value;

    // Arrange
    let (server, _server_task) = spawn_stub_pair().await;
    let tool = server.tools().into_iter().next().expect("echo tool");

    // Act
    let value = tool.validate_args("").expect("empty string → default empty object");

    // Assert
    assert_eq!(Value::Object(serde_json::Map::new()), value);
}

#[tokio::test]
async fn stdio_server_tool_validate_args_invalid_json_returns_invalid_args_error() {
    use fug_types::ToolError;

    // Arrange
    let (server, _server_task) = spawn_stub_pair().await;
    let tool = server.tools().into_iter().next().expect("echo tool");

    // Act
    let err = tool
        .validate_args("not json")
        .expect_err("invalid JSON → InvalidArgs");

    // Assert
    assert!(matches!(err, ToolError::InvalidArgs { ref msg } if msg.contains("echo")));
}

#[tokio::test]
async fn stdio_server_tool_call_non_object_args_returns_invalid_args_error() {
    use fug_kernel::ToolExecCtx;
    use fug_types::{ToolCallId, ToolError};
    use tokio_util::sync::CancellationToken;

    // Arrange
    let (server, _server_task) = spawn_stub_pair().await;
    let tool = server.tools().into_iter().next().expect("echo tool");
    let cancel = CancellationToken::new();
    let id = ToolCallId("non_obj".into());
    let ctx = ToolExecCtx::new(&cancel, &id);

    // Act — args 가 object 가 아닌 string Value.
    let err = tool
        .execute_erased_value(json!("string-not-object"), &ctx)
        .await
        .expect_err("non-object args → InvalidArgs");

    // Assert
    assert!(matches!(err, ToolError::InvalidArgs { ref msg } if msg.contains("object")));
}

#[tokio::test]
async fn stdio_connect_with_nonexistent_command_returns_connect_error() {
    use fug_tools::mcp::{McpConfig, McpError, McpServer, McpStdioConfig};

    // Arrange — production code path 의 `McpConfig::Stdio` arm + `transport::
    // connect_stdio` 회귀 (in-process duplex 가 이 path 를 우회해 미커버).
    let config = McpConfig::Stdio(McpStdioConfig::new(
        "/nonexistent/fug-stdio-stub-binary",
    ));

    // Act
    let Err(err) = McpServer::connect(config).await else {
        panic!("실행 파일 부재 → spawn 실패 기대");
    };

    // Assert
    assert!(
        matches!(err, McpError::Connect(ref msg) if msg.contains("stdio spawn")),
        "expected Connect with 'stdio spawn', got {err:?}"
    );
}

#[tokio::test]
async fn stdio_server_tool_call_cancel_race_returns_cancelled() {
    use fug_kernel::ToolExecCtx;
    use fug_types::{ToolCallId, ToolError};
    use tokio_util::sync::CancellationToken;

    // Arrange — slow_echo (5s sleep) 호출 후 cancel → tokio::select! 가 cancel arm
    // 으로 갈라져야 한다.
    let (server, _server_task) = spawn_stub_pair().await;
    let slow = server
        .tools()
        .into_iter()
        .find(|t| t.name() == "slow_echo")
        .expect("slow_echo tool");
    let cancel = CancellationToken::new();
    let cancel_inner = cancel.clone();

    // Act — call 을 spawn 한 뒤 100ms 후 cancel.
    let call_task = tokio::spawn(async move {
        let id = ToolCallId("slow".into());
        let ctx = ToolExecCtx::new(&cancel_inner, &id);
        slow.execute_erased_value(json!({ "text": "wait" }), &ctx)
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    cancel.cancel();

    // Assert — 1초 안에 Cancelled 반환 (5s sleep 기다리지 않음).
    let result = tokio::time::timeout(std::time::Duration::from_secs(1), call_task)
        .await
        .expect("cancel arm 이 1s 안에 발화")
        .expect("join");

    assert!(
        matches!(result, Err(ToolError::Cancelled)),
        "cancel race → Cancelled, got {:?}",
        result
    );
}

#[tokio::test]
async fn stdio_server_tool_call_returns_echo_result() {
    use fug_kernel::ToolExecCtx;
    use fug_types::ToolCallId;
    use tokio_util::sync::CancellationToken;

    // Arrange
    let (server, _server_task) = spawn_stub_pair().await;
    let tool = server.tools().into_iter().next().expect("echo tool");
    let cancel = CancellationToken::new();
    let id = ToolCallId("call_echo".into());
    let ctx = ToolExecCtx::new(&cancel, &id);

    // Act
    let args = json!({ "text": "hi" });
    let result = tool
        .execute_erased_value(args, &ctx)
        .await
        .expect("echo 호출 성공");

    // Assert
    assert_eq!(serde_json::Value::String("hi".into()), result);
}

#[tokio::test]
async fn stdio_server_tool_call_error_maps_to_tool_error() {
    use fug_kernel::ToolExecCtx;
    use fug_types::ToolCallId;
    use tokio_util::sync::CancellationToken;

    // Arrange — unknown tool name. stub 의 call_tool fallback 이 is_error=true.
    let (server, _server_task) = spawn_stub_pair().await;
    let echo = server.tools().into_iter().next().expect("echo tool");

    // 의도적으로 unknown name 으로 호출하려면 별도의 McpTool 인스턴스가 필요하다.
    // 본 stub 의 call_tool 은 name match → unknown 시 is_error=true 응답하므로
    // peer 를 그대로 빌려 새 McpTool 을 만든다.
    use fug_tools::mcp::McpTool;
    use rmcp::model::Tool as RmcpTool;
    use std::borrow::Cow;
    use std::sync::Arc as StdArc;
    let schema_obj = serde_json::json!({"type": "object"});
    let mut raw = RmcpTool::default();
    raw.name = Cow::Borrowed("nonexistent");
    raw.input_schema = StdArc::new(schema_obj.as_object().cloned().unwrap());
    drop(echo); // peer 는 server.peer() 에서 다시 얻는다.
    let unknown = McpTool::from_rmcp(server.peer().clone(), &raw);

    let cancel = CancellationToken::new();
    let id = ToolCallId("call_unknown".into());
    let ctx = ToolExecCtx::new(&cancel, &id);

    // Act
    let err = unknown
        .execute_erased_value(json!({}), &ctx)
        .await
        .expect_err("unknown tool → is_error=true 매핑");

    // Assert
    use fug_types::ToolError;
    assert!(matches!(err, ToolError::Execution { ref msg } if msg.contains("nonexistent")));
}

#[tokio::test]
async fn stdio_server_shutdown_cancels_running_service() {
    // Arrange
    let (server, server_task) = spawn_stub_pair().await;

    // Act
    server.shutdown().await.expect("graceful shutdown");

    // Assert — server task 도 종료된다 (transport 닫힘).
    let join = tokio::time::timeout(std::time::Duration::from_secs(2), server_task).await;
    assert!(join.is_ok(), "stub server task 가 timeout 안에 종료");
}
