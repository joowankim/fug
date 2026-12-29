//! Tool-Stage (Level C) — `process_tool_call` + C1~C6 typestate chain helper.
//!
//! Tool-Stage 6 개 helper (resolve / validate / before_hook / execute / after_hook /
//! finalize) + typestate transition method (`UnvalidatedCall::validate` 등).
//!
//! # Tool-Stage 작성 표준 (B5 `tool_batch` 가 본 모듈 호출 모양 학습할 자리)
//!
//! Turn-Stage (Level B, `stage::turn`) 와 *대비*:
//!
//! ## 1. Stop 발사 금지
//!
//! Tool-Stage 6 개 어느 것도 `Stop` variant 를 반환하지 *않는다*. 모든 실패는
//! `ToolError` track 으로 합류해 C6 `finalize` 에서 `ToolResult { is_error: true }`
//! 로 데이터화. Stop 발사는 *B5 의 일* (e.g. cancel 전체 batch 중단 시
//! `Stop::ExternalAbort`).
//!
//! ## 2. 순서 강제는 typestate (I9)
//!
//! C2 (validate) → C3 (check_permission) → C4 (execute) 의 *순서* 가 self-소비
//! transition 메서드로 강제. `ValidatedCall<Value>` 의 `execute` 메서드 *부재* +
//! `PermittedCall<Value>` 의 `check_permission` 메서드 *부재* 가 컴파일 거부.
//!
//! ## 3. deadline + cancel 표준
//!
//! - C3 `ValidatedCall::check_permission` / C5 `apply_after_hook`:
//!   `hook_deadline` 적용.
//! - C4 `PermittedCall::execute`: `tool_deadline` 적용 + cancel branch 의
//!   `cancel_grace` (grace 내 완료 시 결과 통과, 초과 시 future leak + Cancelled).
//! - `biased;` 로 cancel branch 우선 — 동시 발생 시 cancel 이 timeout 보다 우선.
//!
//! ## 4. errors-as-data (I6)
//!
//! `ToolError` 6 variant 가 *모두* C6 에서 `ToolResult { is_error: true, details:
//! 구조화 JSON }` 로 합류. `panic!` 금지 — programmer-error 예외 (Value→String
//! round-trip 실패 등 `.expect`).

use std::sync::Arc;

use fug_types::{CustomMsg, ToolCallId, ToolError, ToolResult};
use serde_json::Value;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use crate::config::KernelConfig;
use crate::hooks::{HookCtx, KernelHooks};
use crate::tool::{ToolExecCtx, ToolRegistry};
use crate::typestate::call::UnvalidatedCall;
use crate::usage::TokenUsageState;

mod after_hook;
mod before_hook;
mod execute;
mod finalize;
mod resolve;
mod validate;

/// `process_tool_call` 의 공용 reference 묶음.
///
/// B5 `tool_batch` 가 batch 단위로 *한 번 조립* 후 각 toolCall 마다
/// `process_tool_call(call, id, &ctx)` 로 재사용. 단일 lifetime `'a` 로 kernel
/// actor task 의 수명에 묶임 — `StageCtx` 와 동일 패턴.
///
/// pub fields — kernel/driver 가 자유 조립. struct literal 사용.
///
/// # 예시 (시그니처 컴파일 확인용)
///
/// ```rust,no_run
/// # use async_trait::async_trait;
/// # use fug_kernel::{
/// #     fresh_usage_arc, EchoTool, HookCtx, KernelConfig, KernelHooks, ProcessToolCtx,
/// #     ToolRegistry,
/// # };
/// # use fug_types::{AgentMessage, Committed, LlmMessage, NoCustom};
/// # use tokio_util::sync::CancellationToken;
/// # struct StubHooks;
/// # #[async_trait]
/// # impl KernelHooks<NoCustom> for StubHooks {
/// #     async fn convert_to_llm(
/// #         &self, _: &[Committed<AgentMessage<NoCustom>>], _: &HookCtx<'_>,
/// #     ) -> Vec<LlmMessage> { Vec::new() }
/// # }
/// let mut registry = ToolRegistry::new();
/// registry.register(EchoTool);
/// let hooks = StubHooks;
/// let config = KernelConfig::new();
/// let cancel = CancellationToken::new();
/// let ctx = ProcessToolCtx::<NoCustom> {
///     registry: &registry,
///     hooks: &hooks,
///     config: &config,
///     cancel: &cancel,
///     usage: &fresh_usage_arc(),
/// };
/// assert!(!ctx.cancel.is_cancelled());
/// ```
pub struct ProcessToolCtx<'a, C: CustomMsg> {
    /// tool name → ErasedTool lookup.
    pub registry: &'a ToolRegistry,
    /// before_tool / after_tool / convert_to_llm 등 결정점 callback.
    pub hooks: &'a dyn KernelHooks<C>,
    /// hook_deadline / tool_deadline / cancel_grace_period.
    pub config: &'a KernelConfig,
    /// abort 신호 — C3/C4/C5 가 honor.
    pub cancel: &'a CancellationToken,
    /// FUG-66 — kernel actor의 token usage state. hook 자리에서 `HookCtx::with_usage`로
    /// 주입되어 driver가 현재 context 사용량을 조회할 수 있다.
    pub usage: &'a Arc<RwLock<TokenUsageState>>,
}

