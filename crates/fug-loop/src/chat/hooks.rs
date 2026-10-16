//! `ChatHooks<B>` — chat 정책 `KernelHooks` 구현 (generic over `ChatBehavior`).
//!
//! η-1 → η-2b 진화:
//! - **η-1**: `ChatHooks` non-generic. `convert_to_llm` 만 override, 나머지 4
//!   hook 은 kernel default 유지.
//! - **η-2b**: `ChatHooks<B = DefaultChatBehavior>` generic. 4 default hook
//!   (`transform_context` / `before_tool` / `after_tool` / `should_stop`) 가
//!   `self.behavior` (B: ChatBehavior<C>) 위임. `convert_to_llm` 정책은 *불변*.
//!   + `max_turns` builder option 의 turn 카운터 자리 (atomic).
//!
//! `convert_to_llm` 본체:
//! - `system_prompt: Some(prompt)` 이면 `LlmMessage::System { content }` 를
//!   *결과 첫 자리* 에 prepend.
//! - 각 transcript 메시지 변환은 `AgentMessage::to_llm_message` (fug-types)
//!   위임 — `Custom` variant 는 `None` 반환이라 *skip* (chat / task 공통 정책).
//!   본체 매핑 변경 시 `crates/fug-types/src/message.rs` 가 source of truth.
//!
//! `should_stop` 본체 (η-2b 신규):
//! - `max_turns: Some(limit)` 이면 `turn_count.fetch_add(1, Relaxed) + 1 >= limit`
//!   체크 → true 면 즉시 stop. 그렇지 않으면 `self.behavior.should_stop(ctx)` 위임.
//! - kernel B8 (`check_should_stop`) 가 *turn 종료 시점 1회* 호출 보장.

use std::sync::atomic::{AtomicU32, Ordering};

use async_trait::async_trait;
use fug_kernel::{HookCtx, KernelHooks, ToolCallView};
use fug_types::{
    AgentMessage, BlockReason, Committed, CustomMsg, LlmMessage, ToolResult, ToolResultOverride,
};

use crate::chat::behavior::{ChatBehavior, DefaultChatBehavior};

/// chat 정책 hook bundle — `convert_to_llm` chat-정책 박힘 + `B: ChatBehavior<C>`
/// 사용자 슬롯 + `max_turns` turn cap.
///
/// `system_prompt` 가 `Some` 이면 `convert_to_llm` 결과의 첫 메시지로
/// `LlmMessage::System` 을 prepend. `None` 이면 transcript 만 변환.
///
/// **B generic** — `B: ChatBehavior<C>` (default `DefaultChatBehavior`) 가 4
/// default hook 의 *사용자 정의 슬롯*. η-1 의 *non-generic ChatHooks* 결정
/// (C 가 method 시그니처 안에만 등장 → struct generic 부착 무의미) 은 *부분 보존*
/// — `C` 는 여전히 struct generic 아님, `B` 만 새로 도입.
///
/// **`max_turns: Option<u32>`** — `Some(limit)` 일 때 kernel B8 turn 종료 시점에
/// `turn_count` increment 후 `>= limit` 도달 시 should_stop true → `Stop::StopAfterTurn`.
/// 사용자 `B::should_stop` 와 *OR 결합* — 둘 중 하나라도 true 면 stop. 호출 순서
/// (사용자 `B::should_stop` 가 max_turns 도달 *이전* 평가) 는 `should_stop` impl
/// 본체 참조.
///
/// # 예시
///
/// ```
/// use fug_loop::chat::ChatHooks;
///
/// let hooks = ChatHooks::with_system_prompt("You are concise.");
/// assert_eq!(Some("You are concise.".to_string()), hooks.system_prompt);
/// ```
pub struct ChatHooks<B = DefaultChatBehavior> {
    /// `Some(prompt)` 일 때 LLM 호출의 첫 메시지로 `LlmMessage::System` prepend.
    pub system_prompt: Option<String>,
    /// `ChatBehavior<C>` 사용자 정의 슬롯. default `DefaultChatBehavior` (모든
    /// hook passthrough).
    pub behavior: B,
    /// `Some(N)` 면 N 번째 turn 종료 후 자연 stop. `None` 이면 limit 없음.
    pub max_turns: Option<u32>,
    /// kernel B8 호출 시점마다 `fetch_add(1, Relaxed)` — single-actor 안 호출이라
    /// race 없음, Relaxed 충분. crate-private — 외부 직접 접근 안 함.
    turn_count: AtomicU32,
}

