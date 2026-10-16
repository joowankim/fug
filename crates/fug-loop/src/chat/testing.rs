//! Test-only utilities — kernel mocks re-export + chat 친화 helper.
//!
//! production code 는 본 모듈에 의존하지 않는다 — 통합 테스트 (`tests/*.rs`) 와
//! 외부 사용자의 단위 테스트가 사용.

use std::time::Duration;

pub use fug_kernel::{
    AllowHooks, BlockBeforeToolHooks, CaptureHandler, EchoTool, EmptyLlm, HangingHooks, MockClock,
    MockLlm, MockTool, MultiTurnMockLlm, NoopHooks, StopAfterHooks,
};
pub use fug_kernel::testing::llm_scripts;

use fug_kernel::LlmStreamEvent;
use fug_types::{CustomMsg, LlmStopReason, MessageId};

use crate::chat::active::ActiveChat;
use crate::chat::idle::IdleChat;

/// 단일 텍스트 응답을 반환하는 `MockLlm` 생성자 — chat 친화 alias.
///
/// 시퀀스: `MessageStart → Chunk { delta: text } → Done { EndTurn }`.
///
/// # 예시
///
/// ```
/// use fug_loop::chat::testing::single_reply;
/// let _llm = single_reply("hello!");
/// ```
pub fn single_reply(text: impl Into<String>) -> MockLlm {
    MockLlm::scripted(vec![
        Ok(LlmStreamEvent::MessageStart {
            id: MessageId("m_1".into()),
        }),
        Ok(LlmStreamEvent::Chunk {
            delta: text.into(),
        }),
        Ok(LlmStreamEvent::Done {
            stop_reason: LlmStopReason::EndTurn,
            usage: None,
        }),
    ])
}

/// turn 1 tool call (`echo` 도구 호출) + turn 2 final text — tool_use 시나리오용
/// `MultiTurnMockLlm`. `EchoTool` 등록한 `ChatToolRegistry` 와 짝으로 사용.
pub fn tool_call_then_reply() -> MultiTurnMockLlm {
    MultiTurnMockLlm::new(vec![
        llm_scripts::tool_call_script(),
        llm_scripts::no_tool_call_script(),
    ])
}

/// turn 별 단일 텍스트 응답을 반환하는 `MultiTurnMockLlm` — multi-turn 시나리오용.
pub fn multi_turn_replies<I, S>(replies: I) -> MultiTurnMockLlm
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let scripts = replies
        .into_iter()
        .enumerate()
        .map(|(i, text)| {
            vec![
                Ok(LlmStreamEvent::MessageStart {
                    id: MessageId(format!("m_{i}")),
                }),
                Ok(LlmStreamEvent::Chunk {
                    delta: text.into(),
                }),
                Ok(LlmStreamEvent::Done {
                    stop_reason: LlmStopReason::EndTurn,
                    usage: None,
                }),
            ]
        })
        .collect();
    MultiTurnMockLlm::new(scripts)
}

/// `ActiveChat::events()` stream 을 background task 로 drain 하고 outcome 대기
/// 후 `IdleChat` 반환 — η-2c 진입 시점 통합 테스트의 공통 patten.
///
/// 2 초 timeout 안에 stream 종료 안 되면 silent 진행 (테스트 framework 가 외부
/// timeout 으로 처리).
pub async fn drain_events_until_outcome<C: CustomMsg>(active: ActiveChat<C>) -> IdleChat<C> {
    use futures::StreamExt;
    let events_handle = {
        let stream = active.events();
        tokio::spawn(async move {
            futures::pin_mut!(stream);
            while stream.next().await.is_some() {}
        })
    };
    let (_outcome, idle) = active.outcome().await;
    let _ = tokio::time::timeout(Duration::from_secs(2), events_handle).await;
    idle
}

// `CaptureHandler` 는 fug-kernel testing 으로 흡수 (θ-2a, FUG-34) — 본 crate
// 의 외부 import path 보존 위해 위 `pub use fug_kernel::CaptureHandler;` 로
// re-export.
