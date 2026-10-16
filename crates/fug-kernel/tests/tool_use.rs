//! Tool 실행 경로 (B5 tool_batch / Sequential vs Parallel / B6 hook block) 의
//! *통합 경로* 회귀.
//!
//! 시나리오 ID 표:
//! - **#2** `tool_use_single_call_returns_to_no_tool_outcome` — 1 turn tool +
//!   1 turn no-tool → Soft NoToolCalls. transcript 4 메시지.
//! - **#3** `tool_use_parallel_ordering_preserves_source_order` — Parallel
//!   mode + 2 tool call → commit source 순서 (c_a → c_b) 보존.
//! - **#4** `tool_use_sequential_default_preserves_source_order` — Sequential
//!   default + 2 tool call → 동일 source 순서 보존 (default 회귀).
//! - **#5** `tool_use_hook_blocks_tool_yields_error_result_and_continues` —
//!   BlockBeforeToolHooks 가 turn 1 의 tool 차단 → `ToolResult { is_error: true
//!   }` commit + turn 2 진입 + Soft NoToolCalls. run 계속 (Block 은 종료 아님).
//!
//! design ref: `docs/concept/04-stages.md § B5 tool_batch + B6 commit + C3
//! before_hook` + `docs/concept/01-invariants.md § I4 batch ordering + I9
//! validated execution`.

use fug_kernel::testing::llm_scripts::{
    no_tool_call_script, parallel_tool_call_script, tool_call_script, user_msg,
};
use fug_kernel::{
    run_a_pipeline, AllowHooks, BlockBeforeToolHooks, EchoTool, KernelCommand, MultiTurnMockLlm,
    RunState, StageHarness, ToolExecutionMode,
};
use fug_types::{AgentMessage, NoCustom, Stop, ToolCallId};

#[tokio::test]
async fn tool_use_single_call_returns_to_no_tool_outcome() {
    // arrange — turn 1: tool_call_script (echo). turn 2: no_tool_call_script.
    // EchoTool 등록 → C5 가 인자 그대로 반환.
    let llm = MultiTurnMockLlm::new(vec![tool_call_script(), no_tool_call_script()]);
    let (mut harness, _events_rx, _commits_rx) = StageHarness::with_hooks_and_llm(AllowHooks, llm);
    harness.tools.register(EchoTool);
    let mut state: RunState<NoCustom> = RunState::new();
    let ctx = harness.ctx();

    // act
    let outcome = run_a_pipeline(
        &mut state,
        &ctx,
        KernelCommand::Start {
            prompts: vec![user_msg("hi")],
        },
    )
    .await;

    // assert — Soft NoToolCalls + 2 turn + transcript 4 메시지 (user, asst_tool,
    // toolResult, asst_text).
    assert!(matches!(outcome.stop_reason, Stop::NoToolCalls));
    assert_eq!(2, state.turn_idx);
    assert_eq!(4, outcome.final_messages.len());
    assert!(matches!(
        outcome.final_messages[0].get(),
        AgentMessage::User(text) if text == "hi"
    ));
    assert!(matches!(
        outcome.final_messages[1].get(),
        AgentMessage::Assistant(_)
    ));
    assert!(matches!(
        outcome.final_messages[2].get(),
        AgentMessage::ToolResult(_)
    ));
    assert!(matches!(
        outcome.final_messages[3].get(),
        AgentMessage::Assistant(_)
    ));
}

