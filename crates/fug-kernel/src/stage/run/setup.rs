//! A1 Run-Stage — KernelCommand 받아 RunState 초기화. AgentStart event emit.
//!
//! design ref: `docs/concept/04-stages.md § A1`.
//!
//! # Required practices
//!
//! - I7: `Stop::InvalidResume` 과 `Stop::ResumeIdle` 둘 다 *Hard* — A4 가
//!   즉시 finalize, follow-up 큐 무시. 의미 분리는 `ResumeIdle` = *대화
//!   자연 종료 후 재개* (silent), `InvalidResume` = *진짜 invalid* (Error
//!   알림). FUG-95 자리.
//! - cancel 체크: 진입 직후 1 회. transcript 검증은 ms 이내 — 추가 polling 불필요.
//! - AgentStart event 는 *Start / Resume 둘 다 emit* — Resume 실패 시에도 driver 가
//!   *run 진입 후 즉시 실패* 인지 (디자인 결정 2).
//! - 다른 KernelCommand variant (Steer/FollowUp/UpdateConfig/Shutdown) 는 KernelActor
//!   가 *idle 시점에 처리* — A1 진입 0 (디자인 결정 1). 진입 시 `unreachable!()`.

use fug_types::{AgentEvent, AgentMessage, CustomMsg, Stop};

use crate::command::KernelCommand;
use crate::stage::{StageCtx, StageResult};
use crate::state::RunState;

/// `Start { prompts }` 또는 `Resume` 명령으로 `RunState` 초기화.
///
/// # 동작
///
/// - `Start { prompts }`: `state.pending = prompts` + `AgentStart` event emit + `Ok(())`.
///   *transcript 외 다른 필드 보존* — 2 회 연속 Start 시 prior transcript 가
///   다음 run 의 시작 context 로 자연 흐름 (디자인 결정 8.5).
/// - `Resume`: `state.transcript.last()` 에 따라 분기 (디자인 결정 8).
///   - `User` / `ToolResult`: 정상 진입. `AgentStart` event + `Ok(())`.
///   - `Assistant`: *대화 자연 종료 후 재개* — `Err(Stop::ResumeIdle)`. Hard
///     이지만 *정상 시나리오* (사용자가 새 입력 시 새 run 진입).
///   - 빈 transcript 또는 다른 variant: `Err(Stop::InvalidResume)` — 진짜
///     invalid (jsonl 손상 / 사용자 입력 실수).
/// - 다른 `KernelCommand` variant: `unreachable!()`.
///
/// # 예시
///
/// ```rust,no_run
/// # use fug_kernel::{setup, KernelCommand, RunState, StageCtx};
/// # use fug_types::NoCustom;
/// # async fn flow(ctx: StageCtx<'_, NoCustom>) {
/// let mut state: RunState<NoCustom> = RunState::new();
/// let cmd = KernelCommand::Start { prompts: Vec::new() };
/// let _result = setup(&mut state, &ctx, cmd).await;
/// # }
/// ```
pub async fn setup<'a, C: CustomMsg>(
    state: &'a mut RunState<C>,
    ctx: &'a StageCtx<'a, C>,
    cmd: KernelCommand<C>,
) -> StageResult {
    if ctx.cancel.is_cancelled() {
        return Err(Stop::ExternalAbort);
    }
    let _ = ctx.events.send(AgentEvent::AgentStart);
    match cmd {
        KernelCommand::Start { prompts } => {
            state.pending = prompts;
            Ok(())
        }
        KernelCommand::Resume => match state.transcript.last().map(|c| c.get()) {
            Some(AgentMessage::User(_)) | Some(AgentMessage::ToolResult(_)) => Ok(()),
            Some(AgentMessage::Assistant(_)) => Err(Stop::ResumeIdle),
            _ => Err(Stop::InvalidResume),
        },
        _ => unreachable!("KernelActor only dispatches Start/Resume to A1 setup"),
    }
}

#[cfg(test)]
mod tests {
    use fug_types::{AgentMessage, NoCustom, Partial, ToolCallId, ToolResult};

    use crate::testing::StageHarness;

    use super::*;

