//! `KernelHooks` trait — kernel ↔ driver 결정점 + `HookCtx` / `ToolCallView`.
//!
//! 08-deferred 항목 4 결정: 단일 trait + default impl. `convert_to_llm` 만
//! required (driver 가 *반드시* 작성 — transcript 의 LLM 표현이 driver
//! -specific). 나머지 4 메서드는 default — driver 가 *원하는 것만* override.

use std::sync::Arc;

use async_trait::async_trait;
use fug_types::{
    AgentMessage, BlockReason, Committed, CustomMsg, LlmMessage, ToolResult, ToolResultOverride,
    Usage,
};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use crate::usage::TokenUsageState;

/// kernel pipeline 의 *결정점* callback 집합.
///
/// 03-channels.md "Hooks" — channel 아닌 trait method. 모든 메서드는
/// `KernelConfig::hook_deadline` 적용 받음 — hang 시 default 결정으로 진행.
///
/// # Required practices
///
/// - `convert_to_llm` 은 driver 가 *반드시* 구현 — transcript → LLM message
///   변환은 driver-specific 책임 (어떤 메시지를 LLM 에 노출할지, 어떻게
///   직렬화할지).
/// - 다른 4 메서드는 default 보유 — driver 가 *원하는 것만* override.
/// - hook 안에서 *kernel 의 다른 채널* 에 send 시도하지 않는다 (deadlock 위험).
///   kernel actor 는 hook 호출 동안 다른 명령을 처리할 수 없음.
/// - 장기 작업이 있으면 `ctx.cancel.is_cancelled()` 주기적 확인 — abort 신호 honor.
///
/// # 예시 (driver 측 mock 구현 — 시그니처 컴파일 확인용)
///
/// ```rust,no_run
/// use async_trait::async_trait;
/// use fug_kernel::{HookCtx, KernelHooks};
/// use fug_types::{AgentMessage, Committed, LlmMessage, NoCustom};
///
/// struct MockHooks;
///
/// #[async_trait]
/// impl KernelHooks<NoCustom> for MockHooks {
///     async fn convert_to_llm(
///         &self,
///         _msgs: &[Committed<AgentMessage<NoCustom>>],
///         _ctx: &HookCtx<'_>,
///     ) -> Vec<LlmMessage> {
///         Vec::new()
///     }
/// }
/// ```
#[async_trait]
pub trait KernelHooks<C: CustomMsg>: Send + Sync {
    /// transcript → LLM message 변환. **유일 required** — driver 가 반드시 구현.
    async fn convert_to_llm(
        &self,
        msgs: &[Committed<AgentMessage<C>>],
        ctx: &HookCtx<'_>,
    ) -> Vec<LlmMessage>;

    /// LLM 호출 전 transcript 변환 (예: 메시지 가지치기). Default: passthrough.
    ///
    /// **Cost note**: default 구현은 transcript 전체 `to_vec()` clone — large
    /// transcript 환경 (수백~수천 메시지) 에선 매 turn 마다 deep clone 발생.
    /// 비용 부담 시 driver 가 override 해서 *필요한 자리만* 복제하거나, ζ-4
    /// prototype 작성 후 본 시그니처를 `Cow<'a, [...]>` 로 진화 검토 (현 시점
    /// async-trait + lifetime 결합 위험성 평가 필요).
    async fn transform_context(
        &self,
        transcript: &[Committed<AgentMessage<C>>],
        _ctx: &HookCtx<'_>,
    ) -> Vec<Committed<AgentMessage<C>>> {
        transcript.to_vec()
    }

    /// tool 실행 전 권한 검사. Default: 모두 허용 (`None`).
    async fn before_tool(
        &self,
        _call: &ToolCallView<'_>,
        _ctx: &HookCtx<'_>,
    ) -> Option<BlockReason> {
        None
    }

    /// tool 실행 후 결과 override. Default: 변경 없음 (`None`).
    ///
    /// `tool_name` 은 결과를 만든 tool 의 이름 — `before_tool` 의 [`ToolCallView`]
    /// 와 대칭 자리. driver 가 *어떤 tool 의 결과인지* 알아야 per-tool 정책
    /// (output cap, sanitization 등) 적용 가능 (FUG-64 진입 자리).
    async fn after_tool(
        &self,
        _tool_name: &str,
        _result: &ToolResult<serde_json::Value>,
        _ctx: &HookCtx<'_>,
    ) -> Option<ToolResultOverride> {
        None
    }