#[tokio::test]
async fn tool_use_parallel_ordering_preserves_source_order() {
    // arrange — Parallel mode (KernelConfig.default_tool_execution 직접 변경)
    // + parallel_tool_call_script (2 tool call: c_a, c_b) + no_tool_call_script
    // (turn 2). I4: parallel mode 도 *commit source 순서* 보존 (tool_end 완료
    // 순서는 다를 수 있음).
    let llm = MultiTurnMockLlm::new(vec![parallel_tool_call_script(), no_tool_call_script()]);
    let (mut harness, _events_rx, _commits_rx) = StageHarness::with_hooks_and_llm(AllowHooks, llm);
    harness.tools.register(EchoTool);
    harness.config.default_tool_execution = ToolExecutionMode::Parallel;
    let mut state: RunState<NoCustom> = RunState::new();
    let ctx = harness.ctx();

    // act
    let outcome = run_a_pipeline(
        &mut state,
        &ctx,
        KernelCommand::Start {
            prompts: vec![user_msg("hi")],
        },
    )
    .await;

    // assert — Soft NoToolCalls + transcript 의 *ToolResult call_id 순서* = c_a → c_b.
    assert!(matches!(outcome.stop_reason, Stop::NoToolCalls));
    let tool_result_ids: Vec<&ToolCallId> = outcome
        .final_messages
        .iter()
        .filter_map(|c| match c.get() {
            AgentMessage::ToolResult(r) => Some(&r.call_id),
            _ => None,
        })
        .collect();
    assert_eq!(2, tool_result_ids.len(), "2 tool result 필요");
    assert_eq!(&ToolCallId("c_a".into()), tool_result_ids[0]);
    assert_eq!(&ToolCallId("c_b".into()), tool_result_ids[1]);
}

#[tokio::test]
async fn tool_use_sequential_default_preserves_source_order() {
    // arrange — config 미변경. `KernelConfig::new()` 가 default_tool_execution =
    // Sequential 보장 (config.rs 단위 테스트 회귀). 동일 parallel_tool_call_script
    // + EchoTool. *default 회귀*.
    let llm = MultiTurnMockLlm::new(vec![parallel_tool_call_script(), no_tool_call_script()]);
    let (mut harness, _events_rx, _commits_rx) = StageHarness::with_hooks_and_llm(AllowHooks, llm);
    harness.tools.register(EchoTool);
    let mut state: RunState<NoCustom> = RunState::new();
    let ctx = harness.ctx();

    // act
    let outcome = run_a_pipeline(
        &mut state,
        &ctx,
        KernelCommand::Start {
            prompts: vec![user_msg("hi")],
        },
    )
    .await;

    // assert — Sequential 도 source 순서 보존 (완료 순서 = source 순서).
    assert!(matches!(outcome.stop_reason, Stop::NoToolCalls));
    let tool_result_ids: Vec<&ToolCallId> = outcome
        .final_messages
        .iter()
        .filter_map(|c| match c.get() {
            AgentMessage::ToolResult(r) => Some(&r.call_id),
            _ => None,
        })
        .collect();
    assert_eq!(2, tool_result_ids.len());
    assert_eq!(&ToolCallId("c_a".into()), tool_result_ids[0]);
    assert_eq!(&ToolCallId("c_b".into()), tool_result_ids[1]);
}

#[tokio::test]
async fn tool_use_hook_blocks_tool_yields_error_result_and_continues() {
    // arrange — BlockBeforeToolHooks 가 모든 before_tool 에 Some(UserDenied) 반환
    // → C3 가 ToolError::Blocked → C5 finalize 가 ToolResult { is_error: true }
    // commit. run 자체는 *계속* — turn 2 의 no_tool_call_script → Soft NoToolCalls.
    let llm = MultiTurnMockLlm::new(vec![tool_call_script(), no_tool_call_script()]);
    let (mut harness, _events_rx, _commits_rx) =
        StageHarness::with_hooks_and_llm(BlockBeforeToolHooks, llm);
    harness.tools.register(EchoTool);
    let mut state: RunState<NoCustom> = RunState::new();
    let ctx = harness.ctx();

    // act
    let outcome = run_a_pipeline(
        &mut state,
        &ctx,
        KernelCommand::Start {
            prompts: vec![user_msg("hi")],
        },
    )
    .await;

    // assert — Soft NoToolCalls + 2 turn + toolResult.is_error = true.
    assert!(matches!(outcome.stop_reason, Stop::NoToolCalls));
    assert_eq!(2, state.turn_idx);
    let blocked_result = outcome
        .final_messages
        .iter()
        .find_map(|c| match c.get() {
            AgentMessage::ToolResult(r) => Some(r),
            _ => None,
        })
        .expect("toolResult must exist after hook block (errors-as-data)");
    assert!(
        blocked_result.is_error,
        "BlockBeforeToolHooks 는 is_error=true 결과 commit 강제. details: {}",
        blocked_result.details
    );
}