impl<'a, C: CustomMsg> From<&'a crate::stage::StageCtx<'a, C>> for ProcessToolCtx<'a, C> {
    /// `StageCtx` 의 5 필드 (registry / hooks / config / cancel / usage) 를 그대로 mapping.
    /// B5 `tool_batch` 의 toolCall 마다 `ProcessToolCtx::from(ctx)` 한 줄로 조립.
    fn from(stage_ctx: &'a crate::stage::StageCtx<'a, C>) -> Self {
        Self {
            registry: stage_ctx.tools,
            hooks: stage_ctx.hooks,
            config: stage_ctx.config,
            cancel: stage_ctx.cancel,
            usage: stage_ctx.usage,
        }
    }
}

/// C5 의 결과 — `after_tool` hook override 가 반영된 정규화 형태.
///
/// `pub(crate)` — `stage::tool` 트리 안에서만 사용. process_tool_call 의 success
/// track 내부 type 으로, 외부로 노출되지 않음 (C6 finalize 가 `ToolResult` 로 합류).
pub(crate) struct MaybeOverriddenResult {
    pub details: Value,
    pub is_error: bool,
}

/// `ValidatedCall<Value>` / `PermittedCall<Value>` 의 args 를 JSON string 으로
/// 직렬화. typestate invariant: args 가 *이미 검증된* `Value` (`validate_args`
/// round-trip 결과) → 직렬화 실패 = programmer error.
pub(super) fn validated_args_to_json(args: &Value) -> String {
    serde_json::to_string(args).expect("validated Value round-trips to String")
}

