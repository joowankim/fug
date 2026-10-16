//! Turn-Stage (Level B) — 9 stage 의 ROP 합성.
//!
//! design ref: `docs/concept/04-stages.md § Level B + § "ROP 합성"`.
//!
//! ζ-4 진입: B3 `stream_assistant` prototype + Turn-Stage 작성 표준 5 항목.
//! ζ-5b 완성: 나머지 B1/B2/B4~B9 + `run_turn` ROP 합성.
//!
//! # 9 Stage 순서표
//!
//! | # | stage | 책임 | 발사 가능 Stop |
//! |---|---|---|---|
//! | B1 | inject_pending | pending → transcript commit + MessageStart | ExternalAbort |
//! | B2 | prepare_llm_context | transform + convert → LlmRequest (I8 단일 진입점) | ExternalAbort |
//! | B3 | stream_assistant | LLM stream → Committed assistant + transcript push | StreamError, StreamAborted, ExternalAbort |
//! | B4 | classify_assistant | toolCall 추출 → current_tool_calls | NoToolCalls, ExternalAbort |
//! | B5 | tool_batch | batch 실행 (Sequential/Parallel) | ExternalAbort |
//! | B6 | commit_tool_results | source-order commit + consensus (placeholder) | AllToolsTerminate, ExternalAbort |
//! | B7 | emit_turn_end | TurnEnd { turn_idx } event | 없음 |
//! | B8 | check_should_stop | should_stop hook | StopAfterTurn, ExternalAbort |
//! | B9 | pull_steering | steering 큐 → pending push | ExternalAbort |
//!
//! 8 종류 Stop variant 중 **6 종** 이 본 모듈에서 발사. **InvalidResume** 와
//! **ResumeIdle** (FUG-95) 둘 다 A1 setup (ζ-5c) 책임.
//!
//! # terminate consensus 의 현 시점 (디자인 결정 4)
//!
//! B6 의 `evaluate_terminate_consensus` 는 *placeholder = 항상 false*. 실 신호
//! source (`Tool::is_terminate()` 메타데이터 또는 ToolResult 의 새 필드) 는
//! 후속 task (η-1 chat driver) 에서 결정.
//!
//! # 모듈 path 정책 (디자인 결정 14)
//!
//! 각 stage 파일은 `mod {stage};` (private) + `pub use {stage}::{stage};` 로
//! *함수 이름만* 외부 노출. 외부 호출 path 는 `turn::inject_pending(state, ctx)`
//! 처럼 *단일 이름* — Rust 의 *type namespace (모듈)* / *value namespace (함수)*
//! 분리로 동일 이름 OK. `run_turn` 본체의 9 라인 직선 합성이 깔끔.
//!
//! # Required practices (Turn-Stage 작성 표준 8 항목)
//!
//! 새 Turn-Stage 추가 시 본 8 항목 *복사 적용*. 변형이 필요하면 *반드시 doc 으로
//! 사유 명시*.
//!
//! 1. **시그니처 표준 유지**: 모든 stage 가 `pub fn B{n}<'a, C>(state, ctx) ->
//!    BoxStream<'a, StageItem<C>>` — 추가 인자 도입 *금지*. state 경유 hand-off.
//!    *예외*: stage 본문 내부 helper (B5 의 `execute_sequential` /
//!    `execute_parallel` 등) 는 *내부 helper* 라 본 표준 외 (디자인 결정 13).
//! 2. **cross-yield borrow 회피**: stream 진입 *전* `state.*` 의 mut field 를
//!    `mem::take` / `Option::take` 로 owned 추출 (B1 의 `pending`, B5 의
//!    `current_tool_calls`, B6 의 `finalized_results`, B9 의 `steering_queue`).
//!    *진입 후 state mut borrow 0* — 누적이 필요한 stage 는 *local accumulator
//!    + 종료 직전 1 회 쓰기* (B5 의 `BatchHandler` 가 prototype, 디자인 결정 12).
//! 3. **cancel 체크 위치**: 매 iteration 또는 hook 호출 전 `ctx.cancel.is_cancelled()`
//!    폴링. `tokio::select!` 결합은 generator state machine 디버그 어려움으로
//!    회피 (ζ-4 결정).
//! 4. **hook 호출은 `tokio::time::timeout` 으로 감쌈**: B2 / B8 의 hook 모두
//!    `hook_deadline` 적용 + timeout 시 default decision (defensive-design 추가 8).
//!    cancel branch 는 hook 진입 *전후* polling.
//! 5. **errors-as-data**: 외부 결함은 *Stop variant 또는 ToolResult is_error* 데이터화.
//!    `panic!` 0 — programmer error 제외 (`expect` 등).
//! 6. **9-stage 합성 순서 보존**: `run_turn` 본체에 새 stage 추가 시 *위 9 stage
//!    순서표 + run_turn 본체 line* 둘 다 갱신. 컴파일러가 *함수 부재* 잡아주므로
//!    놓침 방지.
//! 7. **transcript 진입 책임 명시**: transcript 의 *mutation* 은 **B1 / B3 / B6
//!    3 stage 만**. 다른 stage 는 read-only (B4 의 `last()` 등). 새 transcript
//!    진입 자리 추가 시 doc + 회귀 test 필수.
//! 8. **모듈 path 단축**: 각 stage 파일은 `mod {stage};` (private) + `pub use
//!    {stage}::{stage};` re-export 패턴 (디자인 결정 14). 새 Turn-Stage 추가 시
//!    같은 패턴 복사 적용 — `pub mod` 사용 안 함.

