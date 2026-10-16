//! B7 Turn-Stage — `AgentEvent::TurnEnd { turn_idx }` event 1 yield.
//!
//! design ref: `docs/concept/04-stages.md § B7`.
//!
//! # Required practices
//!
//! - 단순 marker — Stop 발사 안 함. 항상 자연 종료.
//! - turn_idx 는 state 에서 *읽기만* (A2 책임으로 증가, ζ-5c).
//! - cancel polling 0 — 본 stage 는 *동기 1 이벤트* 라 cancel 이 발생해도 즉시 emit
//!   후 자연 종료. cancel 우선시 시 *진입 시* 검사 추가 가능하지만 본 시점 미적용
//!   (불필요).

use async_stream::stream;
use fug_types::{AgentEvent, CustomMsg};
use futures::stream::BoxStream;

use crate::stage::{StageCtx, StageItem};
use crate::state::RunState;

/// `state.turn_idx` 를 사용해 `TurnEnd` event 1 회 yield.
///
/// # 예시 (시그니처)
///
/// ```rust,no_run
/// # use fug_kernel::stage::{drive_stage, turn::emit_turn_end};
/// # use fug_kernel::{RunState, StageCtx};
/// # use fug_types::NoCustom;
/// # async fn flow(harness_ctx: StageCtx<'_, NoCustom>, mut state: RunState<NoCustom>) {
/// let _result = drive_stage(
///     emit_turn_end(&mut state, &harness_ctx),
///     harness_ctx.events,
///     harness_ctx.commits,
/// ).await;
/// # }
/// ```
pub fn emit_turn_end<'a, C: CustomMsg>(
    state: &'a mut RunState<C>,
    _ctx: &'a StageCtx<'a, C>,
) -> BoxStream<'a, StageItem<C>> {
    let turn_idx = state.turn_idx;
    Box::pin(stream! {
        yield StageItem::Event(AgentEvent::TurnEnd { turn_idx });
    })
}

#[cfg(test)]
mod tests {
    use fug_types::NoCustom;

    use crate::stage::drive_stage;
    use crate::testing::StageHarness;

    use super::*;

    #[tokio::test]
    async fn emit_turn_end_with_turn_idx_zero_yields_event_with_zero() {
        // ζ-5b: 초기 turn (idx = 0) 회귀.
        // arrange
        let (harness, mut events_rx, _commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        state.turn_idx = 0;
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            emit_turn_end(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Ok(()) + TurnEnd { turn_idx: 0 }.
        assert!(matches!(result, Ok(())));
        let ev = events_rx.recv().await.expect("TurnEnd yielded");
        assert!(matches!(ev, AgentEvent::TurnEnd { turn_idx: 0 }));
    }

    #[tokio::test]
    async fn emit_turn_end_with_turn_idx_five_yields_event_with_five() {
        // ζ-5b: A2 가 turn_idx 증가 시뮬 (ζ-5c 책임). 5 라는 값이 그대로 reflect.
        // arrange
        let (harness, mut events_rx, _commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        state.turn_idx = 5;
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            emit_turn_end(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Ok(()) + TurnEnd { turn_idx: 5 }.
        assert!(matches!(result, Ok(())));
        let ev = events_rx.recv().await.expect("TurnEnd yielded");
        assert!(matches!(ev, AgentEvent::TurnEnd { turn_idx: 5 }));
    }
}
