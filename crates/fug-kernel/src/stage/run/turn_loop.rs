//! A2 Run-Stage — run_turn loop 반복 + 매 iteration TurnStart event + turn_idx 증가.
//!
//! design ref: `docs/concept/04-stages.md § A2`.
//!
//! # Required practices
//!
//! - I7: 반환값이 *반드시* `Stop` — exhaustive match 보장 (A3 가 분류).
//! - TurnStart emit 은 *본 stage 의 유일 책임* — B7 emit_turn_end 의 *pair*.
//! - cancel 위임 — A2 자체 cancel branch 0. run_turn 내부 stage 가 cancel 폴링.

use fug_types::{AgentEvent, CustomMsg, Stop};

use crate::stage::turn::run_turn;
use crate::stage::StageCtx;
use crate::state::RunState;

/// `run_turn` 을 *Stop yield 까지* 반복. 매 iteration 진입 시:
/// 1. `state.turn_idx += 1`
/// 2. `ctx.events.send(AgentEvent::TurnStart { turn_idx })` — broadcast (lossy)
/// 3. `run_turn(state, ctx).await` 호출
///    - `Ok(())` → `continue` (다음 turn)
///    - `Err(stop)` → `return stop`
///
/// # 예시
///
/// ```rust,no_run
/// # use fug_kernel::{run_turn_loop, RunState, StageCtx};
/// # use fug_types::NoCustom;
/// # async fn flow(ctx: StageCtx<'_, NoCustom>) {
/// let mut state: RunState<NoCustom> = RunState::new();
/// let _stop = run_turn_loop(&mut state, &ctx).await;
/// # }
/// ```
pub async fn run_turn_loop<'a, C: CustomMsg>(
    state: &'a mut RunState<C>,
    ctx: &'a StageCtx<'a, C>,
) -> Stop {
    loop {
        state.turn_idx += 1;
        let _ = ctx.events.send(AgentEvent::TurnStart {
            turn_idx: state.turn_idx,
        });
        match run_turn(state, ctx).await {
            Ok(()) => continue,
            Err(stop) => return stop,
        }
    }
}

#[cfg(test)]
mod tests {
    use fug_types::{AgentMessage, NoCustom, Partial};

    use crate::testing::llm_scripts::{no_tool_call_script, tool_call_script};
    use crate::testing::{AllowHooks, EchoTool, MockLlm, MultiTurnMockLlm, StageHarness, StopAfterHooks};

    use super::*;

    #[tokio::test]
    async fn run_turn_loop_one_turn_returns_stop_from_run_turn() {
        // arrange — MockLlm scripted: assistant 가 toolCall 없이 종료 → B4 NoToolCalls.
        let llm = MockLlm::scripted(no_tool_call_script());
        let (harness, mut events_rx, _commits_rx) =
            StageHarness::with_hooks_and_llm(AllowHooks, llm);
        let mut state: RunState<NoCustom> = RunState::new();
        let ctx = harness.ctx();

        // act
        let stop = run_turn_loop(&mut state, &ctx).await;

        // assert — Stop::NoToolCalls + state.turn_idx == 1 + TurnStart { turn_idx: 1 } 1회 emit.
        assert!(matches!(stop, Stop::NoToolCalls));
        assert_eq!(1, state.turn_idx);
        let event = events_rx.recv().await.expect("TurnStart must arrive");
        assert!(matches!(event, AgentEvent::TurnStart { turn_idx: 1 }));
    }

    #[tokio::test]
    async fn run_turn_loop_three_turns_emit_turn_start_for_each_increment() {
        // 매 iteration TurnStart emit + turn_idx 증가 회귀.
        // arrange — 2 toolCall turn + 1 no toolCall turn (3 turn 진행 후 NoToolCalls).
        let llm = MultiTurnMockLlm::new(vec![
            tool_call_script(),
            tool_call_script(),
            no_tool_call_script(),
        ]);
        let (mut harness, mut events_rx, _commits_rx) =
            StageHarness::with_hooks_and_llm(AllowHooks, llm);
        harness.tools.register(EchoTool);
        let mut state: RunState<NoCustom> = RunState::new();
        state
            .pending
            .push(Partial(AgentMessage::User("hi".into())).commit());
        let ctx = harness.ctx();

        // act
        let stop = run_turn_loop(&mut state, &ctx).await;

        // assert — Stop::NoToolCalls + turn_idx == 3.
        assert!(matches!(stop, Stop::NoToolCalls));
        assert_eq!(3, state.turn_idx);

        // TurnStart 가 turn_idx 1/2/3 순차 emit — events broadcast 의 *수신 순서* 회귀.
        let mut observed_turn_starts: Vec<u32> = Vec::new();
        while let Ok(ev) = events_rx.try_recv() {
            if let AgentEvent::TurnStart { turn_idx } = ev {
                observed_turn_starts.push(turn_idx);
            }
        }
        assert_eq!(vec![1, 2, 3], observed_turn_starts);
    }

    #[tokio::test]
    async fn run_turn_loop_hard_stop_passes_through_without_classification() {
        // A2 는 Hard/Soft 미구분 — Hard stop (StopAfterTurn) 도 단순 pass-through.
        // 분류는 A3 책임 (run_a_pipeline).
        let llm = MockLlm::scripted(tool_call_script());
        let (mut harness, _events_rx, _commits_rx) =
            StageHarness::with_hooks_and_llm(StopAfterHooks, llm);
        harness.tools.register(EchoTool);
        let mut state: RunState<NoCustom> = RunState::new();
        state
            .pending
            .push(Partial(AgentMessage::User("hi".into())).commit());
        let ctx = harness.ctx();

        // act
        let stop = run_turn_loop(&mut state, &ctx).await;

        // assert — Hard stop pass-through. turn_idx 1 (B8 가 한 turn 만에 단락).
        assert!(matches!(stop, Stop::StopAfterTurn));
        assert_eq!(1, state.turn_idx);
    }

    #[tokio::test]
    async fn run_turn_loop_cancel_during_turn_returns_external_abort() {
        // cancel 위임 — run_turn 내부 stage cancel polling 이 ExternalAbort yield
        // → A2 가 그 stop 반환.
        let (harness, _events_rx, _commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        harness.cancel.cancel();
        let ctx = harness.ctx();

        // act
        let stop = run_turn_loop(&mut state, &ctx).await;

        // assert — B1 의 진입 직후 cancel polling 이 catch → ExternalAbort.
        assert!(matches!(stop, Stop::ExternalAbort));
        // turn_idx 는 1 (A2 가 증가 후 run_turn 진입 → B1 cancel polling 단락).
        assert_eq!(1, state.turn_idx);
    }
}