mod check_should_stop;
mod classify_assistant;
mod commit_tool_results;
mod emit_turn_end;
mod inject_pending;
mod prepare_llm_context;
mod pull_steering;
mod stream_assistant;
mod tool_batch;

pub use check_should_stop::check_should_stop;
pub use classify_assistant::classify_assistant;
pub use commit_tool_results::commit_tool_results;
pub use emit_turn_end::emit_turn_end;
pub use inject_pending::inject_pending;
pub use prepare_llm_context::prepare_llm_context;
pub use pull_steering::pull_steering;
pub use stream_assistant::stream_assistant;
pub use tool_batch::tool_batch;

use fug_types::CustomMsg;

use crate::stage::{drive_stage, StageCtx, StageResult};
use crate::state::RunState;

/// 한 turn 의 9 stage ROP 합성. 어느 stage 에서 Stop yield 시 `?` 가 단락.
///
/// design ref: `docs/concept/04-stages.md § "ROP 합성"`.
///
/// # 예시 (시그니처)
///
/// ```rust,no_run
/// # use fug_kernel::stage::turn::run_turn;
/// # use fug_kernel::{RunState, StageCtx};
/// # use fug_types::NoCustom;
/// # async fn flow(ctx: StageCtx<'_, NoCustom>, mut state: RunState<NoCustom>) {
/// let _result = run_turn(&mut state, &ctx).await;
/// # }
/// ```
pub async fn run_turn<'a, C: CustomMsg>(
    state: &'a mut RunState<C>,
    ctx: &'a StageCtx<'a, C>,
) -> StageResult {
    drive_stage(inject_pending(state, ctx),       ctx.events, ctx.commits).await?;
    drive_stage(prepare_llm_context(state, ctx),  ctx.events, ctx.commits).await?;
    drive_stage(stream_assistant(state, ctx),     ctx.events, ctx.commits).await?;
    drive_stage(classify_assistant(state, ctx),   ctx.events, ctx.commits).await?;
    drive_stage(tool_batch(state, ctx),           ctx.events, ctx.commits).await?;
    drive_stage(commit_tool_results(state, ctx),  ctx.events, ctx.commits).await?;
    drive_stage(emit_turn_end(state, ctx),        ctx.events, ctx.commits).await?;
    drive_stage(check_should_stop(state, ctx),    ctx.events, ctx.commits).await?;
    drive_stage(pull_steering(state, ctx),        ctx.events, ctx.commits).await?;
    Ok(())
}

#[cfg(test)]
mod integration_tests {
    //! run_turn 5 통합 시나리오 — § "구현 절차" commit 12 의 회귀.
    //!
    //! 각 시나리오가 *9 stage 의 조합* 을 *Stop 단락 위치* 별로 검증. 단위 테스트는
    //! stage 단위 분기 의미만 — 본 통합 테스트가 ROP `?` 합성 + 단락 회귀.

