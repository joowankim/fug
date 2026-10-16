//! `QuitBehavior` + `QuitHandle` 의 e2e — slash command `/quit` 의 *flag-based*
//! 패턴.
//!
//! Application 측 `handle.request_quit()` 호출 → 다음 turn 종료 시점 kernel B8
//! (`check_should_stop`) 가 `should_stop=true` 관찰 → `Stop::StopAfterTurn`
//! (Hard) emit 자연 종료.
//!
//! η-2b max_turns.rs 와 *시나리오 shape 동일* — 차이는 stop trigger 의 *runtime
//! source* (flag flip vs build-time count).
//!
//! *turn boundary 보장* (I5 invariant — *진행 중 turn 안에서는 stop 안 함*) 의
//! 직접 검증은 kernel B8 의 책임. chat-loop 통합 테스트는 *flag → Stop::StopAfterTurn*
//! 매핑만 검증.

use fug_loop::chat::testing::{llm_scripts, EchoTool, MockClock, MultiTurnMockLlm};
use fug_loop::chat::{ChatToolRegistry, IdleChat, QuitBehavior};
use fug_types::{NoCustom, Stop};

#[tokio::test]
async fn request_quit_stops_after_current_turn() {
    // arrange — 3 tool_call turn 스크립트 (request_quit 미호출 시 max_turns
    // 부재 + 무한 tool_call 로 진행 계속). QuitBehavior 박음.
    let (behavior, handle) = QuitBehavior::new();
    let llm = MultiTurnMockLlm::new(vec![
        llm_scripts::tool_call_script(),
        llm_scripts::tool_call_script(),
        llm_scripts::tool_call_script(),
    ]);
    let mut tools = ChatToolRegistry::new();
    tools.register(EchoTool).expect("echo register succeeds");
    let idle: IdleChat<NoCustom> = IdleChat::builder()
        .llm(llm)
        .clock(MockClock)
        .tools(tools)
        .behavior(behavior)
        .build()
        .await;

    // act — start 직전 request_quit 호출 (Application 의 typical pattern:
    // 사용자가 /quit 입력 시 flag flip → 현재 진행 중 turn 끝나면 stop).
    // 본 테스트는 start 직전 호출이라 turn 1 의 B8 가 즉시 true 관찰.
    handle.request_quit();
    let active = idle.start_with_text("hello").await;
    let (outcome, _idle) = active.outcome().await;

    // assert — turn 1 의 B8 가 should_stop true → Stop::StopAfterTurn (Hard).
    assert!(
        matches!(outcome.stop_reason, Stop::StopAfterTurn),
        "request_quit → Stop::StopAfterTurn 기대. got: {:?}",
        outcome.stop_reason,
    );
}

/// *Negative control* — `QuitBehavior` 가 박혀 있어도 `request_quit` 미호출이면
/// kernel 의 자연 종료 (NoToolCalls) 흐름이 *우연히* 차단되지 않음을 검증.
#[tokio::test]
async fn unset_quit_lets_run_complete_naturally() {
    // arrange — QuitBehavior 박지만 request_quit 미호출. tool_call → no_tool_call
    // 자연 종료 (NoToolCalls).
    let (behavior, _handle) = QuitBehavior::new();
    let llm = MultiTurnMockLlm::new(vec![
        llm_scripts::tool_call_script(),
        llm_scripts::no_tool_call_script(),
    ]);
    let mut tools = ChatToolRegistry::new();
    tools.register(EchoTool).expect("echo register succeeds");
    let idle: IdleChat<NoCustom> = IdleChat::builder()
        .llm(llm)
        .clock(MockClock)
        .tools(tools)
        .behavior(behavior)
        .build()
        .await;

    // act
    let active = idle.start_with_text("hello").await;
    let (outcome, _idle) = active.outcome().await;

    // assert — request_quit 미호출 → behavior default false → NoToolCalls 자연 종료.
    assert!(
        matches!(outcome.stop_reason, Stop::NoToolCalls),
        "request_quit 미호출 → 자연 NoToolCalls. got: {:?}",
        outcome.stop_reason,
    );
}