impl ChatHooks<DefaultChatBehavior> {
    /// system_prompt 없는 기본 인스턴스 (`B = DefaultChatBehavior` 고정).
    ///
    /// η-1 호출 측 변경 0 — `ChatHooks::new()` 의 concrete return type 이
    /// `ChatHooks<DefaultChatBehavior>` 라 default `B` 활용 호출 자연 통과.
    pub fn new() -> Self {
        Self {
            system_prompt: None,
            behavior: DefaultChatBehavior,
            max_turns: None,
            turn_count: AtomicU32::new(0),
        }
    }

    /// system_prompt 박힌 인스턴스 (`B = DefaultChatBehavior` 고정).
    pub fn with_system_prompt(prompt: impl Into<String>) -> Self {
        Self {
            system_prompt: Some(prompt.into()),
            behavior: DefaultChatBehavior,
            max_turns: None,
            turn_count: AtomicU32::new(0),
        }
    }
}

impl<B> ChatHooks<B> {
    /// `B` 를 *NewB* 로 교체 — typestate 전이 (self 소비, 새 ChatHooks 반환).
    ///
    /// `turn_count` 는 *carry over* — 진행 중 카운터 보존. 다만 *진행 중* 에
    /// behavior 교체는 *권장 안 함* (kernel actor 가 ChatHooks 인스턴스 *소유* 라
    /// 외부 교체 자체 불가능). builder 의 `.behavior(...)` 가 *spawn 이전* 의
    /// 정상 진입점.
    pub fn with_behavior<NewB>(self, behavior: NewB) -> ChatHooks<NewB> {
        ChatHooks {
            system_prompt: self.system_prompt,
            behavior,
            max_turns: self.max_turns,
            turn_count: self.turn_count,
        }
    }

    /// builder 가 사용하는 *crate-private* 조립 helper — `turn_count` 의 *fresh
    /// 0 초기화* 강제 + `turn_count` field 가 *외부 직접 접근 0* 유지.
    pub(crate) fn assemble(
        system_prompt: Option<String>,
        behavior: B,
        max_turns: Option<u32>,
    ) -> Self {
        Self {
            system_prompt,
            behavior,
            max_turns,
            turn_count: AtomicU32::new(0),
        }
    }
}

impl Default for ChatHooks<DefaultChatBehavior> {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl<C, B> KernelHooks<C> for ChatHooks<B>
where
    C: CustomMsg,
    B: ChatBehavior<C> + Send + Sync,
{
    async fn convert_to_llm(
        &self,
        msgs: &[Committed<AgentMessage<C>>],
        _ctx: &HookCtx<'_>,
    ) -> Vec<LlmMessage> {
        // system_prompt 있을 때만 +1 — chat 정책 (chat 은 *Custom 사용 안 함*).
        let mut out = Vec::with_capacity(msgs.len() + usize::from(self.system_prompt.is_some()));
        if let Some(prompt) = &self.system_prompt {
            out.push(LlmMessage::System {
                content: prompt.clone(),
            });
        }
        for committed in msgs {
            if let Some(llm_msg) = committed.get().to_llm_message() {
                out.push(llm_msg);
            }
        }
        out
    }

    async fn transform_context(
        &self,
        transcript: &[Committed<AgentMessage<C>>],
        ctx: &HookCtx<'_>,
    ) -> Vec<Committed<AgentMessage<C>>> {
        self.behavior.transform_context(transcript, ctx).await
    }

    async fn before_tool(
        &self,
        call: &ToolCallView<'_>,
        ctx: &HookCtx<'_>,
    ) -> Option<BlockReason> {
        self.behavior.before_tool(call, ctx).await
    }

    async fn after_tool(
        &self,
        tool_name: &str,
        result: &ToolResult<serde_json::Value>,
        ctx: &HookCtx<'_>,
    ) -> Option<ToolResultOverride> {
        self.behavior.after_tool(tool_name, result, ctx).await
    }

    /// `max_turns` 도달 OR `B::should_stop` 둘 중 하나라도 true 면 stop.
    ///
    /// 평가 순서: (1) max_turns *체크 + 카운터 increment* 우선 — limit 도달 시
    /// behavior 측 호출 *skip* (short-circuit). (2) limit 미도달 또는 max_turns
    /// None 이면 behavior 측 호출.
    ///
    /// 사용자 정의 behavior 의 should_stop 가 *항상 false* 여도 max_turns 는
    /// 독립 작동. 반대로 max_turns None 이고 behavior true 면 즉시 stop.
    async fn should_stop(&self, ctx: &HookCtx<'_>) -> bool {
        if let Some(limit) = self.max_turns {
            let next = self
                .turn_count
                .fetch_add(1, Ordering::Relaxed)
                .saturating_add(1);
            if next >= limit {
                return true;
            }
        }
        self.behavior.should_stop(ctx).await
    }
}

#[cfg(test)]
mod tests {
    use rstest::{fixture, rstest};
    use tokio_util::sync::CancellationToken;

