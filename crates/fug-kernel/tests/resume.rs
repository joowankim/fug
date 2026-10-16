//! `KernelCommand::Resume` 의 *valid last message → 정상 진입* 통합 경로 회귀.
//!
//! 시나리오 ID 표:
//! - **#8** `resume_valid_last_message_continues_run` — Resume valid happy path.
//!
//! Invalid Resume 의 *Hard 단락* 은 `run_a_pipeline_integration.rs` 의
//! `pipeline_a1_invalid_resume_short_circuits_to_a4` 가 회귀. 본 파일은
//! *Resume valid* 진입만 별도.
//!
//! design ref: `docs/concept/04-stages.md § A1` + `docs/concept/01-invariants.md § I7`.

use fug_kernel::testing::llm_scripts::no_tool_call_script;
use fug_kernel::{run_a_pipeline, AllowHooks, KernelCommand, MockLlm, RunState, StageHarness};
use fug_types::{AgentMessage, NoCustom, Partial, Stop};

#[tokio::test]
async fn resume_valid_last_message_continues_run() {
    // arrange — transcript.last() = User (사전 진행 기록) + LLM = no-tool-call.
    let llm = MockLlm::scripted(no_tool_call_script());
    let (harness, _events_rx, _commits_rx) = StageHarness::with_hooks_and_llm(AllowHooks, llm);
    let mut state: RunState<NoCustom> = RunState::new();
    state
        .transcript
        .push(Partial(AgentMessage::User("prior".into())).commit());
    let ctx = harness.ctx();

    // act — Resume 명령. A1 가 last user 검증 통과 → A2 진입 → turn 1 Soft (NoToolCalls).
    let outcome = run_a_pipeline(&mut state, &ctx, KernelCommand::Resume).await;

    // assert — Stop::NoToolCalls + transcript 2 메시지 (기존 user + 신규 assistant text).
    assert!(matches!(outcome.stop_reason, Stop::NoToolCalls));
    assert_eq!(2, outcome.final_messages.len());
    assert!(matches!(
        outcome.final_messages[0].get(),
        AgentMessage::User(text) if text == "prior"
    ));
    assert!(matches!(
        outcome.final_messages[1].get(),
        AgentMessage::Assistant(_)
    ));
    // A2 1 turn 진입 회귀.
    assert_eq!(1, state.turn_idx);
}
