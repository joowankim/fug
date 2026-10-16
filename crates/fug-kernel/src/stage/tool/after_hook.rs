//! C5 Tool-Stage — `after_tool` hook 결과 override.
//!
//! design ref: `docs/concept/04-stages.md § C5 after_hook`.
//!
//! `apply_after_hook` 자유 fn — execute 의 success track 위에서만 호출.
//! hook 의 `Option<ToolResultOverride>` 결정을 `MaybeOverriddenResult` 로 정규화.
//! hook deadline 초과 → default (override 없음, preliminary 통과).
//! cancel 발동 → *override 만 포기*, preliminary 통과 (디자인 결정 6 — successful
//! execution 결과 보존).
//!
//! `tool_name` 인자 (FUG-64) — `run_success_track` 의 caller `call.tool_name`
//! 전파. hook 은 *어떤 tool 의 결과인지* 알아야 per-tool override 정책 적용 가능.

use fug_types::{CustomMsg, ToolCallId, ToolResult};
use serde_json::Value;

use crate::hooks::HookCtx;
use crate::stage::tool::{MaybeOverriddenResult, ProcessToolCtx};

/// C5 Tool-Stage — hook override 적용 후 정규화 결과 반환.
///
/// 실패 없음 — hook timeout / cancel 모두 *default 통과* 의미. C6 finalize 가
/// 합류해 최종 ToolResult 생성.
///
/// # Required practices
///
/// - cancel 발동 시 preliminary 결과 통과 — *override 만 포기*, tool 결과 자체는
///   LLM 에 노출 (디버깅 정보 보존). 일관성보다 정보 보존 우선.
/// - hook 의 override.details 가 *malformed JSON* 이면 fall back 으로
///   `Value::String(raw)` — LLM 에 *raw 문자열* 로라도 전달 (정보 손실 회피).
pub(super) async fn apply_after_hook<C: CustomMsg>(
    tool_name: &str,
    details: Value,
    call_id: &ToolCallId,
    ctx: &ProcessToolCtx<'_, C>,
) -> MaybeOverriddenResult {
    let preliminary = ToolResult {
        call_id: call_id.clone(),
        details,
        is_error: false,
    };
    let hook_ctx = HookCtx::new(ctx.cancel).with_usage(ctx.usage);

    let override_opt = tokio::select! {
        biased;
        _ = ctx.cancel.cancelled() => None,
        d = tokio::time::timeout(ctx.config.hook_deadline, ctx.hooks.after_tool(tool_name, &preliminary, &hook_ctx)) => d.unwrap_or_default(),
    };

    match override_opt {
        Some(over) => {
            // override.details 는 raw JSON string — parse 실패 시 String value 로 fall back.
            let parsed: Value = serde_json::from_str(&over.details)
                .unwrap_or(Value::String(over.details));
            MaybeOverriddenResult {
                details: parsed,
                is_error: over.is_error,
            }
        }
        None => MaybeOverriddenResult {
            details: preliminary.details,
            is_error: false,
        },
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use async_trait::async_trait;
    use serde_json::json;
    use tokio::sync::RwLock;

    use fug_types::{AgentMessage, Committed, LlmMessage, NoCustom, ToolResultOverride};

    use crate::config::KernelConfig;
    use crate::hooks::KernelHooks;
    use crate::testing::fresh_exec_pair;
    use crate::tool::ToolRegistry;
    use crate::usage::TokenUsageState;

    use super::*;

    /// FUG-66 — `apply_after_hook` test에서 `ProcessToolCtx` 조립을 위해 `hook_deadline`만
    /// 다른 `KernelConfig`를 만든다. caller가 5 binding 직접 만든 후 literal로 ctx 조립.
    fn config_with_deadline(deadline: Duration) -> KernelConfig {
        let mut config = KernelConfig::new();
        config.hook_deadline = deadline;
        config
    }

    fn fresh_usage() -> Arc<RwLock<TokenUsageState>> {
        Arc::new(RwLock::new(TokenUsageState::default()))
    }

    struct PassthroughHooks;
    #[async_trait]
    impl KernelHooks<NoCustom> for PassthroughHooks {
        async fn convert_to_llm(
            &self,
            _msgs: &[Committed<AgentMessage<NoCustom>>],
            _ctx: &HookCtx<'_>,
        ) -> Vec<LlmMessage> {
            Vec::new()
        }
    }

    struct OverrideHooks {
        override_value: ToolResultOverride,
    }
    #[async_trait]
    impl KernelHooks<NoCustom> for OverrideHooks {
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
            _result: &ToolResult<serde_json::Value>,
            _ctx: &HookCtx<'_>,
        ) -> Option<ToolResultOverride> {
            Some(self.override_value.clone())
        }
    }

    struct SlowAfterHooks;
    #[async_trait]
    impl KernelHooks<NoCustom> for SlowAfterHooks {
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
            _result: &ToolResult<serde_json::Value>,
            _ctx: &HookCtx<'_>,
        ) -> Option<ToolResultOverride> {
            tokio::time::sleep(Duration::from_secs(365 * 24 * 3600)).await;
            unreachable!("slow hook should be cut off by deadline")
        }
    }

    /// FUG-64 — `apply_after_hook` 가 caller 의 `tool_name` 을 hook 으로 전파하는지
    /// 검증하는 capture 자리. `Arc<Mutex<Option<String>>>` 에 마지막 진입 `tool_name`
    /// 기록.
    struct CaptureToolNameHooks {
        last_tool_name: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    }
    #[async_trait]
    impl KernelHooks<NoCustom> for CaptureToolNameHooks {
        async fn convert_to_llm(
            &self,
            _msgs: &[Committed<AgentMessage<NoCustom>>],
            _ctx: &HookCtx<'_>,
        ) -> Vec<LlmMessage> {
            Vec::new()
        }
        async fn after_tool(
            &self,
            tool_name: &str,
            _result: &ToolResult<serde_json::Value>,
            _ctx: &HookCtx<'_>,
        ) -> Option<ToolResultOverride> {
            *self.last_tool_name.lock().unwrap() = Some(tool_name.to_string());
            None
        }
    }

    #[tokio::test]
    async fn apply_after_hook_passes_preliminary_when_hook_returns_none() {
        // arrange
        let hooks = PassthroughHooks;
        let hooks_dyn: &dyn KernelHooks<NoCustom> = &hooks;
        let (cancel, id) = fresh_exec_pair("c1");
        let registry = ToolRegistry::new();
        let config = config_with_deadline(Duration::from_secs(5));
        let usage = fresh_usage();
        let ctx = ProcessToolCtx::<NoCustom> {
            registry: &registry,
            hooks: hooks_dyn,
            config: &config,
            cancel: &cancel,
            usage: &usage,
        };

        // act
        let result = apply_after_hook("echo", json!({"echo": "v"}), &id, &ctx).await;

        // assert — override 없음, preliminary 통과.
        assert_eq!(json!({"echo": "v"}), result.details);
        assert!(!result.is_error);
    }

    #[tokio::test]
    async fn apply_after_hook_applies_override_when_hook_returns_some() {
        // arrange — override 가 details/is_error 둘 다 교체.
        let hooks = OverrideHooks {
            override_value: ToolResultOverride {
                details: r#"{"redacted": true}"#.into(),
                is_error: true,
            },
        };
        let hooks_dyn: &dyn KernelHooks<NoCustom> = &hooks;
        let (cancel, id) = fresh_exec_pair("c1");
        let registry = ToolRegistry::new();
        let config = config_with_deadline(Duration::from_secs(5));
        let usage = fresh_usage();
        let ctx = ProcessToolCtx::<NoCustom> {
            registry: &registry,
            hooks: hooks_dyn,
            config: &config,
            cancel: &cancel,
            usage: &usage,
        };

        // act
        let result = apply_after_hook("echo", json!({"original": "v"}), &id, &ctx).await;

        // assert
        assert_eq!(json!({"redacted": true}), result.details);
        assert!(result.is_error);
    }

    #[tokio::test(start_paused = true)]
    async fn apply_after_hook_falls_back_to_preliminary_on_hook_timeout() {
        // arrange — SlowAfterHooks 가 deadline 초과 → default 통과.
        let hooks = SlowAfterHooks;
        let hooks_dyn: &dyn KernelHooks<NoCustom> = &hooks;
        let (cancel, id) = fresh_exec_pair("c1");
        let registry = ToolRegistry::new();
        let config = config_with_deadline(Duration::from_millis(50));
        let usage = fresh_usage();
        let ctx = ProcessToolCtx::<NoCustom> {
            registry: &registry,
            hooks: hooks_dyn,
            config: &config,
            cancel: &cancel,
            usage: &usage,
        };

        // act
        let result = apply_after_hook("echo", json!({"original": "v"}), &id, &ctx).await;

        // assert — override 없이 preliminary 통과.
        assert_eq!(json!({"original": "v"}), result.details);
        assert!(!result.is_error);
    }

    #[tokio::test]
    async fn apply_after_hook_falls_back_to_preliminary_on_cancel() {
        // arrange — cancel 이 pre-set. 디자인 결정 6: cancel = override 만 포기,
        // preliminary tool 결과는 LLM 에 노출.
        let hooks = SlowAfterHooks; // hook 자체는 안 호출되도록
        let hooks_dyn: &dyn KernelHooks<NoCustom> = &hooks;
        let (cancel, id) = fresh_exec_pair("c1");
        cancel.cancel();
        let registry = ToolRegistry::new();
        let config = config_with_deadline(Duration::from_secs(60));
        let usage = fresh_usage();
        let ctx = ProcessToolCtx::<NoCustom> {
            registry: &registry,
            hooks: hooks_dyn,
            config: &config,
            cancel: &cancel,
            usage: &usage,
        };

        // act
        let result = apply_after_hook("echo", json!({"original": "v"}), &id, &ctx).await;

        // assert
        assert_eq!(json!({"original": "v"}), result.details);
        assert!(!result.is_error);
    }

    #[tokio::test]
    async fn apply_after_hook_falls_back_to_string_value_on_malformed_override_json() {
        // arrange — override.details 가 malformed JSON. fall back: Value::String.
        let hooks = OverrideHooks {
            override_value: ToolResultOverride {
                details: "this is not json {".into(),
                is_error: false,
            },
        };
        let hooks_dyn: &dyn KernelHooks<NoCustom> = &hooks;
        let (cancel, id) = fresh_exec_pair("c1");
        let registry = ToolRegistry::new();
        let config = config_with_deadline(Duration::from_secs(5));
        let usage = fresh_usage();
        let ctx = ProcessToolCtx::<NoCustom> {
            registry: &registry,
            hooks: hooks_dyn,
            config: &config,
            cancel: &cancel,
            usage: &usage,
        };

        // act
        let result = apply_after_hook("echo", json!({"original": "v"}), &id, &ctx).await;

        // assert — Value::String(raw) 로 fall back.
        assert_eq!(Value::String("this is not json {".into()), result.details);
        assert!(!result.is_error);
    }

    /// FUG-64 — caller 의 `tool_name` 인자가 hook 으로 전파되는 회귀. per-tool 정책
    /// (output cap 등) 진입 자리의 기본 invariant.
    #[tokio::test]
    async fn apply_after_hook_passes_tool_name_to_hook() {
        // arrange — `tool_name = "bash"` 진입 + capture hook 보유.
        let captured = std::sync::Arc::new(std::sync::Mutex::new(None));
        let hooks = CaptureToolNameHooks {
            last_tool_name: captured.clone(),
        };
        let hooks_dyn: &dyn KernelHooks<NoCustom> = &hooks;
        let (cancel, id) = fresh_exec_pair("c1");
        let registry = ToolRegistry::new();
        let config = config_with_deadline(Duration::from_secs(5));
        let usage = fresh_usage();
        let ctx = ProcessToolCtx::<NoCustom> {
            registry: &registry,
            hooks: hooks_dyn,
            config: &config,
            cancel: &cancel,
            usage: &usage,
        };

        // act
        let _ = apply_after_hook("bash", json!({"stdout": "ok"}), &id, &ctx).await;

        // assert — hook 이 받은 `tool_name` = caller 가 전달한 값.
        assert_eq!(Some("bash".to_string()), *captured.lock().unwrap());
    }
}
