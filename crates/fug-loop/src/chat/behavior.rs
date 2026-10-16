//! `ChatBehavior<C>` — chat 정책의 *사용자 override 슬롯*.
//!
//! η-1 시점 `ChatHooks` 가 `KernelHooks::convert_to_llm` 만 박혀 있고 나머지 4
//! hook (`transform_context` / `before_tool` / `after_tool` / `should_stop`) 은
//! *kernel default* 유지. 외부 사용자가 일부만 override 하려 해도 *chat-loop
//! 본체 수정 외 방법 없음* — loop layer 의 *Policy bundle* (`00-glossary § mode`)
//! 책임의 *반쪽만 구현된 상태*.
//!
//! η-2b 가 그 *나머지 반쪽*: `ChatBehavior<C>` sub-trait 가 *kernel 4 default 와
//! 시그니처/의미 1:1 미러* 인 4 default 메서드 제공 → 사용자는 *원하는 메서드만*
//! override. chat 의 *고정 정책* `convert_to_llm` (system_prompt prepend +
//! Custom skip) 은 *본 trait 멤버에서 제외* → type-level 으로 override 차단.
//!
//! ## 실 use case
//!
//! | use case | hook | 사용 시점 |
//! |---|---|---|
//! | slash command `/quit` | `should_stop` | η-2d |
//! | interactive permission gate | `before_tool` → `BlockReason::UserDenied` | η-app + 외부 자작 chat app |
//! | tool 결과 sanitization / redaction | `after_tool` → `ToolResultOverride` | η-app + 외부 자작 chat app |
//! | compaction | `transform_context` | η-2c (`CompactingBehavior` impl) |

use async_trait::async_trait;
use fug_kernel::{HookCtx, ToolCallView};
use fug_types::{AgentMessage, BlockReason, Committed, CustomMsg, ToolResult, ToolResultOverride};

/// chat 정책의 *사용자 override 슬롯*.
///
/// 4 메서드 모두 default 보유 — *kernel `KernelHooks` 의 4 default 와 시그니처/
/// 의미 1:1 미러*. 사용자는 *원하는 메서드만* override.
///
/// `convert_to_llm` 은 본 trait 에 **부재** — chat 의 *고정 정책* (system_prompt
/// prepend + `AgentMessage::Custom` skip) 이라 사용자 override 불가능. *진짜
/// `convert_to_llm` override 가 필요한 use case* 는 *chat 정체성 떠남* = 별 mode
/// crate 책임 (e.g., 가설 `fug-raw-mode`).
///
/// # 예시 — 일부 hook 만 override
///
/// ```
/// use async_trait::async_trait;
/// use fug_loop::chat::ChatBehavior;
/// use fug_kernel::HookCtx;
/// use fug_types::NoCustom;
///
/// struct AlwaysStop;
///
/// #[async_trait]
/// impl ChatBehavior<NoCustom> for AlwaysStop {
///     async fn should_stop(&self, _ctx: &HookCtx<'_>) -> bool {
///         true
///     }
///     // transform_context / before_tool / after_tool: default 유지 (override 안 함)
/// }
/// ```
///
/// # `convert_to_llm` override 시도 — *컴파일 에러* (trait 멤버 부재):
///
/// chat 의 *고정 정책* (system_prompt prepend + Custom skip) 은 type-level 으로
/// 보호. 사용자가 `ChatBehavior::convert_to_llm` 을 작성하려 해도 *trait 에 그
/// method 자체 부재* → impl block 안의 method 정의가 *trait method 없음* 으로
/// 컴파일 차단:
///
/// ```compile_fail
/// use async_trait::async_trait;
/// use fug_loop::chat::ChatBehavior;
/// use fug_kernel::HookCtx;
/// use fug_types::{AgentMessage, Committed, LlmMessage, NoCustom};
///
/// struct OverrideAll;
///
/// #[async_trait]
/// impl ChatBehavior<NoCustom> for OverrideAll {
///     // ChatBehavior 에 convert_to_llm 멤버 부재 → method not a member of trait.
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
pub trait ChatBehavior<C: CustomMsg>: Send + Sync {
    /// LLM 호출 전 transcript 변환 (예: compaction). Default: passthrough clone.
    ///
    /// kernel `KernelHooks::transform_context` 의 default 와 정확히 동일.
    async fn transform_context(
        &self,
        transcript: &[Committed<AgentMessage<C>>],
        _ctx: &HookCtx<'_>,
    ) -> Vec<Committed<AgentMessage<C>>> {
        transcript.to_vec()
    }

