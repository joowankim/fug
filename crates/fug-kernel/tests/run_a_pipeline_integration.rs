//! `run_a_pipeline` 통합 회귀 — A1 → loop(A2 + A3 inline) → A4 의 3-way 분기.
//!
//! design ref: `docs/concept/04-stages.md § "Stop 분기 (A3)"`.

use fug_kernel::testing::llm_scripts::{no_tool_call_script, tool_call_script, user_msg};
use fug_kernel::{
    run_a_pipeline, AllowHooks, EchoTool, KernelCommand, MockLlm, MultiTurnMockLlm, NoopHooks,
    RunState, StageHarness, StopAfterHooks,
};
use fug_types::{AgentMessage, Committed, NoCustom, Stop};

/// ζ-5d: `state.follow_up_queue` 가 `Arc<Mutex<VecDeque>>` 라 lock 경유 필요 —
/// 테스트 boilerplate 추출.
fn push_follow_up(state: &RunState<NoCustom>, msg: Committed<AgentMessage<NoCustom>>) {
    state
        .follow_up_queue
        .lock()
        .expect("follow_up_queue mutex poisoned")
        .push_back(msg);
}

fn follow_up_len(state: &RunState<NoCustom>) -> usize {
    state
        .follow_up_queue
        .lock()
        .expect("follow_up_queue mutex poisoned")
        .len()
}

fn follow_up_is_empty(state: &RunState<NoCustom>) -> bool {
    state
        .follow_up_queue
        .lock()
        .expect("follow_up_queue mutex poisoned")
        .is_empty()
}

#[tokio::test]
async fn pipeline_a1_invalid_resume_short_circuits_to_a4() {
    // A1 Resume + 빈 transcript → InvalidResume → A4 직행. A2 미진입.
    let (harness, _events_rx, _commits_rx) = StageHarness::new();
    let mut state: RunState<NoCustom> = RunState::new();
    let ctx = harness.ctx();

    let outcome = run_a_pipeline(&mut state, &ctx, KernelCommand::Resume).await;

    assert!(matches!(outcome.stop_reason, Stop::InvalidResume));
    assert!(outcome.final_messages.is_empty());
    // A2 미진입 회귀 — turn_idx 0.
    assert_eq!(0, state.turn_idx);
}

#[tokio::test]
async fn pipeline_hard_stop_skips_follow_up_queue() {
    // A3: Hard stop (StopAfterTurn) → follow_up_queue 무시, A4 직행.
    let llm = MockLlm::scripted(tool_call_script());
    let (mut harness, _events_rx, _commits_rx) =
        StageHarness::with_hooks_and_llm(StopAfterHooks, llm);
    harness.tools.register(EchoTool);
    let mut state: RunState<NoCustom> = RunState::new();
    // follow_up_queue 에 미리 메시지 — A3 Hard 시 무시되어야 함.
    push_follow_up(&state, user_msg("queued"));
    let ctx = harness.ctx();

    let outcome = run_a_pipeline(
        &mut state,
        &ctx,
        KernelCommand::Start {
            prompts: vec![user_msg("hi")],
        },
    )
    .await;

    assert!(matches!(outcome.stop_reason, Stop::StopAfterTurn));
    // follow_up_queue 잔여 메시지 — Hard stop 이라 A3 가 소비 안 함.
    assert_eq!(1, follow_up_len(&state));
    // turn_idx 1 — happy turn 후 B8 가 단락.
    assert_eq!(1, state.turn_idx);
}

#[tokio::test]
async fn pipeline_soft_stop_with_empty_queue_finalizes() {
    // A3: Soft stop (NoToolCalls) + 빈 follow_up_queue → A4 직행.
    let llm = MockLlm::scripted(no_tool_call_script());
    let (harness, _events_rx, _commits_rx) = StageHarness::with_hooks_and_llm(AllowHooks, llm);
    let mut state: RunState<NoCustom> = RunState::new();
    let ctx = harness.ctx();

    let outcome = run_a_pipeline(
        &mut state,
        &ctx,
        KernelCommand::Start {
            prompts: vec![user_msg("hi")],
        },
    )
    .await;

    assert!(matches!(outcome.stop_reason, Stop::NoToolCalls));
    assert_eq!(1, state.turn_idx);
    assert!(follow_up_is_empty(&state));
}

#[tokio::test]
async fn pipeline_soft_stop_with_follow_up_queue_reenters_a2() {
    // A3: Soft stop + follow_up_queue=[msg] → pop_front + pending.push → A2 재진입.
    // 2 turn 모두 NoToolCalls (Soft) — 두 번째 turn 후 queue 비었음 → 종료.
    let llm = MultiTurnMockLlm::new(vec![no_tool_call_script(), no_tool_call_script()]);
    let (harness, _events_rx, _commits_rx) = StageHarness::with_hooks_and_llm(AllowHooks, llm);
    let mut state: RunState<NoCustom> = RunState::new();
    push_follow_up(&state, user_msg("queued"));
    let ctx = harness.ctx();

    let outcome = run_a_pipeline(
        &mut state,
        &ctx,
        KernelCommand::Start {
            prompts: vec![user_msg("hi")],
        },
    )
    .await;

    assert!(matches!(outcome.stop_reason, Stop::NoToolCalls));
    // 재진입 회귀 — turn_idx 2 (A2 가 두 번 진행).
    assert_eq!(2, state.turn_idx);
    // follow_up_queue 소진.
    assert!(follow_up_is_empty(&state));
}

#[tokio::test]
async fn pipeline_soft_stop_followed_by_hard_stop_finalizes_with_hard() {
    // Soft → 재진입 → Hard → break. outcome.stop_reason = Hard.
    // turn 1: no toolCall (Soft NoToolCalls). turn 2: toolCall + should_stop=true
    // (Hard StopAfterTurn). StopAfterHooks 의 should_stop 은 turn 1 에서 *호출 안 됨*
    // (B4 NoToolCalls 가 B8 전에 단락).
    let llm = MultiTurnMockLlm::new(vec![no_tool_call_script(), tool_call_script()]);
    let (mut harness, _events_rx, _commits_rx) =
        StageHarness::with_hooks_and_llm(StopAfterHooks, llm);
    harness.tools.register(EchoTool);
    let mut state: RunState<NoCustom> = RunState::new();
    push_follow_up(&state, user_msg("queued"));
    let ctx = harness.ctx();

    let outcome = run_a_pipeline(
        &mut state,
        &ctx,
        KernelCommand::Start {
            prompts: vec![user_msg("hi")],
        },
    )
    .await;

    assert!(matches!(outcome.stop_reason, Stop::StopAfterTurn));
    assert_eq!(2, state.turn_idx);
}

#[tokio::test]
async fn pipeline_a1_cancel_pre_yields_external_abort_via_a4() {
    // A1 cancel pre → ExternalAbort → A4 직행. A2 미진입. (합성 happy path).
    let (harness, _events_rx, _commits_rx) =
        StageHarness::with_hooks_and_llm(NoopHooks, MockLlm::scripted(Vec::new()));
    let mut state: RunState<NoCustom> = RunState::new();
    harness.cancel.cancel();
    let ctx = harness.ctx();

    let outcome = run_a_pipeline(
        &mut state,
        &ctx,
        KernelCommand::Start {
            prompts: vec![user_msg("hi")],
        },
    )
    .await;

    assert!(matches!(outcome.stop_reason, Stop::ExternalAbort));
    assert_eq!(0, state.turn_idx);
}
