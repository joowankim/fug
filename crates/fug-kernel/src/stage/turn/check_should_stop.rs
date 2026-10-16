//! B8 Turn-Stage — `should_stop` hook (hook_deadline + cancel). true → `Stop::StopAfterTurn`.
//!
//! design ref: `docs/concept/04-stages.md § B8`.
//!
//! # Required practices
//!
//! - I7 (closed termination): hook true → `Stop::StopAfterTurn` (Hard) — A3 가
//!   follow-up 큐 *무시* 후 즉시 finalize.
//! - hook timeout → default decision = false (계속 진행, defensive-design 추가 8).
//! - cancel 발동 → `Stop::ExternalAbort`.
//! - state mutation 0 — 본 stage 는 *결정점* 만.

use async_stream::stream;
use fug_types::{CustomMsg, Stop};
use futures::stream::BoxStream;
use tokio::time::timeout;

use crate::hooks::HookCtx;
use crate::stage::{StageCtx, StageItem};
use crate::state::RunState;

/// `hooks.should_stop` 호출 (hook_deadline 적용). true → `Stop::StopAfterTurn`.
/// false / timeout / cancel 후 정상 호출 → 자연 종료 (계속 진행).
///
/// # 예시 (시그니처)
///
/// ```rust,no_run
/// # use fug_kernel::stage::{drive_stage, turn::check_should_stop};
/// # use fug_kernel::{RunState, StageCtx};
/// # use fug_types::NoCustom;
/// # async fn flow(harness_ctx: StageCtx<'_, NoCustom>, mut state: RunState<NoCustom>) {
/// let _result = drive_stage(
///     check_should_stop(&mut state, &harness_ctx),
///     harness_ctx.events,
///     harness_ctx.commits,
/// ).await;
/// # }
/// ```
pub fn check_should_stop<'a, C: CustomMsg>(
    _state: &'a mut RunState<C>,
    ctx: &'a StageCtx<'a, C>,
) -> BoxStream<'a, StageItem<C>> {
    Box::pin(stream! {
        if ctx.cancel.is_cancelled() {
            yield StageItem::Stop(Stop::ExternalAbort);
            return;
        }
        let hook_ctx = HookCtx::new(ctx.cancel).with_usage(ctx.usage);
        // hook timeout → default decision = false (계속 진행, 추가 8).
        let decision = timeout(
            ctx.config.hook_deadline,
            ctx.hooks.should_stop(&hook_ctx),
        )
        .await
        .unwrap_or(false);
        if decision {
            yield StageItem::Stop(Stop::StopAfterTurn);
        }
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use async_trait::async_trait;
    use fug_types::{AgentMessage, Committed, LlmMessage, NoCustom};

    use crate::hooks::KernelHooks;
    use crate::stage::drive_stage;
    use crate::testing::StageHarness;

    use super::*;

    /// should_stop = false (default).
    struct AllowHooks;
    #[async_trait]
    impl KernelHooks<NoCustom> for AllowHooks {
        async fn convert_to_llm(
            &self,
            _msgs: &[Committed<AgentMessage<NoCustom>>],
            _ctx: &HookCtx<'_>,
        ) -> Vec<LlmMessage> {
            Vec::new()
        }
    }

    /// should_stop = true override.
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

    /// should_stop 이 무한 sleep — hook_deadline timeout 시뮬.
    struct SlowStopHooks;
    #[async_trait]
    impl KernelHooks<NoCustom> for SlowStopHooks {
        async fn convert_to_llm(
            &self,
            _msgs: &[Committed<AgentMessage<NoCustom>>],
            _ctx: &HookCtx<'_>,
        ) -> Vec<LlmMessage> {
            Vec::new()
        }
        async fn should_stop(&self, _ctx: &HookCtx<'_>) -> bool {
            tokio::time::sleep(Duration::from_secs(365 * 24 * 3600)).await;
            true
        }
    }

    #[tokio::test]
    async fn check_should_stop_hook_false_natural_end() {
        // ζ-5b: default hook (false) → 자연 종료.
        let (harness, _events_rx, _commits_rx) = StageHarness::with_hooks(AllowHooks);
        let mut state: RunState<NoCustom> = RunState::new();
        let ctx = harness.ctx();

        let result = drive_stage(
            check_should_stop(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        assert!(matches!(result, Ok(())));
    }

    #[tokio::test]
    async fn check_should_stop_hook_true_yields_stop_after_turn() {
        // ζ-5b: hook true → Stop::StopAfterTurn (Hard — A3 가 큐 무시).
        let (harness, _events_rx, _commits_rx) = StageHarness::with_hooks(StopAfterHooks);
        let mut state: RunState<NoCustom> = RunState::new();
        let ctx = harness.ctx();

        let result = drive_stage(
            check_should_stop(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        assert!(matches!(result, Err(Stop::StopAfterTurn)));
    }

    #[tokio::test(start_paused = true)]
    async fn check_should_stop_hook_timeout_falls_back_to_false() {
        // ζ-5b: SlowStopHooks 의 무한 sleep → hook_deadline timeout → default false.
        // 결과: 자연 종료 (Stop 발사 안 함).
        let (mut harness, _events_rx, _commits_rx) = StageHarness::with_hooks(SlowStopHooks);
        harness.config.hook_deadline = Duration::from_millis(50);
        let mut state: RunState<NoCustom> = RunState::new();
        let ctx = harness.ctx();

        let result = drive_stage(
            check_should_stop(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        assert!(matches!(result, Ok(())));
    }

    #[tokio::test]
    async fn check_should_stop_cancel_pre_yields_external_abort() {
        // ζ-5b: 진입 전 cancel → Stop::ExternalAbort.
        let (harness, _events_rx, _commits_rx) = StageHarness::with_hooks(AllowHooks);
        let mut state: RunState<NoCustom> = RunState::new();
        harness.cancel.cancel();
        let ctx = harness.ctx();

        let result = drive_stage(
            check_should_stop(&mut state, &ctx),
            &harness.events_tx,
            &harness.commits_tx,
        )
        .await;

        assert!(matches!(result, Err(Stop::ExternalAbort)));
    }
}
