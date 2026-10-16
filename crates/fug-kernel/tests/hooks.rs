//! Hook 결정점 (B6 before_tool / B8 should_stop) 의 *통합 경로* 회귀.
//!
//! 시나리오 ID 표:
//! - **#13** `hooks_before_tool_timeout_falls_back_to_default_decision_and_run_continues`
//!   — B6 hook timeout → default None 적용 → tool 정상 실행 (Stop variant 없음,
//!   liveness 회귀).
//! - **#14** `hooks_should_stop_returns_hard_stop_after_turn` — B8 hook true →
//!   `Stop::StopAfterTurn` (Hard) 발사.
//!
//! design ref: `docs/concept/01-invariants.md § I6 (errors-as-data)` +
//! `docs/concept/04-stages.md § B6/B8` + `docs/concept/06-defensive-design.md § 추가 항목 8`.

use fug_kernel::testing::llm_scripts::{no_tool_call_script, tool_call_script, user_msg};
use fug_kernel::{
    run_a_pipeline, EchoTool, HangingHooks, KernelCommand, MockLlm, MultiTurnMockLlm, RunState,
    StageHarness, StopAfterHooks,
};
use fug_types::{AgentMessage, NoCustom, Stop};

#[tokio::test(start_paused = true)]
async fn hooks_before_tool_timeout_falls_back_to_default_decision_and_run_continues() {
    // arrange — HangingHooks 의 before_tool 가 1 년 sleep. start_paused 의
    // auto-advance 가 hook_deadline (5s default) 만큼 가상 시간 진행 → C3 의
    // tokio::time::timeout 가 Err → unwrap_or_default = None → tool 정상 실행.
    let llm = MultiTurnMockLlm::new(vec![tool_call_script(), no_tool_call_script()]);
    let (mut harness, _events_rx, _commits_rx) =
        StageHarness::with_hooks_and_llm(HangingHooks, llm);
    harness.tools.register(EchoTool);
    let mut state: RunState<NoCustom> = RunState::new();
    let ctx = harness.ctx();

    // act — Start. turn 1: tool call → C3 hook hang → deadline → default None →
    // tool executes → B6 commit. turn 2: no tool → Stop::NoToolCalls.
    let outcome = run_a_pipeline(
        &mut state,
        &ctx,
        KernelCommand::Start {
            prompts: vec![user_msg("hi")],
        },
    )
    .await;

    // assert — outcome 도착 (liveness: hook hang 이 run 막지 못함).
    assert!(matches!(outcome.stop_reason, Stop::NoToolCalls));
    // tool 정상 실행 회귀 — toolResult 메시지 transcript 에 등장.
    let has_tool_result = outcome
        .final_messages
        .iter()
        .any(|c| matches!(c.get(), AgentMessage::ToolResult(_)));
    assert!(
        has_tool_result,
        "before_tool timeout → default None 적용 후 tool 실행 회귀 부재. final_messages: {:?}",
        outcome
            .final_messages
            .iter()
            .map(|c| c.get())
            .collect::<Vec<_>>()
    );
    // 2 turn 진행 회귀.
    assert_eq!(2, state.turn_idx);
}

#[tokio::test]
async fn hooks_should_stop_returns_hard_stop_after_turn() {
    // arrange — StopAfterHooks.should_stop = true 항상. tool_call_script 1 turn —
    // B5/B6 tool happy path 통과 후 B8 가 true → Stop::StopAfterTurn (Hard).
    let llm = MockLlm::scripted(tool_call_script());
    let (mut harness, _events_rx, _commits_rx) =
        StageHarness::with_hooks_and_llm(StopAfterHooks, llm);
    harness.tools.register(EchoTool);
    let mut state: RunState<NoCustom> = RunState::new();
    let ctx = harness.ctx();

    // act — Start. turn 1 happy 진행 → B8 → Hard. A3 Hard → A4 직행.
    let outcome = run_a_pipeline(
        &mut state,
        &ctx,
        KernelCommand::Start {
            prompts: vec![user_msg("hi")],
        },
    )
    .await;

    // assert — Stop::StopAfterTurn (Hard). turn_idx 1 (1 turn 만 진행 후 종료).
    assert!(matches!(outcome.stop_reason, Stop::StopAfterTurn));
    assert!(outcome.stop_reason.is_hard());
    assert_eq!(1, state.turn_idx);
    // turn 1 의 tool 까지 실행됨 — should_stop 은 *B8 (turn 끝)* 에서 평가되므로
    // tool 결과는 transcript 에 commit 됨.
    let has_tool_result = outcome
        .final_messages
        .iter()
        .any(|c| matches!(c.get(), AgentMessage::ToolResult(_)));
    assert!(has_tool_result, "B8 는 B5/B6 후 평가 — tool 결과는 보존");
}
