//! LLM stream 의 *에러 chunk* → `Stop::StreamError` / `Stop::StreamAborted`
//! 분기 회귀.
//!
//! 시나리오 ID 표:
//! - **#6** `llm_errors_transport_chunk_yields_stream_error_stop` —
//!   `LlmError::Transport` chunk → `Stop::StreamError { msg }` (Hard).
//! - **#6b** `llm_errors_aborted_chunk_yields_stream_aborted_stop` —
//!   `LlmError::Aborted` chunk → `Stop::StreamAborted` (Hard). *StreamError 와
//!   분리* 회귀 — B3 의 LlmError → Stop 매핑 정합.
//!
//! Stop 7 variant 중 `StreamError` / `StreamAborted` 2 종이 본 파일에서 통합
//! exercise. 나머지 5 종은 다른 통합 파일.
//!
//! design ref: `docs/concept/04-stages.md § B3 stream_assistant` +
//! `docs/concept/01-invariants.md § I6 errors-as-data + § I7 closed termination`.

use fug_kernel::testing::llm_scripts::{aborted_chunk_script, error_chunk_script, user_msg};
use fug_kernel::{run_a_pipeline, AllowHooks, KernelCommand, MockLlm, RunState, StageHarness};
use fug_types::{NoCustom, Stop};

#[tokio::test]
async fn llm_errors_transport_chunk_yields_stream_error_stop() {
    // arrange — MessageStart → Err(Transport) → Done. B3 가 첫 Err 캐치 → Stop::
    // StreamError 발사 → A3 Hard 직행 → A4 finalize.
    let llm = MockLlm::scripted(error_chunk_script());
    let (harness, _events_rx, _commits_rx) = StageHarness::with_hooks_and_llm(AllowHooks, llm);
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

    // assert — Stop::StreamError + Hard 분류 회귀.
    assert!(
        matches!(outcome.stop_reason, Stop::StreamError { .. }),
        "expected StreamError, got {:?}",
        outcome.stop_reason
    );
    assert!(outcome.stop_reason.is_hard());
    // turn 1 진입 (B3 가 error 발사 후 단락).
    assert_eq!(1, state.turn_idx);
}

#[tokio::test]
async fn llm_errors_aborted_chunk_yields_stream_aborted_stop() {
    // arrange — MessageStart → Err(Aborted) → Done. B3 가 LlmError::Aborted →
    // Stop::StreamAborted (Hard). cancel 토큰 미발동 — 시나리오 #6 (Transport)
    // 와 분리 회귀.
    let llm = MockLlm::scripted(aborted_chunk_script());
    let (harness, _events_rx, _commits_rx) = StageHarness::with_hooks_and_llm(AllowHooks, llm);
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

    // assert — Stop::StreamAborted + Hard + cancel 미발동.
    assert!(
        matches!(outcome.stop_reason, Stop::StreamAborted),
        "expected StreamAborted, got {:?}",
        outcome.stop_reason
    );
    assert!(outcome.stop_reason.is_hard());
    assert!(
        !harness.cancel.is_cancelled(),
        "Aborted chunk 은 *데이터 신호* — cancel 토큰 미발동"
    );
}