    use fug_types::{
        AssistantMessage, ContentBlock, LlmContent, LlmStopReason, MessageId, NoCustom, Partial,
        TextBlock, ReasoningTraceBlock, ToolCallBlock, ToolCallId, ToolResult, Usage,
    };

    use super::*;

    #[fixture]
    fn cancel() -> CancellationToken {
        CancellationToken::new()
    }

    fn committed_user(text: &str) -> Committed<AgentMessage<NoCustom>> {
        Partial(AgentMessage::<NoCustom>::User(text.into())).commit()
    }

    fn committed_assistant_with_blocks(
        blocks: Vec<ContentBlock>,
    ) -> Committed<AgentMessage<NoCustom>> {
        Partial(AgentMessage::<NoCustom>::Assistant(AssistantMessage {
            id: MessageId("m_1".into()),
            content: blocks,
            stop_reason: Some(LlmStopReason::EndTurn),
            usage: Some(Usage {
                input_tokens: 1,
                output_tokens: 1,
            }),
        }))
        .commit()
    }

    fn committed_tool_result(call_id: &str, details: &str) -> Committed<AgentMessage<NoCustom>> {
        Partial(AgentMessage::<NoCustom>::ToolResult(ToolResult {
            call_id: ToolCallId(call_id.into()),
            details: details.into(),
            is_error: false,
        }))
        .commit()
    }

    fn committed_custom() -> Committed<AgentMessage<NoCustom>> {
        Partial(AgentMessage::<NoCustom>::Custom(NoCustom)).commit()
    }

    #[rstest]
    fn chat_hooks_new_has_no_system_prompt() {
        // arrange + act
        let hooks = ChatHooks::new();

        // assert
        assert!(hooks.system_prompt.is_none());
    }

    #[rstest]
    fn chat_hooks_with_system_prompt_stores_value() {
        // arrange + act
        let hooks = ChatHooks::with_system_prompt("You are concise.");

        // assert
        assert_eq!(Some("You are concise.".to_string()), hooks.system_prompt);
    }

    #[rstest]
    #[tokio::test]
    async fn chat_hooks_convert_to_llm_empty_transcript_no_prompt_returns_empty(
        cancel: CancellationToken,
    ) {
        // arrange — blanket impl 이라 빈 slice 만으론 C 추론 불가, typed empty.
        let hooks = ChatHooks::new();
        let ctx = HookCtx::new(&cancel);
        let msgs: Vec<Committed<AgentMessage<NoCustom>>> = Vec::new();

        // act
        let result = hooks.convert_to_llm(&msgs, &ctx).await;

        // assert
        assert!(result.is_empty());
    }

    #[rstest]
    #[tokio::test]
    async fn chat_hooks_convert_to_llm_empty_transcript_with_prompt_returns_only_system(
        cancel: CancellationToken,
    ) {
        // arrange
        let hooks = ChatHooks::with_system_prompt("prompt");
        let ctx = HookCtx::new(&cancel);
        let msgs: Vec<Committed<AgentMessage<NoCustom>>> = Vec::new();

        // act
        let result = hooks.convert_to_llm(&msgs, &ctx).await;

        // assert
        assert_eq!(
            vec![LlmMessage::System {
                content: "prompt".into()
            }],
            result,
        );
    }