    /// turn 종료 시점에 조기 종료할지. Default: `false`.
    async fn should_stop(&self, _ctx: &HookCtx<'_>) -> bool {
        false
    }
}

/// hook 호출 시 전달되는 *공용 컨텍스트*.
///
/// `#[non_exhaustive]` — 후속 필드 (deadline 시작 시각, run_id 등) 추가가
/// 외부 crate 비파괴.
///
/// # 예시
///
/// ```rust,no_run
/// use tokio_util::sync::CancellationToken;
/// use fug_kernel::HookCtx;
///
/// let cancel = CancellationToken::new();
/// let ctx = HookCtx::new(&cancel);
/// assert!(!ctx.cancel.is_cancelled());
/// ```
#[non_exhaustive]
pub struct HookCtx<'a> {
    /// abort 신호.
    pub cancel: &'a CancellationToken,
    /// FUG-66 — kernel actor가 보유한 token usage state. `with_usage`로 주입된 경우에만
    /// `Some`, 아니면 `None`이라 `token_usage()`도 `None`을 반환한다. test fixture는
    /// 주입하지 않아도 무방.
    pub(crate) usage: Option<&'a Arc<RwLock<TokenUsageState>>>,
}

impl<'a> HookCtx<'a> {
    /// 기본 진입점. usage 표면은 비활성 (`None`)으로 시작 — kernel actor가 stage 진입
    /// 시점에 [`with_usage`] chain으로 주입한다.
    ///
    /// [`with_usage`]: HookCtx::with_usage
    pub fn new(cancel: &'a CancellationToken) -> Self {
        Self {
            cancel,
            usage: None,
        }
    }

    /// FUG-66 — kernel actor가 보유한 token usage state를 주입. driver의 hook이
    /// [`token_usage`]로 현재 context 사용량을 조회할 수 있다.
    ///
    /// [`token_usage`]: HookCtx::token_usage
    #[must_use]
    pub fn with_usage(mut self, usage: &'a Arc<RwLock<TokenUsageState>>) -> Self {
        self.usage = Some(usage);
        self
    }

    /// 마지막 turn의 token usage snapshot. `with_usage`로 주입되지 않았거나
    /// LLM 응답이 한 번도 합성되지 않았다면 `None`.
    pub async fn token_usage(&self) -> Option<Usage> {
        let state = self.usage?.read().await;
        Some(Usage {
            input_tokens: state.last_input_tokens?,
            output_tokens: state.last_output_tokens?,
        })
    }
}

/// `before_tool` 에 넘기는 *검증 후 erased view*.
///
/// hook 은 *어떤 tool 인지* 알 필요만 있고 *typed args* 는 알 필요 없다 (정책
/// 결정용). 따라서 `ValidatedCall<A>` 의 generic 을 *erase* 한 view.
///
/// `UnvalidatedCall` 과의 차이: `args_json` 은 *schema 검증 통과 후* 의 재
/// 직렬화 — 04-stages.md C2 → C3 ordering (validate → before_hook → execute)
/// 일치.
///
/// `#[non_exhaustive]` — 후속 필드 (call_id 등) 추가가 비파괴.
///
/// # 예시
///
/// ```
/// use fug_kernel::ToolCallView;
///
/// let view = ToolCallView::new("search", r#"{"q":"rust"}"#);
/// assert_eq!("search", view.tool_name);
/// ```
#[non_exhaustive]
pub struct ToolCallView<'a> {
    /// 호출 대상 tool 이름.
    pub tool_name: &'a str,
    /// schema 검증 통과한 args 의 재직렬화 JSON.
    pub args_json: &'a str,
}