    use async_trait::async_trait;
    use fug_types::{
        AgentMessage, Committed, LlmMessage, LlmStopReason, MessageId, NoCustom, Partial, Stop,
        ToolCallId,
    };

    use crate::hooks::{HookCtx, KernelHooks};
    use crate::llm::{LlmError, LlmStreamEvent};
    use crate::testing::{EchoTool, MockLlm, StageHarness};

    use super::*;

    /// 정상 hooks — convert_to_llm 이 transcript 길이만큼 stub User 반환.
    struct AllowHooks;
    #[async_trait]
    impl KernelHooks<NoCustom> for AllowHooks {
        async fn convert_to_llm(
            &self,
            msgs: &[Committed<AgentMessage<NoCustom>>],
            _ctx: &HookCtx<'_>,
        ) -> Vec<LlmMessage> {
            msgs.iter()
                .map(|_| LlmMessage::User {
                    content: "u".into(),
                })
                .collect()
        }
    }

    /// should_stop = true 강제 — B8 단락 회귀.
    struct StopAfterHooks;
    #[async_trait]
    impl KernelHooks<NoCustom> for StopAfterHooks {
        async fn convert_to_llm(
            &self,
            _msgs: &[Committed<AgentMessage<NoCustom>>],
            _ctx: &HookCtx<'_>,
        ) -> Vec<LlmMessage> {
            Vec::new()
        }
        async fn should_stop(&self, _ctx: &HookCtx<'_>) -> bool {
            true
        }
    }