    /// tool 실행 전 권한 검사 — interactive permission gate 등. Default: 허용 (`None`).
    async fn before_tool(
        &self,
        _call: &ToolCallView<'_>,
        _ctx: &HookCtx<'_>,
    ) -> Option<BlockReason> {
        None
    }

    /// tool 실행 후 결과 override — sanitization / redaction. Default: 변경 없음 (`None`).
    ///
    /// `tool_name` 은 결과를 만든 tool 의 이름 — `before_tool` 의 [`ToolCallView`]
    /// 와 대칭 자리 (FUG-64). per-tool 정책 (output cap, sanitization 등) 진입 자리.
    async fn after_tool(
        &self,
        _tool_name: &str,
        _result: &ToolResult<serde_json::Value>,
        _ctx: &HookCtx<'_>,
    ) -> Option<ToolResultOverride> {
        None
    }

    /// turn 종료 시점 조기 종료 — slash command `/quit` 등. Default: `false`.
    ///
    /// kernel B8 (`check_should_stop`) 가 *turn 종료 시점 1회* 호출 보장.
    async fn should_stop(&self, _ctx: &HookCtx<'_>) -> bool {
        false
    }
}

/// `ChatBehavior` 의 *모두 default* 구현 — `IdleChatBuilder` 의 `B` default.
///
/// 4 메서드 모두 trait default 위임 — *kernel default 와 동일 동작* (passthrough
/// clone / None / None / false).
///
/// # 예시
///
/// ```
/// use fug_loop::chat::{ChatBehavior, DefaultChatBehavior};
/// use fug_kernel::HookCtx;
/// use fug_types::NoCustom;
/// use tokio_util::sync::CancellationToken;
///
/// # async fn flow() {
/// let behavior = DefaultChatBehavior;
/// let cancel = CancellationToken::new();
/// let ctx = HookCtx::new(&cancel);
///
/// // should_stop default = false
/// let stop = <DefaultChatBehavior as ChatBehavior<NoCustom>>::should_stop(&behavior, &ctx).await;
/// assert!(!stop);
/// # }
/// ```
pub struct DefaultChatBehavior;

#[async_trait]
impl<C: CustomMsg> ChatBehavior<C> for DefaultChatBehavior {}

/// `Box<dyn ChatBehavior<C> + Send + Sync>` forwarding — 런타임 분기 / boxed
/// behavior 가 필요한 시점 진입점.
///
/// η-2b 시점 *직접 사용처 0* — 본 task 의 builder 는 *generic `B`* 로 사용자
/// 명시 behavior 를 *static dispatch* 로 받음. 그러나 향후 *config-driven
/// behavior 선택* 또는 *plugin 시스템* 진입 시점에 *별 chore 없이* 즉시 사용
/// 가능하도록 본 task 가 *진입점* 으로 함께 도입 (§ 7 자가 설명 — 사용자가 *우리
/// trait* 의 dyn 진입점을 *crate 안에서* 찾을 수 있음).
///
/// dispatch 비용: 호출당 1 vtable lookup × 4 method.
#[async_trait]
impl<C: CustomMsg> ChatBehavior<C> for Box<dyn ChatBehavior<C> + Send + Sync> {
    async fn transform_context(
        &self,
        transcript: &[Committed<AgentMessage<C>>],
        ctx: &HookCtx<'_>,
    ) -> Vec<Committed<AgentMessage<C>>> {
        (**self).transform_context(transcript, ctx).await
    }

    async fn before_tool(
        &self,
        call: &ToolCallView<'_>,
        ctx: &HookCtx<'_>,
    ) -> Option<BlockReason> {
        (**self).before_tool(call, ctx).await
    }

    async fn after_tool(
        &self,
        tool_name: &str,
        result: &ToolResult<serde_json::Value>,
        ctx: &HookCtx<'_>,
    ) -> Option<ToolResultOverride> {
        (**self).after_tool(tool_name, result, ctx).await
    }

