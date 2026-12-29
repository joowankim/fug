//! C3 Tool-Stage — `before_tool` hook 권한 검사.
//!
//! design ref: `docs/concept/04-stages.md § C3 before_hook`.
//!
//! `ValidatedCall<Value>::check_permission` transition 메서드 — self 소비.
//! `KernelHooks::before_tool` 의 `Option<BlockReason>` 반환을 `ToolError::Blocked`
//! 로 매핑. `permission_deadline` 초과 → *막음* (`BlockReason::PermissionTimeout`).
//! 다른 hook 과 달리 허용으로 넘어가지 않는다 — 허락받지 못한 도구는 실행하지 않는다.
//! cancel 발동 → `ToolError::Cancelled` (defensive-design 항목 5).

use std::time::Duration;

use fug_types::{BlockReason, CustomMsg, ToolError};
use serde_json::Value;

use crate::hooks::{HookCtx, KernelHooks, ToolCallView};
use crate::typestate::call::{PermittedCall, ValidatedCall};

impl ValidatedCall<Value> {
    /// C3 Tool-Stage — `before_tool` hook 권한 검사 통과 시 `PermittedCall<Value>`.
    ///
    /// hook 의 `Option<BlockReason>` 반환을 `ToolError::Blocked` 로 매핑.
    /// `permission_deadline` 이 `Some` 이면 그 시간까지만 기다리고, 초과 시
    /// `BlockReason::PermissionTimeout` 으로 막는다. `None` 이면 답이 올 때까지 기다린다.
    /// cancel 토큰 발동 시 *hook 결정 무시* + `ToolError::Cancelled` 반환.
    ///
    /// # Required practices
    ///
    /// - self 소비 — 두 번째 check_permission 호출이 *컴파일 거부* (I9).
    /// - hook 의 view 는 *정규화된 args_json* (C2 round-trip 결과) — `&self.args`
    ///   를 `serde_json::to_string` 으로 재직렬화 (Value 는 항상 직렬화 가능).
    /// - `biased;` 로 cancel branch 우선 — 동시 발생 시 cancel 먼저.
    pub async fn check_permission<C: CustomMsg>(
        self,
        hooks: &dyn KernelHooks<C>,
        hook_ctx: &HookCtx<'_>,
        permission_deadline: Option<Duration>,
    ) -> Result<PermittedCall<Value>, ToolError> {
        let args_json = crate::stage::tool::validated_args_to_json(&self.args);
        let view = ToolCallView::new(&self.tool_name, &args_json);

        let ask = async {
            let answer = hooks.before_tool(&view, hook_ctx);
            match permission_deadline {
                Some(deadline) => tokio::time::timeout(deadline, answer)
                    .await
                    .unwrap_or(Some(BlockReason::PermissionTimeout)),
                None => answer.await,
            }
        };
        let decision = tokio::select! {
            biased;
            _ = hook_ctx.cancel.cancelled() => return Err(ToolError::Cancelled),
            d = ask => d,
        };

        match decision {
            Some(reason) => Err(ToolError::Blocked { reason }),
            None => Ok(PermittedCall { args: self.args }),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use fug_types::NoCustom;

    use crate::testing::{AllowHooks, BlockBeforeToolHooks, HangingHooks};

    use super::*;

    fn make_validated() -> ValidatedCall<Value> {
        ValidatedCall {
            tool_name: "echo".into(),
            args: json!({"k": "v"}),
        }
    }

    #[tokio::test]
    async fn check_permission_returns_permitted_call_when_hook_allows() {
        // arrange
        let hooks = AllowHooks;
        let hooks_dyn: &dyn KernelHooks<NoCustom> = &hooks;
        let cancel = CancellationToken::new();
        let hook_ctx = HookCtx::new(&cancel);
        let call = make_validated();
        let expected_args = call.args.clone();

        // act
        let result = call
            .check_permission(hooks_dyn, &hook_ctx, Some(Duration::from_secs(1)))
            .await
            .expect("allow path");

        // assert — args 보존.
        assert_eq!(expected_args, result.args);
    }

    #[tokio::test]
    async fn check_permission_returns_blocked_when_hook_denies() {
        // arrange
        let hooks = BlockBeforeToolHooks;
        let hooks_dyn: &dyn KernelHooks<NoCustom> = &hooks;
        let cancel = CancellationToken::new();
        let hook_ctx = HookCtx::new(&cancel);

        // act
        let result = make_validated()
            .check_permission(hooks_dyn, &hook_ctx, Some(Duration::from_secs(1)))
            .await;

        // assert
        assert!(matches!(
            result,
            Err(ToolError::Blocked {
                reason: BlockReason::UserDenied
            })
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn check_permission_blocks_when_permission_deadline_elapses() {
        // arrange — HangingHooks 가 deadline 초과 → 막음.
        // start_paused + auto-advance 로 50ms timer 가 1y sleep 보다 먼저 발화.
        let hooks = HangingHooks;
        let hooks_dyn: &dyn KernelHooks<NoCustom> = &hooks;
        let cancel = CancellationToken::new();
        let hook_ctx = HookCtx::new(&cancel);

        // act
        let result = make_validated()
            .check_permission(hooks_dyn, &hook_ctx, Some(Duration::from_millis(50)))
            .await;

        // assert
        assert!(matches!(
            result,
            Err(ToolError::Blocked {
                reason: BlockReason::PermissionTimeout
            })
        ));
    }

    /// 답이 `DEFAULT_PERMISSION_DEADLINE` 보다 훨씬 늦게 오는 hook.
    struct SlowDenyHooks;

    #[async_trait::async_trait]
    impl KernelHooks<NoCustom> for SlowDenyHooks {
        async fn convert_to_llm(
            &self,
            _msgs: &[fug_types::Committed<fug_types::AgentMessage<NoCustom>>],
            _ctx: &HookCtx<'_>,
        ) -> Vec<fug_types::LlmMessage> {
            Vec::new()
        }

        async fn before_tool(
            &self,
            _call: &ToolCallView<'_>,
            _ctx: &HookCtx<'_>,
        ) -> Option<BlockReason> {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            Some(BlockReason::UserDenied)
        }
    }

    #[tokio::test(start_paused = true)]
    async fn check_permission_without_deadline_waits_for_the_answer() {
        // arrange — 한 시간 뒤에 거절하는 hook + 시간 제한 없음.
        let hooks_dyn: &dyn KernelHooks<NoCustom> = &SlowDenyHooks;
        let cancel = CancellationToken::new();
        let hook_ctx = HookCtx::new(&cancel);

        // act
        let result = make_validated()
            .check_permission(hooks_dyn, &hook_ctx, None)
            .await;

        // assert — 시간 초과가 아니라 hook 이 준 답이 그대로 온다.
        assert!(matches!(
            result,
            Err(ToolError::Blocked {
                reason: BlockReason::UserDenied
            })
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn check_permission_without_deadline_stops_on_cancel() {
        // arrange — 답이 오지 않는 hook + 시간 제한 없음 + 10초 뒤 cancel.
        let hooks_dyn: &dyn KernelHooks<NoCustom> = &HangingHooks;
        let cancel = CancellationToken::new();
        let hook_ctx = HookCtx::new(&cancel);

        // act
        let (result, ()) = tokio::join!(
            make_validated().check_permission(hooks_dyn, &hook_ctx, None),
            async {
                tokio::time::sleep(Duration::from_secs(10)).await;
                cancel.cancel();
            }
        );

        // assert
        assert!(matches!(result, Err(ToolError::Cancelled)));
    }

    #[tokio::test]
    async fn check_permission_returns_cancelled_when_token_signaled() {
        // arrange — cancel 이 *호출 전* 발동 — biased select 가 cancel branch 선택.
        let hooks = HangingHooks;
        let hooks_dyn: &dyn KernelHooks<NoCustom> = &hooks;
        let cancel = CancellationToken::new();
        cancel.cancel();
        let hook_ctx = HookCtx::new(&cancel);

        // act
        let result = make_validated()
            .check_permission(hooks_dyn, &hook_ctx, Some(Duration::from_secs(60)))
            .await;

        // assert
        assert!(matches!(result, Err(ToolError::Cancelled)));
    }
}
