//! B1 Turn-Stage — pending msg 를 transcript 에 commit + MessageStart event.
//!
//! design ref: `docs/concept/04-stages.md § B1`.
//!
//! # Required practices
//!
//! - cross-yield borrow 회피: `state.pending` 은 stream 진입 *전* `mem::take`
//!   으로 owned 추출. `state.transcript` 는 `&mut` borrow 로 generator capture —
//!   yield 사이 disjoint field mut borrow NLL ε.
//! - 매 iteration cancel polling — abort 시 `Stop::ExternalAbort` yield.
//! - 빈 pending 도 자연 종료 (Continue) — *NoToolCalls* 같은 stop 발사 안 함
//!   (B4 가 책임).
//! - transcript mutation: B1 / B3 / B6 *3 stage 만* — Required practices 7.

use std::sync::Arc;

use async_stream::stream;
use fug_types::{AgentEvent, CustomMsg, MessageRef, Stop};
use futures::stream::BoxStream;

use crate::stage::{StageCtx, StageItem};
use crate::state::RunState;

/// `state.pending` 의 메시지를 *source 순서* 로 transcript 에 commit.
///
/// 각 메시지마다:
/// 1. cancel 체크 — 발동 시 `Stop::ExternalAbort` yield.
/// 2. `AgentEvent::MessageStart { MessageRef::Committed }` yield (driver UI 가
///    *transcript 진입 시점* 표시).
/// 3. `state.transcript.push(committed.clone())` — B4 가 읽을 자리.
/// 4. `StageItem::Commit(committed)` yield (driver 가 MessageEnd event derive).
///
/// pending 다 소진 → 자연 종료 (`Continue`). 빈 pending 도 동일.
///
/// # 예시 (시그니처 — drive_stage 와 결합)
///
/// ```rust,no_run
/// # use fug_kernel::stage::{drive_stage, turn::inject_pending};
/// # use fug_kernel::{KernelConfig, MockLlm, RunState, StageCtx, ToolRegistry};
/// # use fug_types::NoCustom;
/// # async fn flow(harness_ctx: StageCtx<'_, NoCustom>, mut state: RunState<NoCustom>) {
/// let _result = drive_stage(
///     inject_pending(&mut state, &harness_ctx),
///     harness_ctx.events,
///     harness_ctx.commits,
/// ).await;
/// # }
/// ```
pub fn inject_pending<'a, C: CustomMsg>(
    state: &'a mut RunState<C>,
    ctx: &'a StageCtx<'a, C>,
) -> BoxStream<'a, StageItem<C>> {
    // cross-yield borrow 회피: state.pending 은 진입 전 owned 추출.
    let pending = std::mem::take(&mut state.pending);
    // state.transcript 는 mut borrow 로 generator capture (disjoint field).
    let transcript = &mut state.transcript;
    Box::pin(stream! {
        for committed in pending {
            if ctx.cancel.is_cancelled() {
                yield StageItem::Stop(Stop::ExternalAbort);
                return;
            }
            let view = MessageRef::Committed(Arc::new(committed.clone()));
            yield StageItem::Event(AgentEvent::MessageStart { message: view });
            transcript.push(committed.clone());
            yield StageItem::Commit(committed);
        }
    })
}

#[cfg(test)]
mod tests {
    use fug_types::{AgentMessage, NoCustom, Partial};

    use crate::stage::drive_stage;
    use crate::testing::StageHarness;

    use super::*;

    #[tokio::test]
    async fn inject_pending_with_one_msg_yields_message_start_then_commit_and_pushes_transcript() {
        // ζ-5b: B1 의 transcript mutation + MessageStart/Commit yield 시퀀스 회귀.
        // arrange — pending 에 user 메시지 1.
        let (harness, mut events_rx, mut commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        let msg = Partial(AgentMessage::User("hi".into())).commit();
        state.pending.push(msg.clone());
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            inject_pending(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Ok(()) 자연 종료.
        assert!(matches!(result, Ok(())));

        // 이벤트 1 = MessageStart (Committed view).
        let event = events_rx.recv().await.expect("MessageStart yielded");
        match event {
            AgentEvent::MessageStart { message } => match message {
                MessageRef::Committed(arc) => match arc.get() {
                    AgentMessage::User(text) => assert_eq!("hi", text),
                    _ => panic!("expected User in transcript"),
                },
                _ => panic!("expected Committed view"),
            },
            other => panic!("expected MessageStart, got {other:?}"),
        }

        // Commit 1 — 동일 메시지.
        let committed = commits_rx.recv().await.expect("commit yielded");
        match committed.get() {
            AgentMessage::User(text) => assert_eq!("hi", text),
            _ => panic!("expected User commit"),
        }

        // transcript push — B4 가 읽을 자리.
        assert_eq!(1, state.transcript.len());
        // pending 은 mem::take 으로 비워짐.
        assert!(state.pending.is_empty());
    }

    #[tokio::test]
    async fn inject_pending_with_empty_pending_yields_no_items_natural_end() {
        // ζ-5b: 빈 pending 은 *Stop 발사 안 함* — 자연 종료 (NoToolCalls 는 B4 책임).
        // arrange — pending 빈 상태.
        let (harness, mut events_rx, mut commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            inject_pending(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Ok(()) 자연 종료. event/commit 0.
        assert!(matches!(result, Ok(())));
        assert!(events_rx.try_recv().is_err());
        assert!(commits_rx.try_recv().is_err());
        assert!(state.transcript.is_empty());
    }

    #[tokio::test]
    async fn inject_pending_cancel_pre_yields_external_abort() {
        // ζ-5b: 진입 전 cancel 발동 → 첫 loop iteration 의 cancel check 가 catch.
        // transcript push 0 + Stop::ExternalAbort yield.
        // arrange — pending 1 + cancel pre-set.
        let (harness, mut events_rx, mut commits_rx) = StageHarness::new();
        let mut state: RunState<NoCustom> = RunState::new();
        state
            .pending
            .push(Partial(AgentMessage::User("x".into())).commit());
        harness.cancel.cancel();
        let ctx = harness.ctx();

        // act
        let result = drive_stage(
            inject_pending(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        // assert — Err(Stop::ExternalAbort) + event/commit/transcript 변화 0.
        assert!(matches!(result, Err(Stop::ExternalAbort)));
        assert!(events_rx.try_recv().is_err());
        assert!(commits_rx.try_recv().is_err());
        assert!(state.transcript.is_empty());
    }
}
