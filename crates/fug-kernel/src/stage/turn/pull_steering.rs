//! B9 Turn-Stage — steering mailbox drain → pending push. 큐 비어도 자연 종료.
//!
//! design ref: `docs/concept/04-stages.md § B9`.
//!
//! # Required practices
//!
//! - cross-yield borrow 회피: steering_queue 는 진입 전 *lock + drain* 으로 owned
//!   Vec 추출 (ζ-5d). pending push 는 종료 직전 stream! 안 mut write.
//! - 큐 없음 → 자연 종료 (terminal Stop 미발사). B4/B6/B8 이 terminal Stop
//!   (NoToolCalls / AllToolsTerminate / StopAfterTurn) 책임.
//! - cancel 발동 → `Stop::ExternalAbort`.
//! - mid-run injection: `KernelActor` 가 *같은 Arc* 를 lock + push (single-producer).
//!   B9 가 *유일 drain 자리* (single-consumer) — contention 0.

use async_stream::stream;
use fug_types::{AgentMessage, Committed, CustomMsg, Stop};
use futures::stream::BoxStream;

use crate::stage::{StageCtx, StageItem};
use crate::state::RunState;

/// `state.steering_queue` 의 메시지를 *모두* `state.pending` 에 push.
/// 큐 비어도 자연 종료 — terminal Stop 미발사.
///
/// # 예시 (시그니처)
///
/// ```rust,no_run
/// # use fug_kernel::stage::{drive_stage, turn::pull_steering};
/// # use fug_kernel::{RunState, StageCtx};
/// # use fug_types::NoCustom;
/// # async fn flow(harness_ctx: StageCtx<'_, NoCustom>, mut state: RunState<NoCustom>) {
/// let _result = drive_stage(
///     pull_steering(&mut state, &harness_ctx),
///     harness_ctx.events,
///     harness_ctx.commits,
/// ).await;
/// # }
/// ```
pub fn pull_steering<'a, C: CustomMsg>(
    state: &'a mut RunState<C>,
    ctx: &'a StageCtx<'a, C>,
) -> BoxStream<'a, StageItem<C>> {
    // cross-yield borrow 회피: 진입 전 lock + drain → owned Vec.
    let drained: Vec<Committed<AgentMessage<C>>> = state
        .steering_queue
        .lock()
        .expect("steering_queue mutex poisoned")
        .drain(..)
        .collect();
    let pending = &mut state.pending;
    Box::pin(stream! {
        if ctx.cancel.is_cancelled() {
            yield StageItem::Stop(Stop::ExternalAbort);
            return;
        }
        for msg in drained {
            pending.push(msg);
        }
        // 큐 비었음 → 자연 종료. terminal Stop 미발사 — B4/B6/B8 책임.
    })
}

#[cfg(test)]
mod tests {
    use fug_types::{AgentMessage, NoCustom, Partial};

    use crate::stage::drive_stage;
    use crate::testing::StageHarness;

    use super::*;

    #[tokio::test]
    async fn pull_steering_with_two_messages_pushes_to_pending_and_drains_queue() {
        // ζ-5d: Arc<Mutex<VecDeque>> 패턴 — lock + push 로 setup, B9 가 lock + drain.
        let (harness, _events_rx, _commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        {
            let mut queue = state
                .steering_queue
                .lock()
                .expect("steering_queue mutex poisoned");
            queue.push_back(Partial(AgentMessage::User("a".into())).commit());
            queue.push_back(Partial(AgentMessage::User("b".into())).commit());
        }
        let ctx = harness.ctx();

        let result = drive_stage(
            pull_steering(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Ok(()) + pending 2 + steering_queue 0.
        assert!(matches!(result, Ok(())));
        assert_eq!(2, state.pending.len());
        assert!(state
            .steering_queue
            .lock()
            .expect("steering_queue mutex poisoned")
            .is_empty());
    }

    #[tokio::test]
    async fn pull_steering_empty_queue_natural_end() {
        // ζ-5b: 빈 큐 → 자연 종료 (terminal Stop 미발사 — 디자인 결정 5).
        let (harness, _events_rx, _commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        let ctx = harness.ctx();

        let result = drive_stage(
            pull_steering(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Ok(()) (자연 종료) + pending 0 (변화 0).
        assert!(matches!(result, Ok(())));
        assert!(state.pending.is_empty());
    }

    #[tokio::test]
    async fn pull_steering_cancel_pre_yields_external_abort() {
        // 진입 전 cancel → Stop::ExternalAbort. pending 미push.
        let (harness, _events_rx, _commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        state
            .steering_queue
            .lock()
            .expect("steering_queue mutex poisoned")
            .push_back(Partial(AgentMessage::User("x".into())).commit());
        harness.cancel.cancel();
        let ctx = harness.ctx();

        let result = drive_stage(
            pull_steering(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        assert!(matches!(result, Err(Stop::ExternalAbort)));
        assert!(state.pending.is_empty());
    }
}