/// 한 toolCall 의 전체 흐름 (C1~C6).
///
/// design ref: `docs/concept/04-stages.md § Level C`.
///
/// *Stop 을 발사하지 않는다*. 모든 실패는 `ToolResult { is_error: true }` 로
/// 데이터화 (I6 errors-as-data). typestate transition (C2~C4) 이 self 소비라
/// *건너뛴 호출이 컴파일 거부* (I9).
///
/// # 흐름
///
/// 1. C1 resolve: `tool_name` → `&dyn ErasedTool` (`NotFound` 가능).
/// 2. C2 validate: raw JSON → `ValidatedCall<Value>` (`InvalidArgs` 가능).
/// 3. C3 check_permission: `before_tool` hook → `PermittedCall<Value>`
///    (`Blocked` / `Cancelled` 가능).
/// 4. C4 execute: tool 실행 → `Value` (`Execution` / `Timeout` / `Cancelled`).
/// 5. C5 apply_after_hook: `after_tool` override → `MaybeOverriddenResult`.
/// 6. C6 finalize: success/error 합류 → `ToolResult<Value>`.
///
/// # 예시 (시그니처 + 호출 모양 — mock 도구와 함께)
///
/// ```rust,no_run
/// # use async_trait::async_trait;
/// # use fug_kernel::{
/// #     fresh_usage_arc, process_tool_call, EchoTool, HookCtx, KernelConfig, KernelHooks,
/// #     ProcessToolCtx, ToolRegistry, UnvalidatedCall,
/// # };
/// # use fug_types::{AgentMessage, Committed, LlmMessage, NoCustom, ToolCallId};
/// # use tokio_util::sync::CancellationToken;
/// # struct StubHooks;
/// # #[async_trait]
/// # impl KernelHooks<NoCustom> for StubHooks {
/// #     async fn convert_to_llm(
/// #         &self, _: &[Committed<AgentMessage<NoCustom>>], _: &HookCtx<'_>,
/// #     ) -> Vec<LlmMessage> { Vec::new() }
/// # }
/// # async fn flow() {
/// let mut registry = ToolRegistry::new();
/// registry.register(EchoTool);
/// let hooks = StubHooks;
/// let config = KernelConfig::new();
/// let cancel = CancellationToken::new();
/// let ctx = ProcessToolCtx::<NoCustom> {
///     registry: &registry,
///     hooks: &hooks,
///     config: &config,
///     cancel: &cancel,
///     usage: &fresh_usage_arc(),
/// };
/// let call = UnvalidatedCall {
///     tool_name: "echo".into(),
///     raw_args: "{}".into(),
/// };
/// let id = ToolCallId("c_1".into());
/// let result = process_tool_call(call, id, &ctx).await;
/// assert!(!result.is_error);
/// # }
/// ```
pub async fn process_tool_call<C: CustomMsg>(
    call: UnvalidatedCall,
    call_id: ToolCallId,
    ctx: &ProcessToolCtx<'_, C>,
) -> ToolResult<Value> {
    let track = run_success_track(call, &call_id, ctx).await;
    finalize::finalize(call_id, track)
}