impl<'a> ToolCallView<'a> {
    /// 기본 진입점.
    pub fn new(tool_name: &'a str, args_json: &'a str) -> Self {
        Self {
            tool_name,
            args_json,
        }
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use tokio_util::sync::CancellationToken;

    use fug_types::{AgentMessage, NoCustom, Partial, ToolCallId, ToolResult};

    use super::*;

    struct MockHooks;

    #[async_trait]
    impl KernelHooks<NoCustom> for MockHooks {
        async fn convert_to_llm(
            &self,
            msgs: &[Committed<AgentMessage<NoCustom>>],
            _ctx: &HookCtx<'_>,
        ) -> Vec<LlmMessage> {
            msgs.iter()
                .map(|_| LlmMessage::User {
                    content: "stub".into(),
                })
                .collect()
        }
    }

    #[rstest]
    fn hook_ctx_new_holds_cancel_reference() {
        // arrange
        let cancel = CancellationToken::new();

        // act
        let ctx = HookCtx::new(&cancel);

        // assert
        assert!(!ctx.cancel.is_cancelled());
    }

    #[rstest]
    fn tool_call_view_new_holds_borrowed_fields() {
        // arrange
        let name = "search".to_string();
        let json = r#"{"q":"rust"}"#.to_string();

        // act
        let view = ToolCallView::new(&name, &json);

        // assert
        assert_eq!("search", view.tool_name);
        assert_eq!(r#"{"q":"rust"}"#, view.args_json);
    }

    #[tokio::test]
    async fn kernel_hooks_default_before_tool_returns_none() {
        // arrange
        let hooks = MockHooks;
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let view = ToolCallView::new("search", "{}");

        // act
        let decision = hooks.before_tool(&view, &ctx).await;

        // assert — default impl 이 None 반환
        assert!(decision.is_none());
    }

    #[tokio::test]
    async fn kernel_hooks_default_after_tool_returns_none() {
        // arrange
        let hooks = MockHooks;
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let result = ToolResult::<serde_json::Value> {
            call_id: ToolCallId("c1".into()),
            details: serde_json::Value::Null,
            is_error: false,
        };

        // act
        let override_decision = hooks.after_tool("noop", &result, &ctx).await;

        // assert
        assert!(override_decision.is_none());
    }

    #[tokio::test]
    async fn kernel_hooks_default_should_stop_returns_false() {
        // arrange
        let hooks = MockHooks;
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);

        // act
        let stop = hooks.should_stop(&ctx).await;

        // assert
        assert!(!stop);
    }

    #[tokio::test]
    async fn kernel_hooks_default_transform_context_is_passthrough() {
        // arrange
        let hooks = MockHooks;
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let msg = Partial(AgentMessage::User("hi".into())).commit();
        let transcript = vec![msg];

        // act
        let result = hooks.transform_context(&transcript, &ctx).await;

        // assert — default impl 이 transcript clone 반환
        assert_eq!(transcript.len(), result.len());
    }

    #[tokio::test]
    async fn kernel_hooks_convert_to_llm_invokes_override() {
        // arrange
        let hooks = MockHooks;
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let msg = Partial(AgentMessage::User("hi".into())).commit();

        // act
        let llm_msgs = hooks.convert_to_llm(&[msg], &ctx).await;

        // assert
        assert_eq!(1, llm_msgs.len());
        assert!(matches!(&llm_msgs[0], LlmMessage::User { .. }));
    }

    /// FUG-66 — `with_usage` 호출 없이 만든 `HookCtx`는 `token_usage()`가 `None`.
    /// usage 표면 자체가 비활성이므로 `RwLock::read`도 호출되지 않는다.
    #[tokio::test]
    async fn token_usage_returns_none_when_with_usage_not_called() {
        // arrange
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);

        // act
        let usage = ctx.token_usage().await;

        // assert
        assert_eq!(None, usage);
    }

    /// FUG-66 — `with_usage`로 주입된 후 `token_usage()`는 state의 마지막 `Usage`를 반환.
    #[tokio::test]
    async fn token_usage_returns_some_after_with_usage_and_record() {
        // arrange — record 1회 진입 후 with_usage chain.
        let cancel = CancellationToken::new();
        let state = std::sync::Arc::new(tokio::sync::RwLock::new(TokenUsageState::default()));
        state.write().await.record(Usage {
            input_tokens: 100,
            output_tokens: 42,
        });
        let ctx = HookCtx::new(&cancel).with_usage(&state);

        // act
        let usage = ctx.token_usage().await;

        // assert
        assert_eq!(
            Some(Usage {
                input_tokens: 100,
                output_tokens: 42,
            }),
            usage
        );
    }
}