    #[tokio::test]
    async fn setup_start_pushes_prompts_to_pending_and_emits_agent_start() {
        // arrange — Start { prompts: [user msg] } 명령.
        let (harness, mut events_rx, _commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        let user_msg = Partial(AgentMessage::User("hi".into())).commit();
        let cmd = KernelCommand::Start {
            prompts: vec![user_msg.clone()],
        };
        let ctx = harness.ctx();

        // act
        let result = setup(&mut state, &ctx, cmd).await;

        // assert — Ok(()) + pending 1 + AgentStart event 1.
        assert!(matches!(result, Ok(())));
        assert_eq!(1, state.pending.len());
        let event = events_rx.recv().await.expect("AgentStart must arrive");
        assert!(matches!(event, AgentEvent::AgentStart));
    }

    #[tokio::test]
    async fn setup_resume_with_user_last_returns_ok_and_emits_agent_start() {
        // arrange — transcript.last() = User.
        let (harness, mut events_rx, _commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        state
            .transcript
            .push(Partial(AgentMessage::User("hi".into())).commit());
        let ctx = harness.ctx();

        // act
        let result = setup(&mut state, &ctx, KernelCommand::Resume).await;

        // assert — Ok(()) + AgentStart event.
        assert!(matches!(result, Ok(())));
        let event = events_rx.recv().await.expect("AgentStart must arrive");
        assert!(matches!(event, AgentEvent::AgentStart));
    }

    #[tokio::test]
    async fn setup_resume_with_tool_result_last_returns_ok() {
        // arrange — transcript.last() = ToolResult.
        let (harness, mut events_rx, _commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        let tool_result = ToolResult {
            call_id: ToolCallId("c_1".into()),
            details: "{}".into(),
            is_error: false,
        };
        state
            .transcript
            .push(Partial(AgentMessage::ToolResult(tool_result)).commit());
        let ctx = harness.ctx();

        // act
        let result = setup(&mut state, &ctx, KernelCommand::Resume).await;

        // assert — Ok(()) + AgentStart event.
        assert!(matches!(result, Ok(())));
        let event = events_rx.recv().await.expect("AgentStart must arrive");
        assert!(matches!(event, AgentEvent::AgentStart));
    }

    #[tokio::test]
    async fn setup_resume_with_assistant_last_returns_resume_idle() {
        // arrange — transcript.last() = Assistant. *대화 자연 종료 후 재개*
        // 시나리오 — turn 자동 진입은 안 하지만 *정상* 상태라 ResumeIdle.
        // 디자인 결정 2: AgentStart 는 *cmd 분기 전* 이미 emit.
        let (harness, mut events_rx, _commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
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
        let result = setup(&mut state, &ctx, KernelCommand::Resume).await;

        // assert — ResumeIdle + AgentStart 가 *그래도* emit (디자인 결정 2).
        assert!(matches!(result, Err(Stop::ResumeIdle)));
        let event = events_rx.recv().await.expect("AgentStart must arrive");
        assert!(matches!(event, AgentEvent::AgentStart));
    }

    #[tokio::test]
    async fn setup_resume_with_empty_transcript_returns_invalid_resume() {
        // arrange — 빈 transcript. Resume 의미 = *직전 진행 신호 없음* → 거부.
        let (harness, _events_rx, _commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        let ctx = harness.ctx();

        // act
        let result = setup(&mut state, &ctx, KernelCommand::Resume).await;

        // assert
        assert!(matches!(result, Err(Stop::InvalidResume)));
    }

    #[tokio::test]
    async fn setup_cancel_pre_yields_external_abort() {
        // arrange — 진입 *전* cancel. AgentStart 도 emit 안 함.
        let (harness, mut events_rx, _commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        harness.cancel.cancel();
        let ctx = harness.ctx();

        // act
        let result = setup(
            &mut state,
            &ctx,
            KernelCommand::Start { prompts: Vec::new() },
        )
        .await;

        // assert — ExternalAbort + AgentStart 미발사.
        assert!(matches!(result, Err(Stop::ExternalAbort)));
        assert!(events_rx.try_recv().is_err());
    }
}