    /// happy turn scripted LLM: MessageStart → ToolCallChunk (echo) → Done(ToolUse).
    fn scripted_with_tool_call() -> MockLlm {
        MockLlm::scripted(vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId("m_happy".into()),
            }),
            Ok(LlmStreamEvent::ToolCallChunk {
                id: ToolCallId("c_e".into()),
                name_delta: Some("echo".into()),
                args_delta: Some(r#"{"k":"v"}"#.into()),
            }),
            Ok(LlmStreamEvent::Done {
                stop_reason: LlmStopReason::ToolUse,
                usage: None,
            }),
        ])
    }

    #[tokio::test]
    async fn run_turn_happy_turn_completes_with_ok() {
        // ζ-5b: 9 stage 모두 통과 → Ok(()).
        // arrange — B1 이 set 하지만 본 task 시점 A2 미진입이라 pending_llm_request
        // 도 미리 seed (B2 의 transform_context+convert_to_llm 가 빈 transcript 후
        // 빈 messages → req.messages 도 0. 그러나 B3 가 seed 된 req 를 take 하면
        // B2 set 이 덮어쓴 후 take. seed 패턴: B2 가 set, B3 가 take 정합).
        let (mut harness, _events_rx, _commits_rx) =
            StageHarness::with_hooks_and_llm(AllowHooks, scripted_with_tool_call());
        harness.tools.register(EchoTool);
        let mut state: RunState<NoCustom> = RunState::new();
        // happy turn 진입 시 user 메시지가 pending 또는 transcript 에 있어야 의미.
        state
            .pending
            .push(Partial(AgentMessage::User("hi".into())).commit());
        let ctx = harness.ctx();

        // act
        let result = run_turn(&mut state, &ctx).await;

        // assert — Ok(()) + transcript 가 user + assistant + tool_result 3 메시지.
        assert!(matches!(result, Ok(())));
        assert_eq!(3, state.transcript.len());
        assert!(matches!(
            state.transcript[0].get(),
            AgentMessage::User(_)
        ));
        assert!(matches!(
            state.transcript[1].get(),
            AgentMessage::Assistant(_)
        ));
        assert!(matches!(
            state.transcript[2].get(),
            AgentMessage::ToolResult(_)
        ));
        // 후속 stage 가 hand-off 슬롯 정리: pending 0, current_tool_calls 0,
        // finalized_results 0 (B6 가 drain).
        assert!(state.pending.is_empty());
        assert!(state.current_tool_calls.is_empty());
        assert!(state.finalized_results.is_empty());
    }

    #[tokio::test]
    async fn run_turn_b3_stream_error_short_circuits_with_stream_error_stop() {
        // ζ-5b: B3 의 Transport error → run_turn returns Err(Stop::StreamError) via ?.
        // B4+ 미진입 (current_tool_calls 미set, transcript 에 toolResult 0).
        let llm = MockLlm::scripted(vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId("m_err".into()),
            }),
            Err(LlmError::Transport {
                msg: "connection reset".into(),
            }),
        ]);
        let (harness, _events_rx, _commits_rx) =
            StageHarness::with_hooks_and_llm(AllowHooks, llm);
        let mut state: RunState<NoCustom> = RunState::new();
        let ctx = harness.ctx();

        let result = run_turn(&mut state, &ctx).await;

        match result {
            Err(Stop::StreamError { msg }) => assert!(msg.contains("connection reset")),
            other => panic!("expected StreamError, got {other:?}"),
        }
        // B4+ 미진입: current_tool_calls 0 + transcript 에 toolResult 0.
        assert!(state.current_tool_calls.is_empty());
        assert!(state
            .transcript
            .iter()
            .all(|c| !matches!(c.get(), AgentMessage::ToolResult(_))));
    }

    #[tokio::test]
    async fn run_turn_b4_no_tool_calls_short_circuits_with_no_tool_calls_stop() {
        // ζ-5b: assistant w/o toolCall → B4 의 NoToolCalls 단락.
        let llm = MockLlm::scripted(vec![
            Ok(LlmStreamEvent::MessageStart {
                id: MessageId("m_text".into()),
            }),
            Ok(LlmStreamEvent::Chunk {
                delta: "answer".into(),
            }),
            Ok(LlmStreamEvent::Done {
                stop_reason: LlmStopReason::EndTurn,
                usage: None,
            }),
        ]);
        let (harness, _events_rx, _commits_rx) =
            StageHarness::with_hooks_and_llm(AllowHooks, llm);
        let mut state: RunState<NoCustom> = RunState::new();
        let ctx = harness.ctx();

        let result = run_turn(&mut state, &ctx).await;

        // assert — Err(Stop::NoToolCalls). B5+ 미진입 (transcript 의 toolResult 0).
        assert!(matches!(result, Err(Stop::NoToolCalls)));
        assert!(state
            .transcript
            .iter()
            .all(|c| !matches!(c.get(), AgentMessage::ToolResult(_))));
    }

    #[tokio::test]
    async fn run_turn_b5_cancel_short_circuits_with_external_abort_and_zero_commit() {
        // ζ-5b: cancel 발동 후 turn 진입 → B1 의 첫 cancel check 가 catch.
        // transcript 변화 0.
        let (mut harness, _events_rx, _commits_rx) =
            StageHarness::with_hooks_and_llm(AllowHooks, scripted_with_tool_call());
        harness.tools.register(EchoTool);
        let mut state: RunState<NoCustom> = RunState::new();
        state
            .pending
            .push(Partial(AgentMessage::User("x".into())).commit());
        harness.cancel.cancel();
        let ctx = harness.ctx();

        let result = run_turn(&mut state, &ctx).await;

        assert!(matches!(result, Err(Stop::ExternalAbort)));
        // B1 의 cancel check 가 catch — transcript / current_tool_calls 변화 0.
        assert!(state.transcript.is_empty());
        assert!(state.current_tool_calls.is_empty());
        assert!(state.finalized_results.is_empty());
    }

    #[tokio::test]
    async fn run_turn_b8_should_stop_short_circuits_with_stop_after_turn() {
        // ζ-5b: should_stop hook = true → B8 의 StopAfterTurn 단락. B9 미진입.
        let (mut harness, _events_rx, _commits_rx) =
            StageHarness::with_hooks_and_llm(StopAfterHooks, scripted_with_tool_call());
        harness.tools.register(EchoTool);
        let mut state: RunState<NoCustom> = RunState::new();
        state
            .pending
            .push(Partial(AgentMessage::User("hi".into())).commit());
        let ctx = harness.ctx();

        let result = run_turn(&mut state, &ctx).await;

        // assert — Err(Stop::StopAfterTurn). transcript 는 happy turn 진행 후 stop.
        assert!(matches!(result, Err(Stop::StopAfterTurn)));
        // B7 까지 진행 (TurnEnd emit) + B8 단락 — B9 미진입.
        // transcript 에 user + assistant + tool_result 3 메시지 (happy turn 진행 완료).
        assert_eq!(3, state.transcript.len());
    }
}
