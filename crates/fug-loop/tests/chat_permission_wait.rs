//! 권한 질문에 답이 늦을 때의 chat loop e2e.
//!
//! - 기본 설정: `permission_deadline` 이 지나면 도구를 막는다.
//! - `permission_deadline = None`: 답이 올 때까지 기다리고 그 답을 따른다.

use std::time::Duration;

use async_trait::async_trait;

use fug_kernel::{HookCtx, KernelConfig, ToolCallView};
use fug_loop::chat::testing::{tool_call_then_reply, EchoTool, MockClock};
use fug_loop::chat::{ChatBehavior, ChatToolRegistry, IdleChat};
use fug_types::{AgentMessage, BlockReason, NoCustom, ToolResult};

/// 한 시간 뒤에 허용하는 사용자.
struct AllowsAfterAnHour;

#[async_trait]
impl ChatBehavior<NoCustom> for AllowsAfterAnHour {
    async fn before_tool(
        &self,
        _call: &ToolCallView<'_>,
        _ctx: &HookCtx<'_>,
    ) -> Option<BlockReason> {
        tokio::time::sleep(Duration::from_secs(3600)).await;
        None
    }
}

/// 도구 호출 1회짜리 대화를 돌려 도구 결과와 걸린 (가상) 시간을 돌려준다.
async fn run_with(config: KernelConfig) -> (ToolResult<String>, Duration) {
    let mut tools = ChatToolRegistry::new();
    tools.register(EchoTool).expect("echo register succeeds");
    let idle: IdleChat<NoCustom> = IdleChat::builder()
        .llm(tool_call_then_reply())
        .clock(MockClock)
        .tools(tools)
        .config(config)
        .behavior(AllowsAfterAnHour)
        .build()
        .await;

    let started = tokio::time::Instant::now();
    let (outcome, _idle) = idle.start_with_text("call echo").await.outcome().await;
    let result = outcome
        .final_messages
        .iter()
        .find_map(|m| match m.get() {
            AgentMessage::ToolResult(r) => Some(r.clone()),
            _ => None,
        })
        .expect("tool result is committed");
    (result, started.elapsed())
}

#[tokio::test(start_paused = true)]
async fn unanswered_permission_blocks_tool_by_default() {
    // act
    let (result, elapsed) = run_with(KernelConfig::new()).await;

    // assert
    assert!(result.is_error);
    assert!(result.details.contains("permission_timeout"));
    assert!(elapsed < Duration::from_secs(60));
}

#[tokio::test(start_paused = true)]
async fn permission_without_deadline_waits_for_the_answer() {
    // arrange
    let mut config = KernelConfig::new();
    config.permission_deadline = None;

    // act
    let (result, elapsed) = run_with(config).await;

    // assert
    assert!(!result.is_error);
    assert!(elapsed >= Duration::from_secs(3600));
}