    async fn should_stop(&self, ctx: &HookCtx<'_>) -> bool {
        (**self).should_stop(ctx).await
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use tokio_util::sync::CancellationToken;

    use fug_types::{NoCustom, Partial, ToolCallId};

    use super::*;

    #[rstest]
    #[tokio::test]
    async fn default_chat_behavior_transform_context_is_passthrough() {
        // arrange
        let behavior = DefaultChatBehavior;
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let msg = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();
        let transcript = vec![msg];

        // act
        let result = behavior.transform_context(&transcript, &ctx).await;

        // assert — passthrough clone (kernel default 와 동등)
        assert_eq!(transcript, result);
    }

    #[rstest]
    #[tokio::test]
    async fn default_chat_behavior_before_tool_returns_none() {
        // arrange
        let behavior = DefaultChatBehavior;
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let view = ToolCallView::new("search", "{}");

        // act
        let decision =
            <DefaultChatBehavior as ChatBehavior<NoCustom>>::before_tool(&behavior, &view, &ctx)
                .await;

        // assert
        assert!(decision.is_none());
    }

    #[rstest]
    #[tokio::test]
    async fn default_chat_behavior_after_tool_returns_none() {
        // arrange
        let behavior = DefaultChatBehavior;
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let result = ToolResult::<serde_json::Value> {
            call_id: ToolCallId("c1".into()),
            details: serde_json::Value::Null,
            is_error: false,
        };

        // act
        let override_decision = <DefaultChatBehavior as ChatBehavior<NoCustom>>::after_tool(
            &behavior, "noop", &result, &ctx,
        )
        .await;

        // assert
        assert!(override_decision.is_none());
    }

    #[rstest]
    #[tokio::test]
    async fn default_chat_behavior_should_stop_returns_false() {
        // arrange
        let behavior = DefaultChatBehavior;
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);

        // act
        let stop =
            <DefaultChatBehavior as ChatBehavior<NoCustom>>::should_stop(&behavior, &ctx).await;

        // assert
        assert!(!stop);
    }

    // forwarding impl 테스트: Box<dyn ChatBehavior<C>> 가 안 impl 의 should_stop 위임.
    struct AlwaysStop;

    #[async_trait]
    impl<C: CustomMsg> ChatBehavior<C> for AlwaysStop {
        async fn should_stop(&self, _ctx: &HookCtx<'_>) -> bool {
            true
        }
    }

    struct DenyTool;

    #[async_trait]
    impl<C: CustomMsg> ChatBehavior<C> for DenyTool {
        async fn before_tool(
            &self,
            _call: &ToolCallView<'_>,
            _ctx: &HookCtx<'_>,
        ) -> Option<BlockReason> {
            Some(BlockReason::UserDenied)
        }
    }

    #[rstest]
    #[tokio::test]
    async fn boxed_chat_behavior_forwards_should_stop() {
        // arrange
        let boxed: Box<dyn ChatBehavior<NoCustom> + Send + Sync> = Box::new(AlwaysStop);
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);

        // act — Box 가 inner 의 should_stop 위임
        let stop = boxed.should_stop(&ctx).await;

        // assert
        assert!(stop);
    }

    #[rstest]
    #[tokio::test]
    async fn boxed_chat_behavior_forwards_before_tool() {
        // arrange
        let boxed: Box<dyn ChatBehavior<NoCustom> + Send + Sync> = Box::new(DenyTool);
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let view = ToolCallView::new("rm", "{}");

        // act
        let decision = boxed.before_tool(&view, &ctx).await;

        // assert — inner DenyTool 의 BlockReason::UserDenied 가 forward
        assert_eq!(Some(BlockReason::UserDenied), decision);
    }

    #[rstest]
    #[tokio::test]
    async fn boxed_chat_behavior_default_methods_remain_default() {
        // arrange — AlwaysStop 은 should_stop 만 override, transform_context 는 default.
        let boxed: Box<dyn ChatBehavior<NoCustom> + Send + Sync> = Box::new(AlwaysStop);
        let cancel = CancellationToken::new();
        let ctx = HookCtx::new(&cancel);
        let msg = Partial(AgentMessage::<NoCustom>::User("hi".into())).commit();
        let transcript = vec![msg];

        // act
        let result = boxed.transform_context(&transcript, &ctx).await;

        // assert — passthrough (AlwaysStop 이 override 안 함 → default 동작 도달)
        assert_eq!(transcript, result);
    }
}