    #[rstest]
    #[tokio::test]
    async fn chat_hooks_convert_to_llm_user_message_maps_to_llm_user(cancel: CancellationToken) {
        // arrange
        let hooks = ChatHooks::new();
        let ctx = HookCtx::new(&cancel);
        let msgs = vec![committed_user("hi")];

        // act
        let result = hooks.convert_to_llm(&msgs, &ctx).await;

        // assert
        assert_eq!(
            vec![LlmMessage::User {
                content: "hi".into()
            }],
            result,
        );
    }

    #[rstest]
    #[tokio::test]
    async fn chat_hooks_convert_to_llm_prepends_system_prompt_when_set(
        cancel: CancellationToken,
    ) {
        // arrange
        let hooks = ChatHooks::with_system_prompt("be concise");
        let ctx = HookCtx::new(&cancel);
        let msgs = vec![committed_user("hi")];

        // act
        let result = hooks.convert_to_llm(&msgs, &ctx).await;

        // assert — System 이 *첫 자리*, User 가 그 다음.
        assert_eq!(
            vec![
                LlmMessage::System {
                    content: "be concise".into()
                },
                LlmMessage::User {
                    content: "hi".into()
                },
            ],
            result,
        );
    }

    #[rstest]
    #[tokio::test]
    async fn chat_hooks_convert_to_llm_assistant_translates_all_content_blocks(
        cancel: CancellationToken,
    ) {
        // arrange — text/thinking/tool_call interleaving 보존 + 1:1 변환 확인.
        let hooks = ChatHooks::new();
        let ctx = HookCtx::new(&cancel);
        let blocks = vec![
            ContentBlock::Text(TextBlock { text: "hello".into() }),
            ContentBlock::ReasoningTrace(ReasoningTraceBlock {
                text: "thinking...".into(),
                signature: Some("sig".into()),
            }),
            ContentBlock::ToolCall(ToolCallBlock {
                id: ToolCallId("c_1".into()),
                name: "search".into(),
                arguments: r#"{"q":"rust"}"#.into(),
            }),
        ];
        let msgs = vec![committed_assistant_with_blocks(blocks)];

        // act
        let result = hooks.convert_to_llm(&msgs, &ctx).await;

        // assert
        assert_eq!(
            vec![LlmMessage::Assistant {
                content: vec![
                    LlmContent::Text {
                        text: "hello".into()
                    },
                    LlmContent::ReasoningTrace {
                        text: "thinking...".into(),
                        signature: Some("sig".into()),
                    },
                    LlmContent::ToolCall {
                        id: ToolCallId("c_1".into()),
                        name: "search".into(),
                        arguments: r#"{"q":"rust"}"#.into(),
                    },
                ],
            }],
            result,
        );
    }

