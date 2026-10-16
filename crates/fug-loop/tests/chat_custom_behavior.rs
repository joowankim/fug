//! 사용자 정의 `ChatBehavior` 의 e2e — `.behavior(DenyAllTools)` 가 `before_tool`
//! → `Some(BlockReason::UserDenied)` 반환. kernel C3 (`before_hook`) 가 그것을
//! `ToolError::Blocked` 로 매핑 → `ToolEnd { outcome: Err { summary } }` 이벤트
//! 발화 (FUG-91) + transcript 의 `AgentMessage::ToolResult` 에 blocked details 박힘.
//!
//! η-2b: `ChatBehavior` sub-trait + `IdleChatBuilder::behavior` typestate 전이
//! 의 *실 호출 흐름* 검증 — 사용자 정의 hook 가 kernel pipeline 안에서 호출됨.

use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;

use fug_loop::chat::testing::{tool_call_then_reply, EchoTool, MockClock};
use fug_loop::chat::{ChatBehavior, ChatEvent, ChatToolRegistry, IdleChat};
use fug_kernel::{HookCtx, ToolCallView};
use fug_types::{BlockReason, NoCustom, Stop};

struct DenyAllTools;

#[async_trait]
impl ChatBehavior<NoCustom> for DenyAllTools {
    async fn before_tool(
        &self,
        _call: &ToolCallView<'_>,
        _ctx: &HookCtx<'_>,
    ) -> Option<BlockReason> {
        Some(BlockReason::UserDenied)
    }
}

#[tokio::test]
async fn custom_behavior_before_tool_blocks_with_user_denied() {
    // arrange — EchoTool 등록 + DenyAllTools behavior + 2-turn tool LLM (turn 1
    // toolCall, turn 2 noToolCall final).
    let mut tools = ChatToolRegistry::new();
    tools.register(EchoTool).expect("echo register succeeds");
    let idle: IdleChat<NoCustom> = IdleChat::builder()
        .llm(tool_call_then_reply())
        .clock(MockClock)
        .tools(tools)
        .behavior(DenyAllTools)
        .build()
        .await;

    // act — events 수집 + outcome.
    let active = idle.start_with_text("call echo").await;
    let events_handle = {
        let stream = active.events();
        tokio::spawn(async move {
            futures::pin_mut!(stream);
            let mut collected = Vec::new();
            while let Some(ev) = stream.next().await {
                collected.push(ev);
            }
            collected
        })
    };
    let (_outcome, _idle) = active.outcome().await;
    let events = tokio::time::timeout(Duration::from_secs(2), events_handle)
        .await
        .expect("events stream completes within timeout")
        .expect("events task joined");

    // assert — `ToolEnd { outcome: Err { .. } }` 이벤트 — DenyAllTools 의
    // before_tool 결과로 kernel C3 가 `ToolError::Blocked` 매핑 → finalize 시
    // ToolResult { is_error: true } → ToolOutcome::Err 발화 (FUG-91).
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ChatEvent::ToolEnd { outcome, .. } if outcome.is_err())),
        "DenyAllTools.before_tool → ToolEnd(outcome=Err) 발화 기대. events: {:?}",
        events,
    );
    // assert — ToolStart 가 *발화 자체는 됨* (C3 가 호출 시작 후 hook 검사 → block).
    // η-1 의 tool_use.rs 패턴과 동등하나 결과만 다름.
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ChatEvent::ToolStart { name, .. } if name == "echo")),
        "DenyAllTools 여도 ToolStart 는 발화. events: {:?}",
        events,
    );
    // assert — FUG-91 — 마지막은 RunEnded (turn 2 이후 자연 종료, NoToolCalls).
    assert_eq!(
        Some(&ChatEvent::RunEnded {
            stop: Stop::NoToolCalls
        }),
        events.last()
    );
}