/// success track — C1~C5. 어느 단계든 Err 시 `?` 가 단락해 C6 가 합류.
async fn run_success_track<C: CustomMsg>(
    call: UnvalidatedCall,
    call_id: &ToolCallId,
    ctx: &ProcessToolCtx<'_, C>,
) -> Result<MaybeOverriddenResult, ToolError> {
    let tool_exec_ctx = ToolExecCtx::new(ctx.cancel, call_id);
    let hook_ctx = HookCtx::new(ctx.cancel).with_usage(ctx.usage);

    let tool = resolve::resolve(ctx.registry, &call.tool_name)?; // C1
    // FUG-64 — C5 의 `apply_after_hook` 이 per-tool 정책 결정 자리에서 `tool_name`
    // 인지. `call` 은 C2 에서 소비되므로 registry-borrowed `tool.name()` 를 capture.
    let tool_name = tool.name();
    let validated = call.validate(tool)?; // C2
    let permitted = validated
        .check_permission(ctx.hooks, &hook_ctx, ctx.config.permission_deadline)
        .await?; // C3
    let details = permitted
        .execute(
            tool,
            &tool_exec_ctx,
            ctx.config.tool_deadline,
            ctx.config.cancel_grace_period,
        )
        .await?; // C4
    let maybe = after_hook::apply_after_hook(tool_name, details, call_id, ctx).await; // C5
    Ok(maybe)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use async_trait::async_trait;
    use serde_json::{json, Value};

    use fug_types::{
        AgentMessage, BlockReason, Committed, LlmMessage, NoCustom, ToolError, ToolResultOverride,
    };

    use crate::hooks::ToolCallView;
    use crate::testing::{fresh_process_env, fresh_usage_arc, EchoTool, MockTool};

    use super::*;

    // 기본 통과 hook.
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

    struct DenyHooks;
    #[async_trait]
    impl KernelHooks<NoCustom> for DenyHooks {
        async fn convert_to_llm(
            &self,
            _msgs: &[Committed<AgentMessage<NoCustom>>],
            _ctx: &HookCtx<'_>,
        ) -> Vec<LlmMessage> {
            Vec::new()
        }
        async fn before_tool(
            &self,
            _call: &ToolCallView<'_>,
            _ctx: &HookCtx<'_>,
        ) -> Option<BlockReason> {
            Some(BlockReason::PolicyViolation)
        }
    }

    struct OverrideAfterHooks {
        over: ToolResultOverride,
    }
    #[async_trait]
    impl KernelHooks<NoCustom> for OverrideAfterHooks {
        async fn convert_to_llm(
            &self,
            _msgs: &[Committed<AgentMessage<NoCustom>>],
            _ctx: &HookCtx<'_>,
        ) -> Vec<LlmMessage> {
            Vec::new()
        }
        async fn after_tool(
            &self,
            _tool_name: &str,
            _result: &ToolResult<Value>,
            _ctx: &HookCtx<'_>,
        ) -> Option<ToolResultOverride> {
            Some(self.over.clone())
        }
    }

    fn echo_call() -> UnvalidatedCall {
        UnvalidatedCall {
            tool_name: "echo".into(),
            raw_args: r#"{"k":"v"}"#.into(),
        }
    }

    #[tokio::test]
    async fn process_tool_call_echo_success_returns_args() {
        // arrange
        let (mut registry, config, cancel, id) = fresh_process_env();
        registry.register(EchoTool);
        let hooks = AllowHooks;
        let ctx = ProcessToolCtx::<NoCustom> {
            registry: &registry,
            hooks: &hooks,
            config: &config,
            cancel: &cancel,
            usage: &fresh_usage_arc(),
        };

        // act
        let result = process_tool_call(echo_call(), id, &ctx).await;

        // assert
        assert!(!result.is_error);
        assert_eq!(json!({"k": "v"}), result.details);
    }

    #[tokio::test]
    async fn process_tool_call_unregistered_tool_yields_not_found_result() {
        // arrange — registry 비어있음.
        let (registry, config, cancel, id) = fresh_process_env();
        let hooks = AllowHooks;
        let ctx = ProcessToolCtx::<NoCustom> {
            registry: &registry,
            hooks: &hooks,
            config: &config,
            cancel: &cancel,
            usage: &fresh_usage_arc(),
        };

        // act
        let result = process_tool_call(echo_call(), id, &ctx).await;

        // assert — Stop 안 함, is_error=true + structured details.
        assert!(result.is_error);
        assert_eq!(json!({"error": "not_found", "name": "echo"}), result.details);
    }

    #[tokio::test]
    async fn process_tool_call_invalid_args_yields_invalid_args_result() {
        // arrange — typed tool (u32 args) + malformed JSON.
        let tool: MockTool<u32, u32> =
            MockTool::new("strict", |a: u32| async move { Ok::<u32, ToolError>(a) });
        let (mut registry, config, cancel, id) = fresh_process_env();
        registry.register(tool);
        let hooks = AllowHooks;
        let ctx = ProcessToolCtx::<NoCustom> {
            registry: &registry,
            hooks: &hooks,
            config: &config,
            cancel: &cancel,
            usage: &fresh_usage_arc(),
        };
        let call = UnvalidatedCall {
            tool_name: "strict".into(),
            raw_args: r#""not a number""#.into(),
        };

        // act
        let result = process_tool_call(call, id, &ctx).await;

        // assert
        assert!(result.is_error);
        assert_eq!("invalid_args", result.details["error"]);
    }

    #[tokio::test]
    async fn process_tool_call_blocked_by_hook_yields_blocked_result() {
        // arrange — hook 이 deny.
        let (mut registry, config, cancel, id) = fresh_process_env();
        registry.register(EchoTool);
        let hooks = DenyHooks;
        let ctx = ProcessToolCtx::<NoCustom> {
            registry: &registry,
            hooks: &hooks,
            config: &config,
            cancel: &cancel,
            usage: &fresh_usage_arc(),
        };

        // act
        let result = process_tool_call(echo_call(), id, &ctx).await;

        // assert
        assert!(result.is_error);
        assert_eq!("blocked", result.details["error"]);
        assert_eq!("policy_violation", result.details["reason"]);
    }

    #[tokio::test]
    async fn process_tool_call_tool_execution_error_yields_execution_result() {
        // arrange — handler 가 Err(Execution) 반환.
        let tool: MockTool<Value, Value> = MockTool::new("fail", |_a| async move {
            Err::<Value, _>(ToolError::Execution {
                msg: "boom".into(),
            })
        });
        let (mut registry, config, cancel, id) = fresh_process_env();
        registry.register(tool);
        let hooks = AllowHooks;
        let ctx = ProcessToolCtx::<NoCustom> {
            registry: &registry,
            hooks: &hooks,
            config: &config,
            cancel: &cancel,
            usage: &fresh_usage_arc(),
        };
        let call = UnvalidatedCall {
            tool_name: "fail".into(),
            raw_args: "{}".into(),
        };

        // act
        let result = process_tool_call(call, id, &ctx).await;

        // assert
        assert!(result.is_error);
        assert_eq!("execution", result.details["error"]);
        assert_eq!("boom", result.details["msg"]);
    }

    #[tokio::test(start_paused = true)]
    async fn process_tool_call_tool_timeout_yields_timeout_result() {
        // arrange — 1y sleep + 짧은 tool_deadline.
        let tool: MockTool<Value, Value> = MockTool::new("slow", |a: Value| async move {
            tokio::time::sleep(Duration::from_secs(365 * 24 * 3600)).await;
            Ok::<Value, ToolError>(a)
        });
        let (mut registry, mut config, cancel, id) = fresh_process_env();
        registry.register(tool);
        let hooks = AllowHooks;
        config.tool_deadline = Duration::from_millis(50);
        let ctx = ProcessToolCtx::<NoCustom> {
            registry: &registry,
            hooks: &hooks,
            config: &config,
            cancel: &cancel,
            usage: &fresh_usage_arc(),
        };
        let call = UnvalidatedCall {
            tool_name: "slow".into(),
            raw_args: "{}".into(),
        };

        // act
        let result = process_tool_call(call, id, &ctx).await;

        // assert
        assert!(result.is_error);
        assert_eq!("timeout", result.details["error"]);
    }

    #[tokio::test(start_paused = true)]
    async fn process_tool_call_cancel_exceeds_grace_yields_cancelled_result() {
        // arrange — cancel pre-set + slow tool > grace.
        let tool: MockTool<Value, Value> = MockTool::new("slow", |a: Value| async move {
            tokio::time::sleep(Duration::from_secs(365 * 24 * 3600)).await;
            Ok::<Value, ToolError>(a)
        });
        let (mut registry, mut config, cancel, id) = fresh_process_env();
        registry.register(tool);
        let hooks = AllowHooks;
        config.cancel_grace_period = Duration::from_millis(50);
        cancel.cancel();
        let ctx = ProcessToolCtx::<NoCustom> {
            registry: &registry,
            hooks: &hooks,
            config: &config,
            cancel: &cancel,
            usage: &fresh_usage_arc(),
        };
        let call = UnvalidatedCall {
            tool_name: "slow".into(),
            raw_args: "{}".into(),
        };

        // act
        let result = process_tool_call(call, id, &ctx).await;

        // assert
        assert!(result.is_error);
        assert_eq!("cancelled", result.details["error"]);
    }

    #[tokio::test]
    async fn process_tool_call_after_hook_override_applied() {
        // arrange — Echo 성공 + after_hook 이 details/is_error override.
        let (mut registry, config, cancel, id) = fresh_process_env();
        registry.register(EchoTool);
        let hooks = OverrideAfterHooks {
            over: ToolResultOverride {
                details: r#"{"redacted": true}"#.into(),
                is_error: true,
            },
        };
        let ctx = ProcessToolCtx::<NoCustom> {
            registry: &registry,
            hooks: &hooks,
            config: &config,
            cancel: &cancel,
            usage: &fresh_usage_arc(),
        };

        // act
        let result = process_tool_call(echo_call(), id, &ctx).await;

        // assert — override 가 적용된 details/is_error.
        assert!(result.is_error);
        assert_eq!(json!({"redacted": true}), result.details);
    }
}
