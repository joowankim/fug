//! C3 Tool-Stage — `before_tool` hook 권한 검사.
//!
//! design ref: `docs/concept/04-stages.md § C3 before_hook`.
//!
//! `ValidatedCall<Value>::check_permission` transition 메서드 — self 소비.
//! `KernelHooks::before_tool` 의 `Option<BlockReason>` 반환을 `ToolError::Blocked`
//! 로 매핑. hook deadline 초과 → *default 허용* (defensive-design 항목 8).
//! cancel 발동 → `ToolError::Cancelled` (defensive-design 항목 5).

use std::time::Duration;

use fug_types::{CustomMsg, ToolError};
use serde_json::Value;

use crate::hooks::{HookCtx, KernelHooks, ToolCallView};
use crate::typestate::call::{PermittedCall, ValidatedCall};

impl ValidatedCall<Value> {
    /// C3 Tool-Stage — `before_tool` hook 권한 검사 통과 시 `PermittedCall<Value>`.
    ///
    /// hook 의 `Option<BlockReason>` 반환을 `ToolError::Blocked` 로 매핑.
    /// hook 호출은 `hook_deadline` 안에서 wrap — 초과 시 *default = None* (허용).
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
        hook_deadline: Duration,
    ) -> Result<PermittedCall<Value>, ToolError> {
        let args_json = crate::stage::tool::validated_args_to_json(&self.args);
        let view = ToolCallView::new(&self.tool_name, &args_json);

        let decision = tokio::select! {
            biased;
            _ = hook_ctx.cancel.cancelled() => return Err(ToolError::Cancelled),
            // deadline elapsed → Err(_) → unwrap_or_default = None = default 허용.
            d = tokio::time::timeout(hook_deadline, hooks.before_tool(&view, hook_ctx)) => d.unwrap_or_default(),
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

    use fug_types::{BlockReason, NoCustom};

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
            .check_permission(hooks_dyn, &hook_ctx, Duration::from_secs(1))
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
            .check_permission(hooks_dyn, &hook_ctx, Duration::from_secs(1))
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
    async fn check_permission_treats_hook_timeout_as_allow() {
        // arrange — HangingHooks 가 deadline 초과 → default None (허용).
        // start_paused + auto-advance 로 50ms timer 가 1y sleep 보다 먼저 발화.
        let hooks = HangingHooks;
        let hooks_dyn: &dyn KernelHooks<NoCustom> = &hooks;
        let cancel = CancellationToken::new();
        let hook_ctx = HookCtx::new(&cancel);

        // act
        let result = make_validated()
            .check_permission(hooks_dyn, &hook_ctx, Duration::from_millis(50))
            .await;

        // assert — Ok(PermittedCall) 통과 (deadline 초과 = default 허용).
        assert!(result.is_ok());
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
            .check_permission(hooks_dyn, &hook_ctx, Duration::from_secs(60))
            .await;

        // assert
        assert!(matches!(result, Err(ToolError::Cancelled)));
    }
}
