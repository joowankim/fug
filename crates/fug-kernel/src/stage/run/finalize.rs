//! A4 Run-Stage — RunOutcome 생성 + AgentEnd event emit.
//!
//! design ref: `docs/concept/04-stages.md § A4`.
//!
//! # Required practices
//!
//! - I6/I7: `stop_reason` 이 exhaustive `Stop` enum 으로 전달.
//! - I8: `final_messages` 는 *clone* — 후속 actor 가 outcomes submit 후에도 state
//!   재사용 가능 (Resume / 새 Start).
//! - cancel 시점에도 *outcome 생성은 진행* — `Stop::ExternalAbort` 가 그대로
//!   stop_reason 으로 전달. cancel 은 *outcome 생성 자체를 막지 않는다* (driver
//!   가 *왜 종료됐는지* 알 권리, 디자인 결정 14).
//! - outcomes submit 은 *KernelActor 책임* — 본 함수는 값 반환만.

use fug_types::{AgentEvent, CustomMsg, Stop};

use crate::stage::StageCtx;
use crate::state::{RunOutcome, RunState};

/// `RunOutcome { stop_reason: stop, final_messages: state.transcript.clone() }` 생성.
/// `AgentEnd` event 1 emit. outcomes submit *안 함* (KernelActor 책임).
///
/// # 예시
///
/// ```rust,no_run
/// # use fug_kernel::{finalize, RunState, StageCtx};
/// # use fug_types::{NoCustom, Stop};
/// # async fn flow(ctx: StageCtx<'_, NoCustom>) {
/// let mut state: RunState<NoCustom> = RunState::new();
/// let _outcome = finalize(&mut state, &ctx, Stop::NoToolCalls).await;
/// # }
/// ```
pub async fn finalize<'a, C: CustomMsg>(
    state: &'a mut RunState<C>,
    ctx: &'a StageCtx<'a, C>,
    stop: Stop,
) -> RunOutcome<C> {
    let _ = ctx.events.send(AgentEvent::AgentEnd);
    RunOutcome {
        stop_reason: stop,
        final_messages: state.transcript.clone(),
    }
}

#[cfg(test)]
mod tests {
    use fug_types::{AgentMessage, NoCustom, Partial};

    use crate::testing::StageHarness;

    use super::*;

    #[tokio::test]
    async fn finalize_with_no_tool_calls_returns_outcome_with_transcript_clone() {
        // arrange — transcript 에 user + assistant 2 메시지.
        let (harness, mut events_rx, _commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        state
            .transcript
            .push(Partial(AgentMessage::User("hi".into())).commit());
        let assistant = fug_types::AssistantMessage {
            id: fug_types::MessageId("m_1".into()),
            content: Vec::new(),
            stop_reason: None,
            usage: None,
        };
        state
            .transcript
            .push(Partial(AgentMessage::Assistant(assistant)).commit());
        let ctx = harness.ctx();

        // act
        let outcome = finalize(&mut state, &ctx, Stop::NoToolCalls).await;

        // assert — stop_reason + final_messages == transcript (clone) + AgentEnd event.
        assert!(matches!(outcome.stop_reason, Stop::NoToolCalls));
        assert_eq!(2, outcome.final_messages.len());
        // state.transcript 는 *보존* (clone 검증).
        assert_eq!(2, state.transcript.len());
        let event = events_rx.recv().await.expect("AgentEnd must arrive");
        assert!(matches!(event, AgentEvent::AgentEnd));
    }

    #[tokio::test]
    async fn finalize_with_external_abort_preserves_stop_reason() {
        // 디자인 결정 14 — cancel 시점에도 outcome 생성 진행, stop_reason 보존.
        let (harness, _events_rx, _commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        // 통상 cancel 시점에도 transcript 가 *부분 진행 상태일 수 있음*.
        state
            .transcript
            .push(Partial(AgentMessage::User("partial".into())).commit());
        let ctx = harness.ctx();

        // act
        let outcome = finalize(&mut state, &ctx, Stop::ExternalAbort).await;

        // assert
        assert!(matches!(outcome.stop_reason, Stop::ExternalAbort));
        assert_eq!(1, outcome.final_messages.len());
    }

    #[tokio::test]
    async fn finalize_with_empty_transcript_returns_empty_final_messages() {
        // arrange — 빈 transcript (e.g. A1 InvalidResume 직후 → A4 직행).
        let (harness, _events_rx, _commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        let ctx = harness.ctx();

        // act
        let outcome = finalize(&mut state, &ctx, Stop::InvalidResume).await;

        // assert
        assert!(matches!(outcome.stop_reason, Stop::InvalidResume));
        assert!(outcome.final_messages.is_empty());
    }
}
