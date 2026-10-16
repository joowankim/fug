//! `.max_turns(N)` 의 e2e — kernel B8 (`check_should_stop`) 가 *turn 종료 시점*
//! 호출이라 *tool_call 시나리오* 로 turn 진행이 *계속될 수 있는* 상태에서 검증.
//!
//! - turn 1: tool_call → B5/B6 tool 실행 → B8 (count 1 < N → false) → next turn.
//! - turn 2: tool_call → B5/B6 tool 실행 → B8 (count N ≥ N → true) → `Stop::StopAfterTurn` Hard.
//!
//! η-2b: ChatHooks 의 `max_turns` field + `turn_count` AtomicU32 동작 검증.

use fug_loop::chat::testing::{llm_scripts, EchoTool, MockClock, MultiTurnMockLlm};
use fug_loop::chat::{ChatToolRegistry, IdleChat};
use fug_types::{NoCustom, Stop};

#[tokio::test]
async fn max_turns_stops_after_configured_limit() {
    // arrange — max_turns=2 + 3 tool_call turn 스크립트 (3rd turn 진입 직전 차단).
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
        .max_turns(2)
        .build()
        .await;

    // act
    let active = idle.start_with_text("hello").await;
    let (outcome, _idle) = active.outcome().await;

    // assert — turn 2 의 B8 가 should_stop true → Stop::StopAfterTurn (Hard).
    assert!(
        matches!(outcome.stop_reason, Stop::StopAfterTurn),
        "max_turns=2 → 2 turn 진행 후 Stop::StopAfterTurn 기대. got: {:?}",
        outcome.stop_reason,
    );
}

#[tokio::test]
async fn max_turns_unset_lets_run_complete_naturally() {
    // arrange — max_turns 미설정. tool_call 후 no_tool_call → NoToolCalls 자연 종료.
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
        .build()
        .await;

    // act
    let active = idle.start_with_text("hello").await;
    let (outcome, _idle) = active.outcome().await;

    // assert — max_turns None → behavior default (false) → NoToolCalls (turn 2 의
    // no_tool_call 응답이 자연 종료).
    assert!(
        matches!(outcome.stop_reason, Stop::NoToolCalls),
        "max_turns 미설정 → 자연 NoToolCalls. got: {:?}",
        outcome.stop_reason,
    );
}