    #[rstest]
    #[tokio::test]
    async fn chat_hooks_convert_to_llm_tool_result_passes_through(cancel: CancellationToken) {
        // arrange
        let hooks = ChatHooks::new();
        let ctx = HookCtx::new(&cancel);
        let msgs = vec![committed_tool_result("c_1", r#"{"ok":true}"#)];

        // act
        let result = hooks.convert_to_llm(&msgs, &ctx).await;

        // assert
        assert_eq!(
            vec![LlmMessage::ToolResult(ToolResult {
                call_id: ToolCallId("c_1".into()),
                details: r#"{"ok":true}"#.into(),
                is_error: false,
            })],
            result,
        );
    }

    #[rstest]
    #[tokio::test]
    async fn chat_hooks_convert_to_llm_skips_custom_variant(cancel: CancellationToken) {
        // arrange — User + Custom + User 시퀀스. Custom 은 skip 되어 user 만 2개.
        let hooks = ChatHooks::new();
        let ctx = HookCtx::new(&cancel);
        let msgs = vec![
            committed_user("first"),
            committed_custom(),
            committed_user("second"),
        ];

        // act
        let result = hooks.convert_to_llm(&msgs, &ctx).await;

        // assert
        assert_eq!(
            vec![
                LlmMessage::User {
                    content: "first".into()
                },
                LlmMessage::User {
                    content: "second".into()
                },
            ],
            result,
        );
    }

    // η-1 의 *default 동작 회귀* 주석은 η-2b 에서 *behavior 위임 + max_turns* 도입
    // 이후 직접 회귀 테스트로 대체 (아래). DefaultChatBehavior 의 4 default 자체는
    // behavior.rs 단위 테스트가 검증.

    // η-2b: ChatHooks 의 *behavior 위임* 회귀 — `with_behavior(custom)` 가
    // KernelHooks 4 default method 측에서 custom 호출되도록.

    struct AlwaysStop;

    #[async_trait]
    impl<C: CustomMsg> ChatBehavior<C> for AlwaysStop {
        async fn should_stop(&self, _ctx: &HookCtx<'_>) -> bool {
            true
        }
    }

    #[rstest]
    #[tokio::test]
    async fn chat_hooks_should_stop_delegates_to_behavior(cancel: CancellationToken) {
        // arrange — max_turns None + behavior 가 always-true should_stop.
        let hooks = ChatHooks::new().with_behavior(AlwaysStop);
        let ctx = HookCtx::new(&cancel);

        // act
        let stop = <ChatHooks<AlwaysStop> as KernelHooks<NoCustom>>::should_stop(&hooks, &ctx).await;

        // assert — behavior 위임 결과 그대로
        assert!(stop);
    }

    #[rstest]
    #[tokio::test]
    async fn chat_hooks_should_stop_max_turns_stops_at_limit(cancel: CancellationToken) {
        // arrange — max_turns 2, behavior 는 default (false 반환).
        let mut hooks = ChatHooks::new();
        hooks.max_turns = Some(2);
        let ctx = HookCtx::new(&cancel);

        // act — 2번 호출 후 third call 까지 검증.
        let first =
            <ChatHooks<DefaultChatBehavior> as KernelHooks<NoCustom>>::should_stop(&hooks, &ctx)
                .await;
        let second =
            <ChatHooks<DefaultChatBehavior> as KernelHooks<NoCustom>>::should_stop(&hooks, &ctx)
                .await;

        // assert — 첫 호출 fetch_add(0)+1 = 1 < 2 → false. 두 번째 fetch_add(1)+1 = 2 ≥ 2 → true.
        assert!(!first);
        assert!(second);
    }

    #[rstest]
    #[tokio::test]
    async fn chat_hooks_should_stop_max_turns_or_behavior_combines(cancel: CancellationToken) {
        // arrange — max_turns None + AlwaysStop behavior. behavior 단독으로 stop.
        let hooks = ChatHooks::new().with_behavior(AlwaysStop);
        let ctx = HookCtx::new(&cancel);

        // act
        let stop =
            <ChatHooks<AlwaysStop> as KernelHooks<NoCustom>>::should_stop(&hooks, &ctx).await;

        // assert — max_turns 없어도 behavior true → stop.
        assert!(stop);
    }

    #[rstest]
    #[tokio::test]
    async fn chat_hooks_should_stop_max_turns_zero_stops_first_call(cancel: CancellationToken) {
        // arrange — max_turns 0 edge case. fetch_add(0)+1 = 1 ≥ 0 → 즉시 true.
        let mut hooks = ChatHooks::new();
        hooks.max_turns = Some(0);
        let ctx = HookCtx::new(&cancel);

        // act
        let stop =
            <ChatHooks<DefaultChatBehavior> as KernelHooks<NoCustom>>::should_stop(&hooks, &ctx)
                .await;

        // assert
        assert!(stop);
    }

    #[rstest]
    fn chat_hooks_with_behavior_typestate_transitions() {
        // arrange — η-1 의 ChatHooks<DefaultChatBehavior> 가 with_behavior 후
        // ChatHooks<AlwaysStop> 로 type 전이. self 소비 + 새 인스턴스 반환.
        let hooks = ChatHooks::new();

        // act
        let evolved: ChatHooks<AlwaysStop> = hooks.with_behavior(AlwaysStop);

        // assert — system_prompt / max_turns 가 carry over (None default).
        assert!(evolved.system_prompt.is_none());
        assert!(evolved.max_turns.is_none());
    }

}
